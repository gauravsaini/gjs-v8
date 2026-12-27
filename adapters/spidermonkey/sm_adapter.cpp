/*
 * GJS-V8 C++ Adapter for Mozilla SpiderMonkey 140 (libmozjs-140).
 *
 * Implements gjs_engine_abi.h with strict symbol isolation (-fvisibility=hidden)
 * exporting only gjs_engine_adapter_vtable().
 */

#include "gjs_engine_abi.h"

#include <jsapi.h>
#include <jsfriendapi.h>
#include <js/Array.h>
#include <js/CallAndConstruct.h>
#include <js/CharacterEncoding.h>
#include <js/Class.h>
#include <js/CompilationAndEvaluation.h>
#include <js/Conversions.h>
#include <js/ErrorReport.h>
#include <js/Exception.h>
#include <js/GCAPI.h>
#include <js/GCVector.h>
#include <js/GlobalObject.h>
#include <js/Initialization.h>
#include <js/JSON.h>
#include <js/Modules.h>
#include <js/Object.h>
#include <js/Promise.h>
#include <js/PropertyAndElement.h>
#include <js/Realm.h>
#include <js/RootingAPI.h>
#include <js/SavedFrameAPI.h>
#include <js/SourceText.h>
#include <js/Stack.h>
#include <js/Symbol.h>
#include <js/TracingAPI.h>
#include <js/Utility.h>
#include <js/experimental/TypedData.h>

#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <mutex>
#include <sstream>
#include <string>
#include <unordered_map>
#include <unordered_set>
#include <vector>

namespace {

constexpr uint32_t kSmContextIdBase = 0x200000u;
constexpr uint32_t kNativeSlotBox = 0;
constexpr uint32_t kNativeSlotMagic = 1;
constexpr uint64_t kNativeMagicVal = 0x474A53534D4E4154ull;

std::once_flag g_sm_init_once;
bool g_sm_init_ok = false;
std::atomic<uint32_t> g_next_ctx_seq{1};

bool ensure_sm_initialized() {
    std::call_once(g_sm_init_once, []() {
        g_sm_init_ok = JS_Init();
        if (g_sm_init_ok) {
            std::atexit([]() { JS_ShutDown(); });
        }
    });
    return g_sm_init_ok;
}

GjsOwnedString make_owned_string(const std::string& s) {
    char* buf = static_cast<char*>(std::malloc(s.size() + 1));
    if (!buf) return GjsOwnedString{nullptr, 0};
    if (!s.empty()) std::memcpy(buf, s.data(), s.size());
    buf[s.size()] = '\0';
    return GjsOwnedString{buf, s.size()};
}

std::string js_str_to_utf8(JSContext* cx, JSString* str) {
    if (!str) return {};
    JS::RootedString rstr(cx, str);
    JS::UniqueChars chars = JS_EncodeStringToUTF8(cx, rstr);
    if (!chars) return {};
    return std::string(chars.get());
}

JSString* utf8_to_js_str(JSContext* cx, const char* utf8, size_t len) {
    if (!utf8 || len == 0) {
        return JS_GetEmptyString(cx);
    }
    JS::UTF8Chars chars(utf8, len);
    return JS_NewStringCopyUTF8N(cx, chars);
}

struct SmRuntime;
struct SmContext;

struct DepthGuard {
    uint32_t& depth;
    explicit DepthGuard(uint32_t& d) : depth(d) { ++depth; }
    ~DepthGuard() { --depth; }
    DepthGuard(const DepthGuard&) = delete;
    DepthGuard& operator=(const DepthGuard&) = delete;
};

struct BoolGuard {
    bool& flag;
    explicit BoolGuard(bool& f) : flag(f) { flag = true; }
    ~BoolGuard() { flag = false; }
    BoolGuard(const BoolGuard&) = delete;
    BoolGuard& operator=(const BoolGuard&) = delete;
};

struct HandleSlot {
    JS::Heap<JS::Value> value;
    uint32_t refcount = 0;
    uint16_t generation = 1;

    HandleSlot() = default;
    HandleSlot(HandleSlot&& other) noexcept
        : value(std::move(other.value)),
          refcount(other.refcount),
          generation(other.generation) {
        other.value.set(JS::UndefinedValue());
        other.refcount = 0;
    }
    HandleSlot& operator=(HandleSlot&& other) noexcept {
        if (this != &other) {
            value = std::move(other.value);
            refcount = other.refcount;
            generation = other.generation;
            other.value.set(JS::UndefinedValue());
            other.refcount = 0;
        }
        return *this;
    }
    HandleSlot(const HandleSlot&) = delete;
    HandleSlot& operator=(const HandleSlot&) = delete;
};

constexpr uint32_t kMaxSlabSlots = 0xFFFFFFu;

inline uint64_t pack_slab_local_id(uint32_t slot_index, uint16_t generation) {
    return ((static_cast<uint64_t>(generation) & 0xFFFFull) << 24) |
           (static_cast<uint64_t>(slot_index) & 0xFFFFFFull);
}

inline uint32_t unpack_slab_index(uint64_t local_id) {
    return static_cast<uint32_t>(local_id & 0xFFFFFFull);
}

inline uint16_t unpack_slab_generation(uint64_t local_id) {
    return static_cast<uint16_t>((local_id >> 24) & 0xFFFFull);
}

inline uint16_t bump_generation(uint16_t gen) {
    return gen == 0xFFFFu ? 1u : static_cast<uint16_t>(gen + 1u);
}

inline int64_t monotonic_micros() {
    using namespace std::chrono;
    return duration_cast<microseconds>(steady_clock::now().time_since_epoch()).count();
}

struct SmProfileSample {
    std::string function_name;
    std::string url;
    int32_t line = 0;
    int64_t timestamp_us = 0;
};

struct NativeBox {
    SmContext* ctx = nullptr;
    uint64_t class_tag = 0;
    void* native_ptr = nullptr;
    GjsFinalizerCallback finalizer = nullptr;
    void* userdata = nullptr;
    bool finalized = false;
};

struct CallbackBox {
    SmContext* ctx = nullptr;
    GjsNativeCallback cb = nullptr;
    void* userdata = nullptr;
    GjsFinalizerCallback userdata_finalizer = nullptr;
};

struct FastI64Box {
    GjsFastI64Fn0 fn = nullptr;
};

struct FastAccessorBox {
    SmContext* ctx = nullptr;
    uint64_t class_tag = 0;
    GjsFastBoolGetter bool_getter = nullptr;
    GjsFastBoolSetter bool_setter = nullptr;
    GjsFastI32Getter i32_getter = nullptr;
    GjsFastI32Setter i32_setter = nullptr;
    GjsFastF64Getter f64_getter = nullptr;
    GjsFastF64Setter f64_setter = nullptr;
    void* userdata = nullptr;
    GjsFinalizerCallback userdata_finalizer = nullptr;
};

struct FastVoidMethodBox {
    SmContext* ctx = nullptr;
    uint64_t class_tag = 0;
    GjsFastVoidMethod fn = nullptr;
    void* userdata = nullptr;
    GjsFinalizerCallback userdata_finalizer = nullptr;
};

struct StoredException {
    bool present = false;
    std::string message;
    std::string stack;
    std::string filename;
    uint32_t line = 0;
    uint32_t column = 0;
};

struct PendingThrow {
    bool active = false;
    GjsErrorKind kind = GJS_ERROR_GENERIC;
    std::string message;
};

struct SmRuntime {
    JSContext* cx = nullptr;
    uint64_t gc_count = 0;
    bool diagnostics = false;
    bool profiling_active = false;
    std::string active_profile_title;
    int64_t profile_start_us = 0;
    uint64_t profile_start_gc_count = 0;
    std::vector<SmProfileSample> profile_samples;
    std::unordered_set<SmContext*> contexts;
    std::unordered_map<JSObject*, SmContext*> ctx_by_global;
};

struct SmContext {
    SmRuntime* rt = nullptr;
    uint32_t context_id = 0;
    std::unique_ptr<JS::PersistentRooted<JSObject*>> global;
    std::unique_ptr<JS::PersistentRooted<JS::Symbol*>> native_sym;

    std::vector<HandleSlot> handle_slab;
    std::vector<uint32_t> free_list;
    uint64_t live_handle_count = 0;

    std::unordered_set<NativeBox*> live_natives;
    std::vector<std::unique_ptr<CallbackBox>> live_callbacks;
    std::vector<std::unique_ptr<FastI64Box>> live_fast_i64;
    std::vector<std::unique_ptr<FastAccessorBox>> live_fast_accessors;
    std::vector<std::unique_ptr<FastVoidMethodBox>> live_fast_void_methods;

    GjsModuleResolveCallback module_resolver = nullptr;
    void* module_resolver_userdata = nullptr;
    std::unordered_map<std::string, std::unique_ptr<JS::PersistentRooted<JSObject*>>> modules_by_spec;
    std::unordered_map<std::string, std::unique_ptr<JS::PersistentRooted<JSObject*>>> synthetic_exports_by_spec;

    uint32_t js_call_depth = 0;
    bool draining_microtasks = false;

    GjsUnhandledRejectionCallback unhandled_rejection_cb = nullptr;
    void* unhandled_rejection_userdata = nullptr;
    std::vector<JS::Heap<JSObject*>> pending_unhandled_rejections;

    StoredException last_exception;
    PendingThrow pending_throw;
};

SmContext* smctx(GjsEngineContext* c) { return reinterpret_cast<SmContext*>(c); }
SmRuntime* smrt(GjsEngineRuntime* r) { return reinterpret_cast<SmRuntime*>(r); }

SmContext* current_sm_ctx(JSContext* cx) {
    JSObject* glob = JS::CurrentGlobalOrNull(cx);
    if (!glob) return nullptr;
    auto* rt = static_cast<SmRuntime*>(JS_GetContextPrivate(cx));
    if (!rt) return nullptr;
    auto it = rt->ctx_by_global.find(glob);
    return it != rt->ctx_by_global.end() ? it->second : nullptr;
}

static const JSClass kGlobalClass = {
    "GjsSmGlobal",
    JSCLASS_GLOBAL_FLAGS,
    &JS::DefaultGlobalClassOps,
    nullptr,
    nullptr,
    nullptr,
};

void native_obj_finalize(JS::GCContext* /*gcx*/, JSObject* obj) {
    JS::Value v0 = JS::GetReservedSlot(obj, kNativeSlotBox);
    if (v0.isUndefined()) return;
    auto* box = static_cast<NativeBox*>(v0.toPrivate());
    JS::SetReservedSlot(obj, kNativeSlotBox, JS::UndefinedValue());
    if (!box) return;
    if (!box->finalized) {
        box->finalized = true;
        if (box->ctx) {
            box->ctx->live_natives.erase(box);
        }
        if (box->finalizer) {
            box->finalizer(box->native_ptr, box->userdata);
        }
    }
    delete box;
}

static const JSClassOps kNativeObjClassOps = {
    nullptr,  // addProperty
    nullptr,  // delProperty
    nullptr,  // enumerate
    nullptr,  // newEnumerate
    nullptr,  // resolve
    nullptr,  // mayResolve
    native_obj_finalize,
    nullptr,  // call
    nullptr,  // construct
    nullptr,  // trace
};

static const JSClass kNativeObjClass = {
    "GjsNativeObject",
    JSCLASS_HAS_RESERVED_SLOTS(2) | JSCLASS_FOREGROUND_FINALIZE,
    &kNativeObjClassOps,
    nullptr,
    nullptr,
    nullptr,
};

void sm_trace_handle_slab(JSTracer* trc, void* data) {
    auto* ctx = static_cast<SmContext*>(data);
    if (!ctx) return;
    for (auto& slot : ctx->handle_slab) {
        if (slot.refcount > 0) {
            JS::TraceEdge(trc, &slot.value, "gjs-handle-slab");
        }
    }
    for (auto& p : ctx->pending_unhandled_rejections) {
        if (p) {
            JS::TraceEdge(trc, &p, "gjs-unhandled-rejection");
        }
    }
}

GjsValueHandle alloc_handle(SmContext* ctx, const JS::Value& val) {
    uint32_t idx = 0;
    if (!ctx->free_list.empty()) {
        idx = ctx->free_list.back();
        ctx->free_list.pop_back();
    } else {
        if (ctx->handle_slab.size() >= kMaxSlabSlots) {
            return GJS_VALUE_HANDLE_INVALID;
        }
        idx = static_cast<uint32_t>(ctx->handle_slab.size());
        ctx->handle_slab.emplace_back();
    }
    HandleSlot& slot = ctx->handle_slab[idx];
    slot.value.set(val);
    slot.refcount = 1;
    ctx->live_handle_count++;
    return gjs_handle_make(ctx->context_id, pack_slab_local_id(idx, slot.generation));
}

GjsStatus lookup_handle(SmContext* ctx, GjsValueHandle h, JS::MutableHandleValue out) {
    if (h == GJS_VALUE_HANDLE_INVALID) return GJS_ERR_INVALID_ARG;
    if (gjs_handle_context_id(h) != ctx->context_id) return GJS_ERR_CROSS_ENGINE;
    uint64_t local_id = gjs_handle_local_id(h);
    uint32_t idx = unpack_slab_index(local_id);
    uint16_t gen = unpack_slab_generation(local_id);
    if (idx >= ctx->handle_slab.size()) return GJS_ERR_INVALID_ARG;
    HandleSlot& slot = ctx->handle_slab[idx];
    if (slot.refcount == 0 || slot.generation != gen) return GJS_ERR_INVALID_ARG;
    out.set(slot.value.get());
    return GJS_OK;
}

void release_handle_internal(SmContext* ctx, GjsValueHandle h) {
    if (!ctx || h == GJS_VALUE_HANDLE_INVALID) return;
    if (gjs_handle_context_id(h) != ctx->context_id) return;
    uint64_t local_id = gjs_handle_local_id(h);
    uint32_t idx = unpack_slab_index(local_id);
    uint16_t gen = unpack_slab_generation(local_id);
    if (idx >= ctx->handle_slab.size()) return;
    HandleSlot& slot = ctx->handle_slab[idx];
    if (slot.refcount == 0 || slot.generation != gen) return;
    if (slot.refcount > 1) {
        slot.refcount--;
    } else {
        slot.value.set(JS::UndefinedValue());
        slot.refcount = 0;
        slot.generation = bump_generation(slot.generation);
        ctx->free_list.push_back(idx);
        ctx->live_handle_count--;
    }
}

void sm_record_profile_sample(SmRuntime* rt, const std::string& fn_name,
                              const std::string& url, int32_t line) {
    if (!rt || !rt->profiling_active) return;
    rt->profile_samples.push_back(SmProfileSample{fn_name, url, line, monotonic_micros()});
}

void capture_pending_exception(SmContext* ctx) {
    JSContext* cx = ctx->rt->cx;
    ctx->last_exception = StoredException{};
    if (!JS_IsExceptionPending(cx)) return;

    ctx->last_exception.present = true;
    JS::ExceptionStack exn_stack(cx);
    if (!JS::StealPendingExceptionStack(cx, &exn_stack)) {
        JS_ClearPendingException(cx);
        ctx->last_exception.message = "Unknown SpiderMonkey exception";
        return;
    }

    JS::ErrorReportBuilder report(cx);
    if (report.init(cx, exn_stack, JS::ErrorReportBuilder::WithSideEffects)) {
        const JSErrorReport* r = report.report();
        if (r) {
            if (r->message().c_str()) {
                ctx->last_exception.message = r->message().c_str();
            }
            if (r->filename.c_str()) {
                ctx->last_exception.filename = r->filename.c_str();
            }
            ctx->last_exception.line = r->lineno;
            ctx->last_exception.column = r->column.oneOriginValue();
        }
    }

    JS::RootedValue exc_val(cx, exn_stack.exception());
    if (exc_val.isObject()) {
        JS::RootedObject exc_obj(cx, &exc_val.toObject());
        JS::RootedValue stack_v(cx);
        if (JS_GetProperty(cx, exc_obj, "stack", &stack_v) && stack_v.isString()) {
            ctx->last_exception.stack = js_str_to_utf8(cx, stack_v.toString());
        }
        if (ctx->last_exception.message.empty()) {
            JS::RootedValue msg_v(cx);
            if (JS_GetProperty(cx, exc_obj, "message", &msg_v) && msg_v.isString()) {
                ctx->last_exception.message = js_str_to_utf8(cx, msg_v.toString());
            }
        }
    }
    if (ctx->last_exception.message.empty()) {
        JS::RootedString s(cx, JS::ToString(cx, exc_val));
        if (s) ctx->last_exception.message = js_str_to_utf8(cx, s);
    }
    JS_ClearPendingException(cx);
}

void throw_sm_error(JSContext* cx, GjsErrorKind kind, const std::string& msg) {
    /* Construct proper JS Error/TypeError/RangeError/ReferenceError/SyntaxError instance */
    const char* ctor_name = "Error";
    switch (kind) {
        case GJS_ERROR_TYPE: ctor_name = "TypeError"; break;
        case GJS_ERROR_RANGE: ctor_name = "RangeError"; break;
        case GJS_ERROR_REFERENCE: ctor_name = "ReferenceError"; break;
        case GJS_ERROR_SYNTAX: ctor_name = "SyntaxError"; break;
        case GJS_ERROR_GENERIC:
        default: ctor_name = "Error"; break;
    }
    JS::RootedObject global(cx, JS::CurrentGlobalOrNull(cx));
    JS::RootedValue ctor_val(cx);
    JS::RootedString msg_str(cx, utf8_to_js_str(cx, msg.data(), msg.size()));
    if (global && msg_str && JS_GetProperty(cx, global, ctor_name, &ctor_val) && ctor_val.isObject()) {
        JS::RootedValueArray<1> argv(cx);
        argv[0].setString(msg_str);
        JS::RootedObject err_obj(cx);
        if (JS::Construct(cx, ctor_val, argv, &err_obj)) {
            JS::RootedValue err_val(cx, JS::ObjectValue(*err_obj));
            JS_SetPendingException(cx, err_val);
            return;
        }
    }
    JS_ReportErrorUTF8(cx, "%s", msg.c_str());
}

bool sm_native_fn_trampoline(JSContext* cx, unsigned argc, JS::Value* vp) {
    JS::CallArgs args = JS::CallArgsFromVp(argc, vp);
    JSObject& callee = args.callee();
    JS::Value slot_val = js::GetFunctionNativeReserved(&callee, 0);
    if (slot_val.isUndefined()) return true;
    auto* box = static_cast<CallbackBox*>(slot_val.toPrivate());
    if (!box || !box->ctx || !box->cb) return true;
    SmContext* ctx = box->ctx;
    DepthGuard jg(ctx->js_call_depth);

    JS::RootedObject constructed_this(cx);
    JS::RootedValue this_val(cx);
    if (args.isConstructing()) {
        JS::RootedObject proto(cx);
        if (args.newTarget().isObject()) {
            JS::RootedObject nt(cx, &args.newTarget().toObject());
            JS::RootedValue pv(cx);
            if (JS_GetProperty(cx, nt, "prototype", &pv) && pv.isObject()) {
                proto = &pv.toObject();
            }
        }
        constructed_this = proto ? JS_NewObjectWithGivenProto(cx, nullptr, proto)
                                 : JS_NewPlainObject(cx);
        if (!constructed_this) return false;
        this_val.setObject(*constructed_this);
    } else {
        this_val.set(args.thisv());
    }

    GjsValueHandle this_h = alloc_handle(ctx, this_val);
    std::vector<GjsValueHandle> argv_h;
    argv_h.reserve(argc);
    for (unsigned i = 0; i < argc; ++i) {
        argv_h.push_back(alloc_handle(ctx, args[i]));
    }

    GjsCallbackArgs cb_args{};
    cb_args.ctx = reinterpret_cast<GjsEngineContext*>(ctx);
    cb_args.this_val = this_h;
    cb_args.argv = argv_h.empty() ? nullptr : argv_h.data();
    cb_args.argc = argv_h.size();
    cb_args.is_construct = args.isConstructing();
    cb_args.userdata = box->userdata;

    GjsValueHandle out_h = GJS_VALUE_HANDLE_INVALID;
    GjsStatus st = box->cb(&cb_args, &out_h);

    for (GjsValueHandle ah : argv_h) {
        release_handle_internal(ctx, ah);
    }
    release_handle_internal(ctx, this_h);

    if (ctx->pending_throw.active) {
        PendingThrow pt = std::move(ctx->pending_throw);
        ctx->pending_throw = PendingThrow{};
        if (out_h != GJS_VALUE_HANDLE_INVALID) release_handle_internal(ctx, out_h);
        throw_sm_error(cx, pt.kind, pt.message);
        return false;
    }

    if (st == GJS_ERR_EXCEPTION) {
        if (out_h != GJS_VALUE_HANDLE_INVALID) release_handle_internal(ctx, out_h);
        if (ctx->last_exception.present) {
            std::string m = ctx->last_exception.message;
            ctx->last_exception = StoredException{};
            throw_sm_error(cx, GJS_ERROR_GENERIC, m);
        } else if (!JS_IsExceptionPending(cx)) {
            throw_sm_error(cx, GJS_ERROR_GENERIC, "Native callback exception");
        }
        return false;
    }

    if (st != GJS_OK) {
        if (out_h != GJS_VALUE_HANDLE_INVALID) release_handle_internal(ctx, out_h);
        throw_sm_error(cx, GJS_ERROR_GENERIC, "Native callback failed");
        return false;
    }

    if (out_h != GJS_VALUE_HANDLE_INVALID) {
        JS::RootedValue ret_v(cx);
        if (lookup_handle(ctx, out_h, &ret_v) == GJS_OK) {
            if (args.isConstructing() && !ret_v.isObject()) {
                args.rval().setObject(*constructed_this);
            } else {
                args.rval().set(ret_v);
            }
        } else if (args.isConstructing()) {
            args.rval().setObject(*constructed_this);
        } else {
            args.rval().setUndefined();
        }
        release_handle_internal(ctx, out_h);
    } else if (args.isConstructing()) {
        args.rval().setObject(*constructed_this);
    } else {
        args.rval().setUndefined();
    }
    return true;
}

/* ---------------- ES Modules & Synthetic Modules ---------------- */

struct SmSyntheticSetterCtx {
    SmContext* ctx = nullptr;
    JSContext* cx = nullptr;
    JS::HandleObject target_obj;
};

GjsStatus sm_synthetic_export_setter(GjsEngineContext* c, const char* export_name,
                                     GjsValueHandle value, void* setter_ctx_ptr) {
    auto* sc = static_cast<SmSyntheticSetterCtx*>(setter_ctx_ptr);
    if (!sc || !export_name || smctx(c) != sc->ctx) return GJS_ERR_INVALID_ARG;
    JS::RootedValue v(sc->cx);
    GjsStatus st = lookup_handle(sc->ctx, value, &v);
    if (st != GJS_OK) return st;
    if (!JS_DefineProperty(sc->cx, sc->target_obj, export_name, v, JSPROP_ENUMERATE)) {
        return GJS_ERR_INTERNAL;
    }
    return GJS_OK;
}

bool sm_get_synthetic_helper(JSContext* cx, unsigned argc, JS::Value* vp) {
    JS::CallArgs args = JS::CallArgsFromVp(argc, vp);
    SmContext* ctx = current_sm_ctx(cx);
    if (!ctx || argc < 1 || !args[0].isString()) {
        args.rval().setUndefined();
        return true;
    }
    std::string spec = js_str_to_utf8(cx, args[0].toString());
    auto it = ctx->synthetic_exports_by_spec.find(spec);
    if (it == ctx->synthetic_exports_by_spec.end() || !it->second) {
        args.rval().setUndefined();
        return true;
    }
    args.rval().setObject(*it->second->get());
    return true;
}

std::string json_escape_str(const std::string& s) {
    std::string out;
    out.reserve(s.size() + 2);
    out.push_back('"');
    for (unsigned char ch : s) {
        switch (ch) {
            case '"': out += "\\\""; break;
            case '\\': out += "\\\\"; break;
            case '\b': out += "\\b"; break;
            case '\f': out += "\\f"; break;
            case '\n': out += "\\n"; break;
            case '\r': out += "\\r"; break;
            case '\t': out += "\\t"; break;
            default:
                if (ch < 0x20) {
                    char buf[8];
                    std::snprintf(buf, sizeof(buf), "\\u%04x", static_cast<unsigned>(ch));
                    out += buf;
                } else {
                    out.push_back(static_cast<char>(ch));
                }
                break;
        }
    }
    out.push_back('"');
    return out;
}

JSObject* compile_sm_module(SmContext* ctx, const std::string& canonical,
                            const char* src, size_t len) {
    JSContext* cx = ctx->rt->cx;
    JS::CompileOptions opts(cx);
    opts.setFileAndLine(canonical.c_str(), 1);

    JS::SourceText<mozilla::Utf8Unit> src_buf;
    if (!src_buf.init(cx, src, len, JS::SourceOwnership::Borrowed)) {
        return nullptr;
    }
    JS::RootedObject mod(cx, JS::CompileModule(cx, opts, src_buf));
    if (!mod) return nullptr;

    JS::RootedString canon_str(cx, utf8_to_js_str(cx, canonical.data(), canonical.size()));
    if (!canon_str) return nullptr;
    JS::SetModulePrivate(mod, JS::StringValue(canon_str));

    ctx->modules_by_spec[canonical] =
        std::make_unique<JS::PersistentRooted<JSObject*>>(cx, mod);
    return mod;
}

JSObject* sm_load_or_compile_module(SmContext* ctx, const std::string& referrer,
                                    const std::string& specifier) {
    JSContext* cx = ctx->rt->cx;
    if (!ctx->module_resolver) {
        throw_sm_error(cx, GJS_ERROR_GENERIC, "No module resolver registered for: " + specifier);
        return nullptr;
    }

    GjsResolvedModule resolved{};
    GjsStatus st = ctx->module_resolver(
        reinterpret_cast<GjsEngineContext*>(ctx),
        referrer.empty() ? nullptr : referrer.c_str(),
        specifier.c_str(),
        &resolved,
        ctx->module_resolver_userdata);

    auto cleanup = [&]() {
        if (resolved.release_fn) {
            resolved.release_fn(&resolved);
            resolved.release_fn = nullptr;
        }
    };

    if (st != GJS_OK || resolved.kind == GJS_MOD_NOT_FOUND) {
        cleanup();
        if (ctx->pending_throw.active) {
            PendingThrow pt = std::move(ctx->pending_throw);
            ctx->pending_throw = PendingThrow{};
            throw_sm_error(cx, pt.kind, pt.message);
        } else {
            throw_sm_error(cx, GJS_ERROR_GENERIC, "Module not found: " + specifier);
        }
        return nullptr;
    }

    std::string canonical = resolved.canonical_specifier ? resolved.canonical_specifier : specifier;
    auto cached = ctx->modules_by_spec.find(canonical);
    if (cached != ctx->modules_by_spec.end() && cached->second) {
        cleanup();
        return cached->second->get();
    }

    if (resolved.kind == GJS_MOD_SOURCE) {
        std::string src(resolved.source_utf8 ? resolved.source_utf8 : "", resolved.source_len);
        cleanup();
        return compile_sm_module(ctx, canonical, src.data(), src.size());
    }

    if (resolved.kind == GJS_MOD_SYNTHETIC) {
        std::vector<std::string> export_names;
        export_names.reserve(resolved.export_count);
        for (size_t i = 0; i < resolved.export_count; ++i) {
            if (resolved.export_names && resolved.export_names[i]) {
                export_names.emplace_back(resolved.export_names[i]);
            }
        }
        GjsSyntheticEvalCallback eval_cb = resolved.synthetic_eval;
        void* eval_ud = resolved.synthetic_userdata;
        cleanup();

        JS::RootedObject bag(cx, JS_NewPlainObject(cx));
        if (!bag) return nullptr;
        SmSyntheticSetterCtx sc{ctx, cx, bag};
        GjsStatus est = eval_cb(
            reinterpret_cast<GjsEngineContext*>(ctx),
            canonical.c_str(),
            sm_synthetic_export_setter,
            &sc,
            eval_ud);
        if (ctx->pending_throw.active) {
            PendingThrow pt = std::move(ctx->pending_throw);
            ctx->pending_throw = PendingThrow{};
            throw_sm_error(cx, pt.kind, pt.message);
            return nullptr;
        }
        if (est != GJS_OK) {
            throw_sm_error(cx, GJS_ERROR_GENERIC, "Synthetic module evaluation failed: " + canonical);
            return nullptr;
        }

        ctx->synthetic_exports_by_spec[canonical] =
            std::make_unique<JS::PersistentRooted<JSObject*>>(cx, bag);

        std::string wrapper = "const __ns = globalThis.__gjs_internal_get_synthetic(" +
                              json_escape_str(canonical) + ");\n";
        for (const auto& name : export_names) {
            if (name == "default") {
                wrapper += "export default __ns[\"default\"];\n";
            } else {
                wrapper += "export const " + name + " = __ns[" + json_escape_str(name) + "];\n";
            }
        }
        return compile_sm_module(ctx, canonical, wrapper.data(), wrapper.size());
    }

    cleanup();
    return nullptr;
}

JSObject* sm_module_resolve_hook(JSContext* cx,
                                 JS::HandleValue referencing_private,
                                 JS::HandleObject module_request) {
    SmContext* ctx = current_sm_ctx(cx);
    if (!ctx) return nullptr;
    std::string ref;
    if (referencing_private.isString()) {
        ref = js_str_to_utf8(cx, referencing_private.toString());
    }
    JS::RootedString spec_str(cx, JS::GetModuleRequestSpecifier(cx, module_request));
    if (!spec_str) return nullptr;
    std::string spec = js_str_to_utf8(cx, spec_str);
    return sm_load_or_compile_module(ctx, ref, spec);
}

bool sm_module_metadata_hook(JSContext* cx, JS::HandleValue private_value,
                             JS::HandleObject meta_object) {
    if (private_value.isString()) {
        return JS_DefineProperty(cx, meta_object, "url", private_value, JSPROP_ENUMERATE);
    }
    return true;
}

bool sm_dynamic_import_hook(JSContext* cx,
                            JS::HandleValue referencing_private,
                            JS::HandleObject module_request,
                            JS::HandleObject promise) {
    SmContext* ctx = current_sm_ctx(cx);
    if (!ctx) return false;

    std::string ref;
    if (referencing_private.isString()) {
        ref = js_str_to_utf8(cx, referencing_private.toString());
    }
    JS::RootedString spec_str(cx, JS::GetModuleRequestSpecifier(cx, module_request));
    if (!spec_str) return false;
    std::string spec = js_str_to_utf8(cx, spec_str);

    JS::RootedObject mod(cx, sm_load_or_compile_module(ctx, ref, spec));
    if (!mod) {
        return JS::FinishDynamicModuleImport(cx, nullptr, referencing_private, module_request, promise);
    }
    if (!JS::ModuleIsLinked(mod) && !JS::ModuleLink(cx, mod)) {
        return JS::FinishDynamicModuleImport(cx, nullptr, referencing_private, module_request, promise);
    }
    JS::RootedValue eval_rval(cx);
    {
        DepthGuard jg(ctx->js_call_depth);
        if (!JS::ModuleEvaluate(cx, mod, &eval_rval)) {
            return JS::FinishDynamicModuleImport(cx, nullptr, referencing_private, module_request, promise);
        }
    }
    JS::RootedObject eval_promise(cx);
    if (eval_rval.isObject()) {
        eval_promise = &eval_rval.toObject();
    }
    return JS::FinishDynamicModuleImport(cx, eval_promise, referencing_private, module_request, promise);
}

void sm_remove_pending_rejection(SmContext* ctx, JSObject* promise) {
    if (!ctx || !promise) return;
    for (auto it = ctx->pending_unhandled_rejections.begin();
         it != ctx->pending_unhandled_rejections.end(); ++it) {
        if (it->get() == promise) {
            it->set(nullptr);
            ctx->pending_unhandled_rejections.erase(it);
            return;
        }
    }
}

void sm_extract_rejection_strings(JSContext* cx, JS::HandleValue reason,
                                  std::string& out_reason,
                                  std::string& out_stack) {
    out_reason.clear();
    out_stack.clear();
    if (reason.isUndefined()) {
        out_reason = "undefined";
        return;
    }
    if (reason.isNull()) {
        out_reason = "null";
        return;
    }
    if (reason.isObject()) {
        JS::RootedObject robj(cx, &reason.toObject());
        JS::RootedValue stack_v(cx);
        if (JS_GetProperty(cx, robj, "stack", &stack_v) && stack_v.isString()) {
            out_stack = js_str_to_utf8(cx, stack_v.toString());
        } else if (JS_IsExceptionPending(cx)) {
            JS_ClearPendingException(cx);
        }
    }
    JS::RootedString s(cx, JS::ToString(cx, reason));
    if (s) {
        out_reason = js_str_to_utf8(cx, s);
    } else {
        if (JS_IsExceptionPending(cx)) {
            JS_ClearPendingException(cx);
        }
        out_reason = "<unprintable rejection reason>";
    }
}

void sm_flush_unhandled_rejections(SmContext* ctx) {
    if (!ctx || !ctx->rt || !ctx->rt->cx || ctx->pending_unhandled_rejections.empty()) return;
    JSContext* cx = ctx->rt->cx;
    JS::RootedObjectVector batch(cx);
    if (batch.reserve(ctx->pending_unhandled_rejections.size())) {
        for (auto& hp : ctx->pending_unhandled_rejections) {
            if (hp) {
                (void)batch.append(hp.get());
            }
            hp.set(nullptr);
        }
    } else {
        for (auto& hp : ctx->pending_unhandled_rejections) {
            hp.set(nullptr);
        }
    }
    ctx->pending_unhandled_rejections.clear();

    if (!ctx->unhandled_rejection_cb) return;

    for (size_t i = 0; i < batch.length(); ++i) {
        JS::RootedObject promise(cx, batch[i]);
        if (!promise) continue;
        if (JS::GetPromiseState(promise) != JS::PromiseState::Rejected) continue;
        if (JS::GetPromiseIsHandled(promise)) continue;

        JS::RootedValue reason(cx, JS::GetPromiseResult(promise));
        std::string reason_utf8;
        std::string stack_utf8;
        sm_extract_rejection_strings(cx, reason, reason_utf8, stack_utf8);
        ctx->unhandled_rejection_cb(
            reinterpret_cast<GjsEngineContext*>(ctx),
            reason_utf8.c_str(),
            stack_utf8.c_str(),
            ctx->unhandled_rejection_userdata);
    }
}

void sm_drain_microtasks_internal(SmContext* ctx, bool flush_rejections) {
    if (!ctx || !ctx->rt || !ctx->rt->cx) return;
    if (ctx->draining_microtasks) return;
    {
        BoolGuard dg(ctx->draining_microtasks);
        js::RunJobs(ctx->rt->cx);
    }
    if (flush_rejections) {
        sm_flush_unhandled_rejections(ctx);
    }
}

void sm_promise_rejection_tracker(JSContext* cx, bool /*mutedErrors*/,
                                  JS::HandleObject promise,
                                  JS::PromiseRejectionHandlingState state,
                                  void* /*data*/) {
    SmContext* ctx = current_sm_ctx(cx);
    if (!ctx || !promise) return;
    if (state == JS::PromiseRejectionHandlingState::Unhandled) {
        for (const auto& existing : ctx->pending_unhandled_rejections) {
            if (existing.get() == promise.get()) return;
        }
        ctx->pending_unhandled_rejections.emplace_back(promise.get());
    } else if (state == JS::PromiseRejectionHandlingState::Handled) {
        sm_remove_pending_rejection(ctx, promise.get());
    }
}

/* ---------------- VTable Implementations ---------------- */

void sm_get_engine_info(GjsEngineInfo* out_info) {
    if (!out_info) return;
    out_info->abi_version = GJS_ENGINE_ABI_VERSION;
    out_info->kind = GJS_ENGINE_SPIDERMONKEY;
    out_info->caps = GJS_CAP_VALUE_API | GJS_CAP_ESM | GJS_CAP_SYNTHETIC_MODULES |
                     GJS_CAP_PROMISES | GJS_CAP_WEAK_FINALIZERS |
                     GJS_CAP_PROFILER | GJS_CAP_DEBUGGER | GJS_CAP_TYPED_ARRAYS |
                     GJS_CAP_FAST_API | GJS_CAP_CDP_INSPECTOR;
    out_info->engine_name = "Mozilla SpiderMonkey";
    out_info->engine_version = JS_GetImplementationVersion();
}

void sm_free_string(GjsOwnedString str) {
    if (str.data) std::free(str.data);
}

GjsStatus sm_runtime_create(const GjsRuntimeConfig* config, GjsEngineRuntime** out_rt) {
    if (!out_rt) return GJS_ERR_INVALID_ARG;
    if (!ensure_sm_initialized()) return GJS_ERR_INTERNAL;

    uint32_t max_bytes = JS::DefaultHeapMaxBytes;
    if (config && config->max_heap_bytes > 0) {
        max_bytes = static_cast<uint32_t>(config->max_heap_bytes);
    }

    JSContext* cx = JS_NewContext(max_bytes);
    if (!cx) return GJS_ERR_INTERNAL;

    if (!js::UseInternalJobQueues(cx)) {
        JS_DestroyContext(cx);
        return GJS_ERR_INTERNAL;
    }
    if (!JS::InitSelfHostedCode(cx)) {
        JS_DestroyContext(cx);
        return GJS_ERR_INTERNAL;
    }

    auto* rt = new SmRuntime();
    rt->cx = cx;
    rt->diagnostics = config ? config->enable_diagnostics : false;
    JS_SetContextPrivate(cx, rt);

    JSRuntime* jsrt = JS_GetRuntime(cx);
    JS::SetModuleResolveHook(jsrt, sm_module_resolve_hook);
    JS::SetModuleMetadataHook(jsrt, sm_module_metadata_hook);
    JS::SetModuleDynamicImportHook(jsrt, sm_dynamic_import_hook);
    JS::SetPromiseRejectionTrackerCallback(cx, sm_promise_rejection_tracker, nullptr);

    *out_rt = reinterpret_cast<GjsEngineRuntime*>(rt);
    return GJS_OK;
}

void sm_context_destroy(GjsEngineContext* c);

void sm_runtime_destroy(GjsEngineRuntime* r) {
    auto* rt = smrt(r);
    if (!rt) return;

    std::vector<SmContext*> remaining(rt->contexts.begin(), rt->contexts.end());
    for (SmContext* ctx : remaining) {
        sm_context_destroy(reinterpret_cast<GjsEngineContext*>(ctx));
    }
    if (rt->cx) {
        JS_DestroyContext(rt->cx);
        rt->cx = nullptr;
    }
    delete rt;
}

GjsStatus sm_runtime_gc(GjsEngineRuntime* r, bool /*full*/) {
    auto* rt = smrt(r);
    if (!rt || !rt->cx) return GJS_ERR_INVALID_ARG;
    JS_GC(rt->cx);
    rt->gc_count++;
    return GJS_OK;
}

GjsStatus sm_runtime_memory_stats(GjsEngineRuntime* r, GjsMemoryStats* out_stats) {
    auto* rt = smrt(r);
    if (!rt || !rt->cx || !out_stats) return GJS_ERR_INVALID_ARG;

    uint64_t handles = 0;
    uint64_t natives = 0;
    for (SmContext* ctx : rt->contexts) {
        handles += ctx->live_handle_count;
        natives += ctx->live_natives.size();
    }

    size_t gc_bytes = JS_GetGCParameter(rt->cx, JSGC_BYTES);
    size_t max_bytes = JS_GetGCParameter(rt->cx, JSGC_MAX_BYTES);
    out_stats->used_heap_bytes = gc_bytes;
    out_stats->total_heap_bytes = max_bytes;
    out_stats->external_bytes = 0;
    out_stats->gc_count = rt->gc_count;
    out_stats->live_handles = handles;
    out_stats->live_native_objects = natives;
    return GJS_OK;
}

GjsStatus sm_context_create(GjsEngineRuntime* r, GjsEngineContext** out_ctx) {
    auto* rt = smrt(r);
    if (!rt || !rt->cx || !out_ctx) return GJS_ERR_INVALID_ARG;
    JSContext* cx = rt->cx;

    JS::RealmOptions options;
    JS::RootedObject global(cx, JS_NewGlobalObject(cx, &kGlobalClass, nullptr,
                                                   JS::FireOnNewGlobalHook, options));
    if (!global) return GJS_ERR_INTERNAL;

    JSAutoRealm ar(cx, global);
    /* Standard classes resolve lazily via JS::DefaultGlobalClassOps. */

    /* Install internal synthetic module lookup helper (non-enumerable) */
    if (!JS_DefineFunction(cx, global, "__gjs_internal_get_synthetic",
                           sm_get_synthetic_helper, 1, 0)) {
        return GJS_ERR_INTERNAL;
    }

    JS::RootedString sym_desc(cx, utf8_to_js_str(cx, "__gjs_native_holder__", 21));
    JS::Rooted<JS::Symbol*> nsym(cx, JS::NewSymbol(cx, sym_desc));
    if (!nsym) return GJS_ERR_INTERNAL;

    auto* ctx = new SmContext();
    ctx->rt = rt;
    ctx->context_id = kSmContextIdBase + (g_next_ctx_seq.fetch_add(1) & 0xFFFFFu);
    ctx->handle_slab.reserve(256);
    ctx->free_list.reserve(64);
    ctx->global = std::make_unique<JS::PersistentRooted<JSObject*>>(cx, global);
    ctx->native_sym = std::make_unique<JS::PersistentRooted<JS::Symbol*>>(cx, nsym);

    if (!JS_AddExtraGCRootsTracer(cx, sm_trace_handle_slab, ctx)) {
        delete ctx;
        return GJS_ERR_INTERNAL;
    }

    rt->contexts.insert(ctx);
    rt->ctx_by_global[global.get()] = ctx;

    *out_ctx = reinterpret_cast<GjsEngineContext*>(ctx);
    return GJS_OK;
}

void sm_context_destroy(GjsEngineContext* c) {
    auto* ctx = smctx(c);
    if (!ctx) return;

    if (ctx->rt && ctx->global) {
        ctx->rt->ctx_by_global.erase(ctx->global->get());
    }

    for (auto& p : ctx->pending_unhandled_rejections) {
        p.set(nullptr);
    }
    ctx->pending_unhandled_rejections.clear();
    for (auto& slot : ctx->handle_slab) {
        slot.value.set(JS::UndefinedValue());
        slot.refcount = 0;
    }
    ctx->handle_slab.clear();
    ctx->free_list.clear();
    ctx->live_handle_count = 0;
    if (ctx->rt && ctx->rt->cx) {
        JS_RemoveExtraGCRootsTracer(ctx->rt->cx, sm_trace_handle_slab, ctx);
    }
    ctx->modules_by_spec.clear();
    ctx->synthetic_exports_by_spec.clear();
    ctx->native_sym.reset();
    ctx->global.reset();

    if (ctx->rt && ctx->rt->cx) {
        JS_GC(ctx->rt->cx);
    }

    /* Finalize any remaining live native attachments deterministically. */
    std::vector<NativeBox*> natives(ctx->live_natives.begin(), ctx->live_natives.end());
    ctx->live_natives.clear();
    for (NativeBox* box : natives) {
        if (!box->finalized) {
            box->finalized = true;
            box->ctx = nullptr;
            if (box->finalizer) {
                box->finalizer(box->native_ptr, box->userdata);
            }
        }
        /* Note: if JSObject still exists until runtime destroy, finalize won't double-call
           because box->finalized == true and box->ctx == nullptr; wait for GC to delete box,
           or only delete after JS_GC if finalized by GC. To avoid UAF on GC sweep, detach ctx! */
    }

    for (auto& cb_box : ctx->live_callbacks) {
        if (cb_box && cb_box->userdata_finalizer && cb_box->userdata) {
            cb_box->userdata_finalizer(cb_box->userdata, nullptr);
        }
    }
    ctx->live_callbacks.clear();

    for (auto& acc_box : ctx->live_fast_accessors) {
        if (acc_box && acc_box->userdata_finalizer) {
            acc_box->userdata_finalizer(acc_box->userdata, nullptr);
        }
    }
    ctx->live_fast_accessors.clear();

    for (auto& vm_box : ctx->live_fast_void_methods) {
        if (vm_box && vm_box->userdata_finalizer) {
            vm_box->userdata_finalizer(vm_box->userdata, nullptr);
        }
    }
    ctx->live_fast_void_methods.clear();
    ctx->live_fast_i64.clear();

    if (ctx->rt) {
        ctx->rt->contexts.erase(ctx);
    }
    delete ctx;
}

GjsStatus sm_context_global(GjsEngineContext* c, GjsValueHandle* out_global) {
    auto* ctx = smctx(c);
    if (!ctx || !out_global) return GJS_ERR_INVALID_ARG;
    JS::Value gv = JS::ObjectValue(*ctx->global->get());
    *out_global = alloc_handle(ctx, gv);
    return GJS_OK;
}

GjsStatus sm_value_retain(GjsEngineContext* c, GjsValueHandle h) {
    auto* ctx = smctx(c);
    if (!ctx || h == GJS_VALUE_HANDLE_INVALID) return GJS_ERR_INVALID_ARG;
    if (gjs_handle_context_id(h) != ctx->context_id) return GJS_ERR_CROSS_ENGINE;
    uint64_t local_id = gjs_handle_local_id(h);
    uint32_t idx = unpack_slab_index(local_id);
    uint16_t gen = unpack_slab_generation(local_id);
    if (idx >= ctx->handle_slab.size()) return GJS_ERR_INVALID_ARG;
    HandleSlot& slot = ctx->handle_slab[idx];
    if (slot.refcount == 0 || slot.generation != gen) return GJS_ERR_INVALID_ARG;
    slot.refcount++;
    return GJS_OK;
}

void sm_value_release(GjsEngineContext* c, GjsValueHandle h) {
    release_handle_internal(smctx(c), h);
}

GjsValueKind sm_value_typeof(GjsEngineContext* c, GjsValueHandle h) {
    auto* ctx = smctx(c);
    if (!ctx || h == GJS_VALUE_HANDLE_INVALID) return GJS_VAL_INVALID;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedValue v(cx);
    if (lookup_handle(ctx, h, &v) != GJS_OK) return GJS_VAL_INVALID;

    if (v.isUndefined()) return GJS_VAL_UNDEFINED;
    if (v.isNull()) return GJS_VAL_NULL;
    if (v.isBoolean()) return GJS_VAL_BOOL;
    if (v.isInt32()) return GJS_VAL_INT32;
    if (v.isNumber()) return GJS_VAL_DOUBLE;
    if (v.isString()) return GJS_VAL_STRING;
    if (v.isObject()) {
        JS::RootedObject obj(cx, &v.toObject());
        if (JS_IsUint8Array(obj)) return GJS_VAL_UINT8_ARRAY;
        if (JS::IsPromiseObject(obj)) return GJS_VAL_PROMISE;
        if (JS_ObjectIsFunction(obj)) return GJS_VAL_FUNCTION;
        bool is_arr = false;
        if (JS::IsArrayObject(cx, obj, &is_arr) && is_arr) return GJS_VAL_ARRAY;
        if (JS_ErrorFromException(cx, obj)) return GJS_VAL_ERROR;
        return GJS_VAL_OBJECT;
    }
    return GJS_VAL_INVALID;
}

GjsStatus sm_value_make_undefined(GjsEngineContext* c, GjsValueHandle* out) {
    auto* ctx = smctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    *out = alloc_handle(ctx, JS::UndefinedValue());
    return GJS_OK;
}

GjsStatus sm_value_make_null(GjsEngineContext* c, GjsValueHandle* out) {
    auto* ctx = smctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    *out = alloc_handle(ctx, JS::NullValue());
    return GJS_OK;
}

GjsStatus sm_value_make_bool(GjsEngineContext* c, bool v, GjsValueHandle* out) {
    auto* ctx = smctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    *out = alloc_handle(ctx, JS::BooleanValue(v));
    return GJS_OK;
}

GjsStatus sm_value_make_i32(GjsEngineContext* c, int32_t v, GjsValueHandle* out) {
    auto* ctx = smctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    *out = alloc_handle(ctx, JS::Int32Value(v));
    return GJS_OK;
}

GjsStatus sm_value_make_f64(GjsEngineContext* c, double v, GjsValueHandle* out) {
    auto* ctx = smctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    *out = alloc_handle(ctx, JS::NumberValue(v));
    return GJS_OK;
}

GjsStatus sm_value_make_string(GjsEngineContext* c, const char* utf8, size_t len, GjsValueHandle* out) {
    auto* ctx = smctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JSString* s = utf8_to_js_str(cx, utf8, len);
    if (!s) return GJS_ERR_INTERNAL;
    *out = alloc_handle(ctx, JS::StringValue(s));
    return GJS_OK;
}

GjsStatus sm_value_get_bool(GjsEngineContext* c, GjsValueHandle h, bool* out) {
    auto* ctx = smctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedValue v(cx);
    GjsStatus st = lookup_handle(ctx, h, &v);
    if (st != GJS_OK) return st;
    *out = JS::ToBoolean(v);
    return GJS_OK;
}

GjsStatus sm_value_get_i32(GjsEngineContext* c, GjsValueHandle h, int32_t* out) {
    auto* ctx = smctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedValue v(cx);
    GjsStatus st = lookup_handle(ctx, h, &v);
    if (st != GJS_OK) return st;
    if (!v.isNumber()) return GJS_ERR_TYPE;
    int32_t res = 0;
    if (!JS::ToInt32(cx, v, &res)) {
        capture_pending_exception(ctx);
        return GJS_ERR_TYPE;
    }
    *out = res;
    return GJS_OK;
}

GjsStatus sm_value_get_f64(GjsEngineContext* c, GjsValueHandle h, double* out) {
    auto* ctx = smctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedValue v(cx);
    GjsStatus st = lookup_handle(ctx, h, &v);
    if (st != GJS_OK) return st;
    if (!v.isNumber()) return GJS_ERR_TYPE;
    double res = 0.0;
    if (!JS::ToNumber(cx, v, &res)) {
        capture_pending_exception(ctx);
        return GJS_ERR_TYPE;
    }
    *out = res;
    return GJS_OK;
}

GjsStatus sm_value_get_string(GjsEngineContext* c, GjsValueHandle h, GjsOwnedString* out) {
    auto* ctx = smctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedValue v(cx);
    GjsStatus st = lookup_handle(ctx, h, &v);
    if (st != GJS_OK) return st;
    if (!v.isString()) return GJS_ERR_TYPE;
    *out = make_owned_string(js_str_to_utf8(cx, v.toString()));
    return GJS_OK;
}

GjsStatus sm_value_to_string(GjsEngineContext* c, GjsValueHandle h, GjsOwnedString* out) {
    auto* ctx = smctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedValue v(cx);
    GjsStatus st = lookup_handle(ctx, h, &v);
    if (st != GJS_OK) return st;
    JS::RootedString s(cx, JS::ToString(cx, v));
    if (!s) {
        capture_pending_exception(ctx);
        return GJS_ERR_EXCEPTION;
    }
    *out = make_owned_string(js_str_to_utf8(cx, s));
    return GJS_OK;
}

GjsStatus sm_value_make_object(GjsEngineContext* c, GjsValueHandle* out) {
    auto* ctx = smctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedObject obj(cx, JS_NewPlainObject(cx));
    if (!obj) return GJS_ERR_INTERNAL;
    *out = alloc_handle(ctx, JS::ObjectValue(*obj));
    return GJS_OK;
}

JSObject* create_native_holder(SmContext* ctx, uint64_t class_tag, void* native_ptr,
                               GjsFinalizerCallback finalizer, void* finalizer_userdata) {
    JSContext* cx = ctx->rt->cx;
    JS::RootedObject obj(cx, JS_NewObject(cx, &kNativeObjClass));
    if (!obj) return nullptr;

    auto* box = new NativeBox();
    box->ctx = ctx;
    box->class_tag = class_tag;
    box->native_ptr = native_ptr;
    box->finalizer = finalizer;
    box->userdata = finalizer_userdata;
    ctx->live_natives.insert(box);

    JS::SetReservedSlot(obj, kNativeSlotBox, JS::PrivateValue(box));
    JS::SetReservedSlot(obj, kNativeSlotMagic, JS::PrivateUint32Value(0x474A534Eu));
    return obj;
}

GjsStatus sm_value_make_native_object(GjsEngineContext* c, uint64_t class_tag,
                                      void* native_ptr, GjsFinalizerCallback finalizer,
                                      void* finalizer_userdata, GjsValueHandle* out) {
    auto* ctx = smctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedObject obj(cx, create_native_holder(ctx, class_tag, native_ptr, finalizer, finalizer_userdata));
    if (!obj) return GJS_ERR_INTERNAL;
    *out = alloc_handle(ctx, JS::ObjectValue(*obj));
    return GJS_OK;
}

GjsStatus sm_value_set_native_ptr(GjsEngineContext* c, GjsValueHandle h,
                                  uint64_t class_tag, void* native_ptr,
                                  GjsFinalizerCallback finalizer,
                                  void* finalizer_userdata) {
    auto* ctx = smctx(c);
    if (!ctx) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedValue v(cx);
    GjsStatus st = lookup_handle(ctx, h, &v);
    if (st != GJS_OK) return st;
    if (!v.isObject()) return GJS_ERR_TYPE;
    JS::RootedObject obj(cx, &v.toObject());

    if (JS::GetClass(obj) == &kNativeObjClass) {
        JS::Value old_v = JS::GetReservedSlot(obj, kNativeSlotBox);
        if (!old_v.isUndefined()) {
            auto* old_box = static_cast<NativeBox*>(old_v.toPrivate());
            if (old_box && !old_box->finalized) {
                old_box->finalized = true;
                ctx->live_natives.erase(old_box);
                if (old_box->finalizer) old_box->finalizer(old_box->native_ptr, old_box->userdata);
            }
            delete old_box;
        }
        auto* box = new NativeBox();
        box->ctx = ctx;
        box->class_tag = class_tag;
        box->native_ptr = native_ptr;
        box->finalizer = finalizer;
        box->userdata = finalizer_userdata;
        ctx->live_natives.insert(box);
        JS::SetReservedSlot(obj, kNativeSlotBox, JS::PrivateValue(box));
        return GJS_OK;
    }

    JS::RootedObject holder(cx, create_native_holder(ctx, class_tag, native_ptr, finalizer, finalizer_userdata));
    if (!holder) return GJS_ERR_INTERNAL;
    JS::RootedId id(cx, JS::PropertyKey::Symbol(*ctx->native_sym));
    JS::RootedValue hval(cx, JS::ObjectValue(*holder));
    if (!JS_DefinePropertyById(cx, obj, id, hval, 0)) {
        capture_pending_exception(ctx);
        return GJS_ERR_INTERNAL;
    }
    return GJS_OK;
}

GjsStatus sm_value_get_native_ptr(GjsEngineContext* c, GjsValueHandle h,
                                  uint64_t expected_class_tag, void** out_ptr) {
    auto* ctx = smctx(c);
    if (!ctx || !out_ptr) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedValue v(cx);
    GjsStatus st = lookup_handle(ctx, h, &v);
    if (st != GJS_OK) return st;
    if (!v.isObject()) return GJS_ERR_TYPE;

    JS::RootedObject obj(cx, &v.toObject());
    JS::RootedObject holder(cx);
    if (JS::GetClass(obj) == &kNativeObjClass) {
        holder = obj;
    } else {
        JS::RootedId id(cx, JS::PropertyKey::Symbol(*ctx->native_sym));
        JS::RootedValue hv(cx);
        if (JS_GetPropertyById(cx, obj, id, &hv) && hv.isObject() &&
            JS::GetClass(&hv.toObject()) == &kNativeObjClass) {
            holder = &hv.toObject();
        }
    }
    if (!holder) return GJS_ERR_TYPE;

    JS::Value slot = JS::GetReservedSlot(holder, kNativeSlotBox);
    if (slot.isUndefined()) return GJS_ERR_TYPE;
    auto* box = static_cast<NativeBox*>(slot.toPrivate());
    if (!box || box->finalized || box->class_tag != expected_class_tag) {
        return GJS_ERR_TYPE;
    }
    *out_ptr = box->native_ptr;
    return GJS_OK;
}

GjsStatus sm_value_make_array(GjsEngineContext* c, size_t len, GjsValueHandle* out) {
    auto* ctx = smctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedObject arr(cx, JS::NewArrayObject(cx, len));
    if (!arr) return GJS_ERR_INTERNAL;
    *out = alloc_handle(ctx, JS::ObjectValue(*arr));
    return GJS_OK;
}

GjsStatus sm_array_length(GjsEngineContext* c, GjsValueHandle arr_h, size_t* out_len) {
    auto* ctx = smctx(c);
    if (!ctx || !out_len) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedValue v(cx);
    GjsStatus st = lookup_handle(ctx, arr_h, &v);
    if (st != GJS_OK) return st;
    if (!v.isObject()) return GJS_ERR_TYPE;
    JS::RootedObject obj(cx, &v.toObject());
    uint32_t len = 0;
    if (!JS::GetArrayLength(cx, obj, &len)) {
        capture_pending_exception(ctx);
        return GJS_ERR_TYPE;
    }
    *out_len = len;
    return GJS_OK;
}

GjsStatus sm_array_get(GjsEngineContext* c, GjsValueHandle arr_h, size_t index, GjsValueHandle* out) {
    auto* ctx = smctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedValue av(cx);
    GjsStatus st = lookup_handle(ctx, arr_h, &av);
    if (st != GJS_OK) return st;
    if (!av.isObject()) return GJS_ERR_TYPE;
    JS::RootedObject obj(cx, &av.toObject());
    JS::RootedValue elem(cx);
    if (!JS_GetElement(cx, obj, static_cast<uint32_t>(index), &elem)) {
        capture_pending_exception(ctx);
        return GJS_ERR_EXCEPTION;
    }
    *out = alloc_handle(ctx, elem);
    return GJS_OK;
}

GjsStatus sm_array_set(GjsEngineContext* c, GjsValueHandle arr_h, size_t index, GjsValueHandle val_h) {
    auto* ctx = smctx(c);
    if (!ctx) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedValue av(cx), vv(cx);
    GjsStatus st = lookup_handle(ctx, arr_h, &av);
    if (st != GJS_OK) return st;
    st = lookup_handle(ctx, val_h, &vv);
    if (st != GJS_OK) return st;
    if (!av.isObject()) return GJS_ERR_TYPE;
    JS::RootedObject obj(cx, &av.toObject());
    if (!JS_SetElement(cx, obj, static_cast<uint32_t>(index), vv)) {
        capture_pending_exception(ctx);
        return GJS_ERR_EXCEPTION;
    }
    return GJS_OK;
}

GjsStatus sm_object_get_property(GjsEngineContext* c, GjsValueHandle obj_h, const char* key, GjsValueHandle* out) {
    auto* ctx = smctx(c);
    if (!ctx || !key || !out) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedValue ov(cx);
    GjsStatus st = lookup_handle(ctx, obj_h, &ov);
    if (st != GJS_OK) return st;
    if (!ov.isObject()) return GJS_ERR_TYPE;
    JS::RootedObject obj(cx, &ov.toObject());
    JS::RootedValue res(cx);
    if (!JS_GetProperty(cx, obj, key, &res)) {
        capture_pending_exception(ctx);
        return GJS_ERR_EXCEPTION;
    }
    *out = alloc_handle(ctx, res);
    return GJS_OK;
}

GjsStatus sm_object_set_property(GjsEngineContext* c, GjsValueHandle obj_h, const char* key, GjsValueHandle val_h) {
    auto* ctx = smctx(c);
    if (!ctx || !key) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedValue ov(cx), vv(cx);
    GjsStatus st = lookup_handle(ctx, obj_h, &ov);
    if (st != GJS_OK) return st;
    st = lookup_handle(ctx, val_h, &vv);
    if (st != GJS_OK) return st;
    if (!ov.isObject()) return GJS_ERR_TYPE;
    JS::RootedObject obj(cx, &ov.toObject());
    if (!JS_SetProperty(cx, obj, key, vv)) {
        capture_pending_exception(ctx);
        return GJS_ERR_EXCEPTION;
    }
    return GJS_OK;
}

GjsStatus sm_object_has_property(GjsEngineContext* c, GjsValueHandle obj_h, const char* key, bool* out) {
    auto* ctx = smctx(c);
    if (!ctx || !key || !out) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedValue ov(cx);
    GjsStatus st = lookup_handle(ctx, obj_h, &ov);
    if (st != GJS_OK) return st;
    if (!ov.isObject()) return GJS_ERR_TYPE;
    JS::RootedObject obj(cx, &ov.toObject());
    bool found = false;
    if (!JS_HasProperty(cx, obj, key, &found)) {
        capture_pending_exception(ctx);
        return GJS_ERR_EXCEPTION;
    }
    *out = found;
    return GJS_OK;
}

JSObject* make_sm_function_obj(SmContext* ctx, const char* name, GjsNativeCallback cb,
                               void* userdata, GjsFinalizerCallback userdata_finalizer,
                               bool constructible) {
    JSContext* cx = ctx->rt->cx;
    auto box = std::make_unique<CallbackBox>();
    box->ctx = ctx;
    box->cb = cb;
    box->userdata = userdata;
    box->userdata_finalizer = userdata_finalizer;
    CallbackBox* raw = box.get();
    ctx->live_callbacks.push_back(std::move(box));

    unsigned flags = constructible ? JSFUN_CONSTRUCTOR : 0;
    JSFunction* fn = js::NewFunctionWithReserved(cx, sm_native_fn_trampoline, 0, flags,
                                                 name ? name : "");
    if (!fn) return nullptr;
    JSObject* fn_obj = JS_GetFunctionObject(fn);
    js::SetFunctionNativeReserved(fn_obj, 0, JS::PrivateValue(raw));
    if (constructible) {
        JS::RootedObject rfn(cx, fn_obj);
        JS::RootedObject proto(cx, JS_NewPlainObject(cx));
        if (proto) {
            JS::RootedValue proto_v(cx, JS::ObjectValue(*proto));
            JS_DefineProperty(cx, rfn, "prototype", proto_v, 0);
            JS::RootedValue fn_v(cx, JS::ObjectValue(*rfn));
            JS_DefineProperty(cx, proto, "constructor", fn_v, 0);
        }
    }
    return fn_obj;
}

GjsStatus sm_object_define_accessor(GjsEngineContext* c, GjsValueHandle obj_h,
                                    const char* key, GjsNativeCallback getter,
                                    GjsNativeCallback setter, void* userdata,
                                    GjsFinalizerCallback userdata_finalizer) {
    auto* ctx = smctx(c);
    if (!ctx || !key || (!getter && !setter)) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedValue ov(cx);
    GjsStatus st = lookup_handle(ctx, obj_h, &ov);
    if (st != GJS_OK) return st;
    if (!ov.isObject()) return GJS_ERR_TYPE;
    JS::RootedObject obj(cx, &ov.toObject());

    JS::RootedObject getter_obj(cx);
    JS::RootedObject setter_obj(cx);
    bool fin_assigned = false;
    if (getter) {
        getter_obj = make_sm_function_obj(ctx, key, getter, userdata, userdata_finalizer, false);
        if (!getter_obj) return GJS_ERR_INTERNAL;
        fin_assigned = true;
    }
    if (setter) {
        setter_obj = make_sm_function_obj(ctx, key, setter, userdata,
                                          fin_assigned ? nullptr : userdata_finalizer, false);
        if (!setter_obj) return GJS_ERR_INTERNAL;
    }
    if (!JS_DefineProperty(cx, obj, key, getter_obj, setter_obj, JSPROP_ENUMERATE)) {
        capture_pending_exception(ctx);
        return GJS_ERR_EXCEPTION;
    }
    return GJS_OK;
}

GjsStatus sm_object_get_own_keys(GjsEngineContext* c, GjsValueHandle obj_h, GjsValueHandle* out_array) {
    auto* ctx = smctx(c);
    if (!ctx || !out_array) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedValue ov(cx);
    GjsStatus st = lookup_handle(ctx, obj_h, &ov);
    if (st != GJS_OK) return st;
    if (!ov.isObject()) return GJS_ERR_TYPE;
    JS::RootedObject obj(cx, &ov.toObject());

    JS::Rooted<JS::IdVector> ids(cx, JS::IdVector(cx));
    if (!JS_Enumerate(cx, obj, &ids)) {
        capture_pending_exception(ctx);
        return GJS_ERR_EXCEPTION;
    }
    JS::RootedObject arr(cx, JS::NewArrayObject(cx, ids.get().length()));
    if (!arr) return GJS_ERR_INTERNAL;
    for (size_t i = 0; i < ids.get().length(); ++i) {
        JS::RootedValue kv(cx);
        if (JS_IdToValue(cx, ids.get()[i], &kv)) {
            JS::RootedString ks(cx, JS::ToString(cx, kv));
            if (ks) {
                JS::RootedValue sv(cx, JS::StringValue(ks));
                JS_SetElement(cx, arr, static_cast<uint32_t>(i), sv);
            }
        }
    }
    *out_array = alloc_handle(ctx, JS::ObjectValue(*arr));
    return GJS_OK;
}

GjsStatus sm_object_set_prototype(GjsEngineContext* c, GjsValueHandle obj_h, GjsValueHandle proto_h) {
    auto* ctx = smctx(c);
    if (!ctx) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedValue ov(cx), pv(cx);
    GjsStatus st = lookup_handle(ctx, obj_h, &ov);
    if (st != GJS_OK) return st;
    st = lookup_handle(ctx, proto_h, &pv);
    if (st != GJS_OK) return st;
    if (!ov.isObject()) return GJS_ERR_TYPE;
    JS::RootedObject obj(cx, &ov.toObject());
    JS::RootedObject proto(cx, pv.isObject() ? &pv.toObject() : nullptr);
    if (!JS_SetPrototype(cx, obj, proto)) {
        capture_pending_exception(ctx);
        return GJS_ERR_EXCEPTION;
    }
    return GJS_OK;
}

GjsStatus sm_object_get_prototype(GjsEngineContext* c, GjsValueHandle obj_h, GjsValueHandle* out_proto) {
    auto* ctx = smctx(c);
    if (!ctx || !out_proto) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedValue ov(cx);
    GjsStatus st = lookup_handle(ctx, obj_h, &ov);
    if (st != GJS_OK) return st;
    if (!ov.isObject()) return GJS_ERR_TYPE;
    JS::RootedObject obj(cx, &ov.toObject());
    JS::RootedObject proto(cx);
    if (!JS_GetPrototype(cx, obj, &proto)) {
        capture_pending_exception(ctx);
        return GJS_ERR_EXCEPTION;
    }
    *out_proto = alloc_handle(ctx, proto ? JS::ObjectValue(*proto) : JS::NullValue());
    return GJS_OK;
}

GjsStatus sm_value_make_function(GjsEngineContext* c, const char* name,
                                 GjsNativeCallback cb, void* userdata,
                                 GjsFinalizerCallback userdata_finalizer,
                                 GjsValueHandle* out) {
    auto* ctx = smctx(c);
    if (!ctx || !cb || !out) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedObject fn_obj(cx, make_sm_function_obj(ctx, name, cb, userdata, userdata_finalizer, true));
    if (!fn_obj) return GJS_ERR_INTERNAL;
    *out = alloc_handle(ctx, JS::ObjectValue(*fn_obj));
    return GJS_OK;
}

GjsStatus sm_value_call(GjsEngineContext* c, GjsValueHandle func_h, GjsValueHandle recv_h,
                        size_t argc, const GjsValueHandle* argv, GjsValueHandle* out_result) {
    auto* ctx = smctx(c);
    if (!ctx) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);

    JS::RootedValue fv(cx);
    GjsStatus st = lookup_handle(ctx, func_h, &fv);
    if (st != GJS_OK) return st;
    if (!fv.isObject() || !JS_ObjectIsFunction(&fv.toObject())) return GJS_ERR_TYPE;

    JS::RootedValue rv(cx, JS::UndefinedValue());
    if (recv_h != GJS_VALUE_HANDLE_INVALID) {
        st = lookup_handle(ctx, recv_h, &rv);
        if (st != GJS_OK) return st;
    }

    JS::RootedValueVector args(cx);
    if (!args.reserve(argc)) return GJS_ERR_INTERNAL;
    for (size_t i = 0; i < argc; ++i) {
        JS::RootedValue av(cx);
        st = lookup_handle(ctx, argv[i], &av);
        if (st != GJS_OK) return st;
        if (!args.append(av)) return GJS_ERR_INTERNAL;
    }

    if (ctx->rt->profiling_active) {
        std::string fn_name = "<anonymous>";
        JS::RootedObject fobj(cx, &fv.toObject());
        JS::RootedFunction jfn(cx, JS_GetObjectFunction(fobj));
        if (jfn) {
            JS::RootedString id(cx);
            if (JS_GetFunctionDisplayId(cx, jfn, &id) && id) {
                std::string s = js_str_to_utf8(cx, id);
                if (!s.empty()) fn_name = std::move(s);
            } else if (JS_IsExceptionPending(cx)) {
                JS_ClearPendingException(cx);
            }
        }
        sm_record_profile_sample(ctx->rt, fn_name, "<call>", 0);
    }

    JS::RootedValue rval(cx);
    {
        DepthGuard jg(ctx->js_call_depth);
        if (!JS::Call(cx, rv, fv, args, &rval)) {
            capture_pending_exception(ctx);
            return GJS_ERR_EXCEPTION;
        }
    }
    if (out_result) {
        *out_result = alloc_handle(ctx, rval);
    }
    return GJS_OK;
}

GjsStatus sm_value_construct(GjsEngineContext* c, GjsValueHandle ctor_h,
                             size_t argc, const GjsValueHandle* argv,
                             GjsValueHandle* out_result) {
    auto* ctx = smctx(c);
    if (!ctx || !out_result) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);

    JS::RootedValue fv(cx);
    GjsStatus st = lookup_handle(ctx, ctor_h, &fv);
    if (st != GJS_OK) return st;

    JS::RootedValueVector args(cx);
    if (!args.reserve(argc)) return GJS_ERR_INTERNAL;
    for (size_t i = 0; i < argc; ++i) {
        JS::RootedValue av(cx);
        st = lookup_handle(ctx, argv[i], &av);
        if (st != GJS_OK) return st;
        if (!args.append(av)) return GJS_ERR_INTERNAL;
    }

    JS::RootedObject obj(cx);
    {
        DepthGuard jg(ctx->js_call_depth);
        if (!JS::Construct(cx, fv, args, &obj)) {
            capture_pending_exception(ctx);
            return GJS_ERR_EXCEPTION;
        }
    }
    *out_result = alloc_handle(ctx, JS::ObjectValue(*obj));
    return GJS_OK;
}

GjsStatus sm_eval_script(GjsEngineContext* c, const char* source, size_t len,
                         const char* filename, GjsValueHandle* out_result) {
    auto* ctx = smctx(c);
    if (!ctx || !source) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);

    const char* fname = filename ? filename : "<eval>";
    sm_record_profile_sample(ctx->rt, "(script)", fname, 1);

    JS::CompileOptions opts(cx);
    opts.setFileAndLine(fname, 1);
    JS::SourceText<mozilla::Utf8Unit> src_buf;
    if (!src_buf.init(cx, source, len, JS::SourceOwnership::Borrowed)) {
        capture_pending_exception(ctx);
        return GJS_ERR_EXCEPTION;
    }

    JS::RootedValue rval(cx);
    {
        DepthGuard jg(ctx->js_call_depth);
        if (!JS::Evaluate(cx, opts, src_buf, &rval)) {
            capture_pending_exception(ctx);
            return GJS_ERR_EXCEPTION;
        }
    }
    if (ctx->js_call_depth == 0 && !ctx->draining_microtasks) {
        sm_drain_microtasks_internal(ctx, /*flush_rejections=*/true);
        if (JS_IsExceptionPending(cx)) {
            capture_pending_exception(ctx);
            return GJS_ERR_EXCEPTION;
        }
    }
    if (out_result) {
        *out_result = alloc_handle(ctx, rval);
    }
    return GJS_OK;
}

GjsStatus sm_set_module_resolver(GjsEngineContext* c, GjsModuleResolveCallback cb, void* userdata) {
    auto* ctx = smctx(c);
    if (!ctx) return GJS_ERR_INVALID_ARG;
    ctx->module_resolver = cb;
    ctx->module_resolver_userdata = userdata;
    return GJS_OK;
}

GjsStatus sm_eval_module(GjsEngineContext* c, const char* source, size_t len,
                         const char* specifier, GjsValueHandle* out_result) {
    auto* ctx = smctx(c);
    if (!ctx || !source || !specifier) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);

    sm_record_profile_sample(ctx->rt, "(module)", specifier, 1);

    JS::RootedObject mod(cx, compile_sm_module(ctx, specifier, source, len));
    if (!mod) {
        capture_pending_exception(ctx);
        return GJS_ERR_EXCEPTION;
    }
    if (!JS::ModuleLink(cx, mod)) {
        capture_pending_exception(ctx);
        return GJS_ERR_EXCEPTION;
    }
    JS::RootedValue rval(cx);
    {
        DepthGuard jg(ctx->js_call_depth);
        if (!JS::ModuleEvaluate(cx, mod, &rval)) {
            capture_pending_exception(ctx);
            return GJS_ERR_EXCEPTION;
        }
    }
    bool should_drain = (ctx->js_call_depth == 0 && !ctx->draining_microtasks);
    if (should_drain) {
        sm_drain_microtasks_internal(ctx, /*flush_rejections=*/false);
    }

    if (rval.isObject()) {
        JS::RootedObject eval_promise(cx, &rval.toObject());
        if (JS::IsPromiseObject(eval_promise)) {
            if (JS::GetPromiseState(eval_promise) == JS::PromiseState::Rejected) {
                sm_remove_pending_rejection(ctx, eval_promise.get());
                (void)JS::SetSettledPromiseIsHandled(cx, eval_promise);
                if (!JS::ThrowOnModuleEvaluationFailure(cx, eval_promise,
                                                        JS::ThrowModuleErrorsSync)) {
                    capture_pending_exception(ctx);
                    if (should_drain) {
                        sm_flush_unhandled_rejections(ctx);
                    }
                    return GJS_ERR_EXCEPTION;
                }
            }
        }
    }
    if (JS_IsExceptionPending(cx)) {
        capture_pending_exception(ctx);
        if (should_drain) {
            sm_flush_unhandled_rejections(ctx);
        }
        return GJS_ERR_EXCEPTION;
    }
    if (should_drain) {
        sm_flush_unhandled_rejections(ctx);
    }
    if (out_result) {
        *out_result = alloc_handle(ctx, rval);
    }
    return GJS_OK;
}

bool sm_has_exception(GjsEngineContext* c) {
    auto* ctx = smctx(c);
    return ctx && ctx->last_exception.present;
}

GjsStatus sm_take_exception(GjsEngineContext* c, GjsExceptionInfo* out_exc) {
    auto* ctx = smctx(c);
    if (!ctx || !out_exc || !ctx->last_exception.present) return GJS_ERR_INVALID_ARG;
    out_exc->message = make_owned_string(ctx->last_exception.message);
    out_exc->stack = make_owned_string(ctx->last_exception.stack);
    out_exc->filename = make_owned_string(ctx->last_exception.filename);
    out_exc->line = ctx->last_exception.line;
    out_exc->column = ctx->last_exception.column;
    ctx->last_exception = StoredException{};
    return GJS_OK;
}

void sm_throw_error(GjsEngineContext* c, GjsErrorKind kind, const char* message) {
    auto* ctx = smctx(c);
    if (!ctx) return;
    ctx->pending_throw.active = true;
    ctx->pending_throw.kind = kind;
    ctx->pending_throw.message = message ? message : "";
    ctx->last_exception = StoredException{};
    ctx->last_exception.present = true;
    ctx->last_exception.message = ctx->pending_throw.message;
}

struct SmPromiseHolder {
    SmContext* ctx = nullptr;
    std::unique_ptr<JS::PersistentRooted<JSObject*>> promise;
};

bool sm_promise_resolve_cb(JSContext* cx, unsigned argc, JS::Value* vp) {
    JS::CallArgs args = JS::CallArgsFromVp(argc, vp);
    JS::Value sv = js::GetFunctionNativeReserved(&args.callee(), 0);
    auto* holder = static_cast<SmPromiseHolder*>(sv.toPrivate());
    if (!holder || !holder->promise) return true;
    JS::RootedObject p(cx, holder->promise->get());
    JS::RootedValue val(cx, argc > 0 ? args[0] : JS::UndefinedValue());
    return JS::ResolvePromise(cx, p, val);
}

bool sm_promise_reject_cb(JSContext* cx, unsigned argc, JS::Value* vp) {
    JS::CallArgs args = JS::CallArgsFromVp(argc, vp);
    JS::Value sv = js::GetFunctionNativeReserved(&args.callee(), 0);
    auto* holder = static_cast<SmPromiseHolder*>(sv.toPrivate());
    if (!holder || !holder->promise) return true;
    JS::RootedObject p(cx, holder->promise->get());
    JS::RootedValue val(cx, argc > 0 ? args[0] : JS::UndefinedValue());
    return JS::RejectPromise(cx, p, val);
}

void delete_sm_promise_holder(void* ptr, void*) {
    delete static_cast<SmPromiseHolder*>(ptr);
}

GjsStatus sm_promise_new(GjsEngineContext* c, GjsValueHandle* out_promise,
                         GjsValueHandle* out_resolve, GjsValueHandle* out_reject) {
    auto* ctx = smctx(c);
    if (!ctx || !out_promise || !out_resolve || !out_reject) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);

    JS::RootedObject p(cx, JS::NewPromiseObject(cx, nullptr));
    if (!p) return GJS_ERR_INTERNAL;

    auto* holder = new SmPromiseHolder();
    holder->ctx = ctx;
    holder->promise = std::make_unique<JS::PersistentRooted<JSObject*>>(cx, p);

    auto cleanup_box = std::make_unique<CallbackBox>();
    cleanup_box->ctx = ctx;
    cleanup_box->userdata = holder;
    cleanup_box->userdata_finalizer = delete_sm_promise_holder;
    ctx->live_callbacks.push_back(std::move(cleanup_box));

    JSFunction* res_fn = js::NewFunctionWithReserved(cx, sm_promise_resolve_cb, 1, 0, "resolve");
    JSFunction* rej_fn = js::NewFunctionWithReserved(cx, sm_promise_reject_cb, 1, 0, "reject");
    if (!res_fn || !rej_fn) return GJS_ERR_INTERNAL;

    JSObject* res_obj = JS_GetFunctionObject(res_fn);
    JSObject* rej_obj = JS_GetFunctionObject(rej_fn);
    js::SetFunctionNativeReserved(res_obj, 0, JS::PrivateValue(holder));
    js::SetFunctionNativeReserved(rej_obj, 0, JS::PrivateValue(holder));

    *out_promise = alloc_handle(ctx, JS::ObjectValue(*p));
    *out_resolve = alloc_handle(ctx, JS::ObjectValue(*res_obj));
    *out_reject = alloc_handle(ctx, JS::ObjectValue(*rej_obj));
    return GJS_OK;
}

GjsStatus sm_drain_microtasks(GjsEngineContext* c) {
    auto* ctx = smctx(c);
    if (!ctx || !ctx->rt || !ctx->rt->cx) return GJS_ERR_INVALID_ARG;
    JSAutoRealm ar(ctx->rt->cx, *ctx->global);
    sm_drain_microtasks_internal(ctx, /*flush_rejections=*/true);
    return GJS_OK;
}

GjsStatus sm_context_set_unhandled_rejection_callback(
    GjsEngineContext* c,
    GjsUnhandledRejectionCallback cb,
    void* userdata) {
    auto* ctx = smctx(c);
    if (!ctx) return GJS_ERR_INVALID_ARG;
    ctx->unhandled_rejection_cb = cb;
    ctx->unhandled_rejection_userdata = userdata;
    return GJS_OK;
}

/* ---------------- ABI v2: Uint8Array, instanceof, Profiler & Debugger ---------------- */

void sm_free_bytes(GjsOwnedBytes bytes) {
    if (bytes.data) std::free(bytes.data);
}

GjsStatus sm_value_make_uint8_array(GjsEngineContext* c, const uint8_t* bytes,
                                    size_t len, GjsValueHandle* out) {
    auto* ctx = smctx(c);
    if (!ctx || !out || (len > 0 && !bytes)) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);

    JS::RootedObject u8(cx, JS_NewUint8Array(cx, len));
    if (!u8) {
        capture_pending_exception(ctx);
        return GJS_ERR_INTERNAL;
    }
    if (len > 0 && bytes) {
        JS::AutoCheckCannotGC nogc;
        bool is_shared = false;
        uint8_t* dst = JS_GetUint8ArrayData(u8, &is_shared, nogc);
        if (!dst) return GJS_ERR_INTERNAL;
        std::memcpy(dst, bytes, len);
    }
    *out = alloc_handle(ctx, JS::ObjectValue(*u8));
    return *out != GJS_VALUE_HANDLE_INVALID ? GJS_OK : GJS_ERR_INTERNAL;
}

GjsStatus sm_value_get_uint8_array(GjsEngineContext* c, GjsValueHandle h,
                                   GjsOwnedBytes* out_buf) {
    auto* ctx = smctx(c);
    if (!ctx || !out_buf) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedValue v(cx);
    GjsStatus st = lookup_handle(ctx, h, &v);
    if (st != GJS_OK) return st;
    if (!v.isObject()) return GJS_ERR_TYPE;

    JS::RootedObject obj(cx, &v.toObject());
    size_t len = 0;
    bool is_shared = false;
    uint8_t* src = nullptr;
    {
        JS::AutoCheckCannotGC nogc;
        if (!JS_GetObjectAsUint8Array(obj, &len, &is_shared, &src)) {
            return GJS_ERR_TYPE;
        }
        if (len == 0) {
            out_buf->data = nullptr;
            out_buf->len = 0;
            return GJS_OK;
        }
        auto* buf = static_cast<uint8_t*>(std::malloc(len));
        if (!buf) return GJS_ERR_INTERNAL;
        if (src) {
            std::memcpy(buf, src, len);
        } else {
            std::memset(buf, 0, len);
        }
        out_buf->data = buf;
        out_buf->len = len;
    }
    return GJS_OK;
}

GjsStatus sm_value_instanceof(GjsEngineContext* c, GjsValueHandle obj_h,
                              GjsValueHandle ctor_h, bool* out_bool) {
    auto* ctx = smctx(c);
    if (!ctx || !out_bool) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedValue ov(cx), cv(cx);
    GjsStatus st = lookup_handle(ctx, obj_h, &ov);
    if (st != GJS_OK) return st;
    st = lookup_handle(ctx, ctor_h, &cv);
    if (st != GJS_OK) return st;
    if (!cv.isObject()) return GJS_ERR_TYPE;
    JS::RootedObject ctor_obj(cx, &cv.toObject());
    bool res = false;
    if (!JS_HasInstance(cx, ctor_obj, ov, &res)) {
        capture_pending_exception(ctx);
        return GJS_ERR_EXCEPTION;
    }
    *out_bool = res;
    return GJS_OK;
}

GjsStatus sm_profiler_start(GjsEngineRuntime* r, const char* title) {
    auto* rt = smrt(r);
    if (!rt || !rt->cx) return GJS_ERR_INVALID_ARG;
    if (rt->profiling_active) return GJS_ERR_INVALID_ARG;
    rt->profiling_active = true;
    rt->active_profile_title = (title && title[0] != '\0')
        ? std::string(title) : std::string("gjs-spidermonkey-profile");
    rt->profile_start_us = monotonic_micros();
    rt->profile_start_gc_count = rt->gc_count;
    rt->profile_samples.clear();
    return GJS_OK;
}

GjsStatus sm_profiler_stop(GjsEngineRuntime* r, GjsOwnedString* out_json) {
    auto* rt = smrt(r);
    if (!rt || !rt->cx || !out_json) return GJS_ERR_INVALID_ARG;
    if (!rt->profiling_active) return GJS_ERR_INVALID_ARG;

    int64_t end_us = monotonic_micros();
    rt->profiling_active = false;

    struct NodeAgg {
        uint32_t id = 0;
        std::string function_name;
        std::string url;
        int32_t line = -1;
        uint32_t hit_count = 0;
    };
    std::vector<NodeAgg> nodes;
    std::unordered_map<std::string, size_t> key_to_idx;
    std::vector<uint32_t> sample_node_ids;
    std::vector<int64_t> time_deltas;

    int64_t prev_ts = rt->profile_start_us;
    for (const auto& s : rt->profile_samples) {
        std::string key = s.function_name + "\x1f" + s.url + "\x1f" + std::to_string(s.line);
        auto it = key_to_idx.find(key);
        size_t idx = 0;
        if (it == key_to_idx.end()) {
            idx = nodes.size();
            uint32_t node_id = static_cast<uint32_t>(idx + 2);
            nodes.push_back(NodeAgg{node_id, s.function_name, s.url, s.line > 0 ? s.line - 1 : -1, 0});
            key_to_idx.emplace(std::move(key), idx);
        } else {
            idx = it->second;
        }
        nodes[idx].hit_count++;
        sample_node_ids.push_back(nodes[idx].id);
        int64_t delta = s.timestamp_us >= prev_ts ? (s.timestamp_us - prev_ts) : 0;
        time_deltas.push_back(delta);
        prev_ts = s.timestamp_us;
    }

    size_t used_heap = JS_GetGCParameter(rt->cx, JSGC_BYTES);
    size_t total_heap = JS_GetGCParameter(rt->cx, JSGC_MAX_BYTES);
    uint64_t gc_delta = rt->gc_count - rt->profile_start_gc_count;

    std::ostringstream os;
    os << "{\"title\":" << json_escape_str(rt->active_profile_title)
       << ",\"engine\":\"spidermonkey\""
       << ",\"startTime\":" << rt->profile_start_us
       << ",\"endTime\":" << end_us
       << ",\"nodes\":[{\"id\":1,\"callFrame\":{\"functionName\":\"(root)\",\"scriptId\":\"0\",\"url\":\"\",\"lineNumber\":-1,\"columnNumber\":-1},\"hitCount\":0";
    if (!nodes.empty()) {
        os << ",\"children\":[";
        for (size_t i = 0; i < nodes.size(); ++i) {
            if (i > 0) os << ',';
            os << nodes[i].id;
        }
        os << ']';
    }
    os << '}';
    for (const auto& n : nodes) {
        os << ",{\"id\":" << n.id
           << ",\"callFrame\":{\"functionName\":" << json_escape_str(n.function_name)
           << ",\"scriptId\":\"0\""
           << ",\"url\":" << json_escape_str(n.url)
           << ",\"lineNumber\":" << n.line
           << ",\"columnNumber\":-1}"
           << ",\"hitCount\":" << n.hit_count << '}';
    }
    os << "],\"samples\":[";
    for (size_t i = 0; i < sample_node_ids.size(); ++i) {
        if (i > 0) os << ',';
        os << sample_node_ids[i];
    }
    os << "],\"timeDeltas\":[";
    for (size_t i = 0; i < time_deltas.size(); ++i) {
        if (i > 0) os << ',';
        os << time_deltas[i];
    }
    os << "],\"gcStats\":{\"gcCount\":" << gc_delta
       << ",\"totalGcCount\":" << rt->gc_count
       << ",\"usedHeapBytes\":" << used_heap
       << ",\"totalHeapBytes\":" << total_heap << "}}";

    rt->profile_samples.clear();
    *out_json = make_owned_string(os.str());
    return GJS_OK;
}

bool sm_json_write_cb(const char16_t* buf, uint32_t len, void* data) {
    auto* out = static_cast<std::string*>(data);
    for (uint32_t i = 0; i < len; ++i) {
        uint32_t cp = buf[i];
        if (cp >= 0xD800 && cp <= 0xDBFF && (i + 1) < len) {
            uint32_t lo = buf[i + 1];
            if (lo >= 0xDC00 && lo <= 0xDFFF) {
                cp = 0x10000 + (((cp - 0xD800) << 10) | (lo - 0xDC00));
                ++i;
            }
        }
        if (cp < 0x80) {
            out->push_back(static_cast<char>(cp));
        } else if (cp < 0x800) {
            out->push_back(static_cast<char>(0xC0 | (cp >> 6)));
            out->push_back(static_cast<char>(0x80 | (cp & 0x3F)));
        } else if (cp < 0x10000) {
            out->push_back(static_cast<char>(0xE0 | (cp >> 12)));
            out->push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
            out->push_back(static_cast<char>(0x80 | (cp & 0x3F)));
        } else {
            out->push_back(static_cast<char>(0xF0 | (cp >> 18)));
            out->push_back(static_cast<char>(0x80 | ((cp >> 12) & 0x3F)));
            out->push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
            out->push_back(static_cast<char>(0x80 | (cp & 0x3F)));
        }
    }
    return true;
}

std::string sm_value_type_name(JSContext* cx, JS::HandleValue v) {
    if (v.isUndefined()) return "undefined";
    if (v.isNull()) return "null";
    if (v.isBoolean()) return "boolean";
    if (v.isNumber()) return "number";
    if (v.isString()) return "string";
    if (v.isObject()) {
        JS::RootedObject obj(cx, &v.toObject());
        if (JS_IsUint8Array(obj)) return "uint8array";
        if (JS::IsPromiseObject(obj)) return "promise";
        if (JS_ObjectIsFunction(obj)) return "function";
        bool is_arr = false;
        if (JS::IsArrayObject(cx, obj, &is_arr) && is_arr) return "array";
        if (JS_ErrorFromException(cx, obj)) return "error";
        return "object";
    }
    return "unknown";
}

GjsStatus sm_debugger_eval_inspect(GjsEngineContext* c, const char* expr, size_t len,
                                   GjsOwnedString* out_json) {
    auto* ctx = smctx(c);
    if (!ctx || !expr || !out_json) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);

    JS::CompileOptions opts(cx);
    opts.setFileAndLine("<debugger-inspect>", 1);
    JS::SourceText<mozilla::Utf8Unit> src_buf;
    if (!src_buf.init(cx, expr, len, JS::SourceOwnership::Borrowed)) {
        capture_pending_exception(ctx);
        return GJS_ERR_EXCEPTION;
    }

    JS::RootedValue val(cx);
    {
        DepthGuard jg(ctx->js_call_depth);
        if (!JS::Evaluate(cx, opts, src_buf, &val)) {
            capture_pending_exception(ctx);
            return GJS_ERR_EXCEPTION;
        }
    }
    if (ctx->js_call_depth == 0 && !ctx->draining_microtasks) {
        sm_drain_microtasks_internal(ctx, /*flush_rejections=*/true);
        if (JS_IsExceptionPending(cx)) {
            capture_pending_exception(ctx);
            return GJS_ERR_EXCEPTION;
        }
    }

    std::string type_str = sm_value_type_name(cx, val);
    std::string desc;
    if (val.isUndefined()) {
        desc = "undefined";
    } else if (val.isNull()) {
        desc = "null";
    } else {
        JS::RootedString s(cx, JS::ToString(cx, val));
        if (s) {
            desc = js_str_to_utf8(cx, s);
        } else {
            JS_ClearPendingException(cx);
        }
    }

    std::string json_val;
    bool has_json_val = false;
    if (!val.isUndefined() && !(val.isObject() && JS_ObjectIsFunction(&val.toObject()))) {
        JS::RootedValue copy_v(cx, val);
        JS::RootedObject replacer(cx, nullptr);
        JS::RootedValue space(cx, JS::UndefinedValue());
        if (JS::ToJSON(cx, copy_v, replacer, space, sm_json_write_cb, &json_val)) {
            has_json_val = !json_val.empty();
        } else {
            JS_ClearPendingException(cx);
        }
    }

    std::ostringstream os;
    os << "{\"type\":" << json_escape_str(type_str);
    if (val.isObject()) {
        JS::RootedObject obj(cx, &val.toObject());
        const JSClass* clasp = JS::GetClass(obj);
        if (clasp && clasp->name) {
            os << ",\"className\":" << json_escape_str(clasp->name);
        }
    }
    os << ",\"description\":" << json_escape_str(desc);
    if (has_json_val) {
        os << ",\"value\":" << json_val;
    }
    if (val.isObject()) {
        JS::RootedObject obj(cx, &val.toObject());
        JS::Rooted<JS::IdVector> ids(cx, JS::IdVector(cx));
        os << ",\"preview\":{\"properties\":[";
        if (JS_Enumerate(cx, obj, &ids)) {
            size_t limit = ids.get().length() < 32u ? ids.get().length() : 32u;
            bool first = true;
            for (size_t i = 0; i < limit; ++i) {
                JS::RootedId id(cx, ids.get()[i]);
                JS::RootedValue kv(cx), pv(cx);
                if (!JS_IdToValue(cx, id, &kv)) {
                    JS_ClearPendingException(cx);
                    continue;
                }
                JS::RootedString ks(cx, JS::ToString(cx, kv));
                if (!ks) {
                    JS_ClearPendingException(cx);
                    continue;
                }
                if (!JS_GetPropertyById(cx, obj, id, &pv)) {
                    JS_ClearPendingException(cx);
                    continue;
                }
                if (!first) os << ',';
                first = false;
                std::string kstr = js_str_to_utf8(cx, ks);
                std::string ptype = sm_value_type_name(cx, pv);
                std::string pdesc;
                if (pv.isUndefined()) {
                    pdesc = "undefined";
                } else if (pv.isNull()) {
                    pdesc = "null";
                } else {
                    JS::RootedString ps(cx, JS::ToString(cx, pv));
                    if (ps) {
                        pdesc = js_str_to_utf8(cx, ps);
                    } else {
                        JS_ClearPendingException(cx);
                    }
                }
                os << "{\"name\":" << json_escape_str(kstr)
                   << ",\"type\":" << json_escape_str(ptype)
                   << ",\"value\":" << json_escape_str(pdesc) << '}';
            }
        } else {
            JS_ClearPendingException(cx);
        }
        os << "]}";
    }
    os << '}';
    *out_json = make_owned_string(os.str());
    return GJS_OK;
}

GjsStatus sm_debugger_get_stack(GjsEngineContext* c, GjsOwnedString* out_json) {
    auto* ctx = smctx(c);
    if (!ctx || !out_json) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);

    JS::RootedObject saved_frame(cx);
    if (!JS::CaptureCurrentStack(cx, &saved_frame, JS::StackCapture(JS::MaxFrames(64)))) {
        capture_pending_exception(ctx);
        return GJS_ERR_EXCEPTION;
    }

    std::ostringstream os;
    os << "{\"engine\":\"spidermonkey\",\"frames\":[";
    bool first = true;
    JS::RootedObject cur(cx, saved_frame);
    while (cur) {
        JS::RootedString fn_str(cx);
        JS::RootedString src_str(cx);
        uint32_t src_id = 0;
        uint32_t line = 0;
        JS::TaggedColumnNumberOneOrigin col;
        JS::GetSavedFrameFunctionDisplayName(cx, nullptr, cur, &fn_str, JS::SavedFrameSelfHosted::Exclude);
        JS::GetSavedFrameSource(cx, nullptr, cur, &src_str, JS::SavedFrameSelfHosted::Exclude);
        JS::GetSavedFrameSourceId(cx, nullptr, cur, &src_id, JS::SavedFrameSelfHosted::Exclude);
        JS::GetSavedFrameLine(cx, nullptr, cur, &line, JS::SavedFrameSelfHosted::Exclude);
        JS::GetSavedFrameColumn(cx, nullptr, cur, &col, JS::SavedFrameSelfHosted::Exclude);

        std::string fn = fn_str ? js_str_to_utf8(cx, fn_str) : "";
        std::string url = src_str ? js_str_to_utf8(cx, src_str) : "";

        if (!first) os << ',';
        first = false;
        os << "{\"functionName\":" << json_escape_str(fn)
           << ",\"url\":" << json_escape_str(url)
           << ",\"lineNumber\":" << line
           << ",\"columnNumber\":" << col.oneOriginValue()
           << ",\"scriptId\":" << src_id
           << ",\"isEval\":false"
           << ",\"isConstructor\":false}";

        JS::RootedObject parent(cx);
        if (JS::GetSavedFrameParent(cx, nullptr, cur, &parent, JS::SavedFrameSelfHosted::Exclude) !=
            JS::SavedFrameResult::Ok) {
            break;
        }
        cur = parent;
    }
    os << "]}";
    *out_json = make_owned_string(os.str());
    return GJS_OK;
}

/* ---------------- ABI v3: Zero-Handle Fast Paths & CDP Inspector ---------------- */

bool sm_fast_i64_0_trampoline(JSContext* /*cx*/, unsigned argc, JS::Value* vp) {
    JS::CallArgs args = JS::CallArgsFromVp(argc, vp);
    JS::Value slot = js::GetFunctionNativeReserved(&args.callee(), 0);
    if (slot.isUndefined()) {
        args.rval().setUndefined();
        return true;
    }
    auto* box = static_cast<FastI64Box*>(slot.toPrivate());
    if (!box || !box->fn) {
        args.rval().setUndefined();
        return true;
    }
    args.rval().setNumber(static_cast<double>(box->fn()));
    return true;
}

GjsStatus sm_value_make_fast_i64_0(GjsEngineContext* c, const char* name,
                                   GjsFastI64Fn0 fn, GjsValueHandle* out) {
    auto* ctx = smctx(c);
    if (!ctx || !fn || !out) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);

    auto box = std::make_unique<FastI64Box>();
    box->fn = fn;
    FastI64Box* raw = box.get();
    ctx->live_fast_i64.push_back(std::move(box));

    JSFunction* jfn = js::NewFunctionWithReserved(cx, sm_fast_i64_0_trampoline, 0, 0,
                                                  name ? name : "");
    if (!jfn) return GJS_ERR_INTERNAL;
    JSObject* fn_obj = JS_GetFunctionObject(jfn);
    js::SetFunctionNativeReserved(fn_obj, 0, JS::PrivateValue(raw));
    *out = alloc_handle(ctx, JS::ObjectValue(*fn_obj));
    return *out != GJS_VALUE_HANDLE_INVALID ? GJS_OK : GJS_ERR_INTERNAL;
}

inline bool extract_sm_native_ptr_fast(SmContext* ctx, JSContext* cx,
                                       JS::HandleValue recv,
                                       uint64_t expected_class_tag,
                                       void** out_ptr) {
    if (!recv.isObject()) return false;
    JS::RootedObject obj(cx, &recv.toObject());
    JSObject* holder = nullptr;
    if (JS::GetClass(obj) == &kNativeObjClass) {
        holder = obj;
    } else {
        JS::RootedId id(cx, JS::PropertyKey::Symbol(*ctx->native_sym));
        JS::RootedValue hv(cx);
        if (JS_GetPropertyById(cx, obj, id, &hv) && hv.isObject() &&
            JS::GetClass(&hv.toObject()) == &kNativeObjClass) {
            holder = &hv.toObject();
        }
    }
    if (!holder) return false;
    JS::Value slot = JS::GetReservedSlot(holder, kNativeSlotBox);
    if (slot.isUndefined()) return false;
    auto* box = static_cast<NativeBox*>(slot.toPrivate());
    if (!box || box->finalized || box->class_tag != expected_class_tag) {
        return false;
    }
    *out_ptr = box->native_ptr;
    return true;
}

bool sm_fast_bool_get_trampoline(JSContext* cx, unsigned argc, JS::Value* vp) {
    JS::CallArgs args = JS::CallArgsFromVp(argc, vp);
    auto* box = static_cast<FastAccessorBox*>(
        js::GetFunctionNativeReserved(&args.callee(), 0).toPrivate());
    if (!box || !box->ctx || !box->bool_getter) return true;
    void* native_ptr = nullptr;
    if (!extract_sm_native_ptr_fast(box->ctx, cx, args.thisv(), box->class_tag, &native_ptr)) {
        throw_sm_error(cx, GJS_ERROR_TYPE, "Incompatible receiver for fast bool getter");
        return false;
    }
    args.rval().setBoolean(box->bool_getter(native_ptr, box->userdata));
    return true;
}

bool sm_fast_bool_set_trampoline(JSContext* cx, unsigned argc, JS::Value* vp) {
    JS::CallArgs args = JS::CallArgsFromVp(argc, vp);
    auto* box = static_cast<FastAccessorBox*>(
        js::GetFunctionNativeReserved(&args.callee(), 0).toPrivate());
    if (!box || !box->ctx || !box->bool_setter) return true;
    void* native_ptr = nullptr;
    if (!extract_sm_native_ptr_fast(box->ctx, cx, args.thisv(), box->class_tag, &native_ptr)) {
        throw_sm_error(cx, GJS_ERROR_TYPE, "Incompatible receiver for fast bool setter");
        return false;
    }
    bool v = argc > 0 ? JS::ToBoolean(args[0]) : false;
    box->bool_setter(native_ptr, v, box->userdata);
    args.rval().setUndefined();
    return true;
}

bool sm_fast_i32_get_trampoline(JSContext* cx, unsigned argc, JS::Value* vp) {
    JS::CallArgs args = JS::CallArgsFromVp(argc, vp);
    auto* box = static_cast<FastAccessorBox*>(
        js::GetFunctionNativeReserved(&args.callee(), 0).toPrivate());
    if (!box || !box->ctx || !box->i32_getter) return true;
    void* native_ptr = nullptr;
    if (!extract_sm_native_ptr_fast(box->ctx, cx, args.thisv(), box->class_tag, &native_ptr)) {
        throw_sm_error(cx, GJS_ERROR_TYPE, "Incompatible receiver for fast i32 getter");
        return false;
    }
    args.rval().setInt32(box->i32_getter(native_ptr, box->userdata));
    return true;
}

bool sm_fast_i32_set_trampoline(JSContext* cx, unsigned argc, JS::Value* vp) {
    JS::CallArgs args = JS::CallArgsFromVp(argc, vp);
    auto* box = static_cast<FastAccessorBox*>(
        js::GetFunctionNativeReserved(&args.callee(), 0).toPrivate());
    if (!box || !box->ctx || !box->i32_setter) return true;
    void* native_ptr = nullptr;
    if (!extract_sm_native_ptr_fast(box->ctx, cx, args.thisv(), box->class_tag, &native_ptr)) {
        throw_sm_error(cx, GJS_ERROR_TYPE, "Incompatible receiver for fast i32 setter");
        return false;
    }
    int32_t v = 0;
    if (argc > 0 && !JS::ToInt32(cx, args[0], &v)) {
        return false;
    }
    box->i32_setter(native_ptr, v, box->userdata);
    args.rval().setUndefined();
    return true;
}

bool sm_fast_f64_get_trampoline(JSContext* cx, unsigned argc, JS::Value* vp) {
    JS::CallArgs args = JS::CallArgsFromVp(argc, vp);
    auto* box = static_cast<FastAccessorBox*>(
        js::GetFunctionNativeReserved(&args.callee(), 0).toPrivate());
    if (!box || !box->ctx || !box->f64_getter) return true;
    void* native_ptr = nullptr;
    if (!extract_sm_native_ptr_fast(box->ctx, cx, args.thisv(), box->class_tag, &native_ptr)) {
        throw_sm_error(cx, GJS_ERROR_TYPE, "Incompatible receiver for fast f64 getter");
        return false;
    }
    args.rval().setNumber(box->f64_getter(native_ptr, box->userdata));
    return true;
}

bool sm_fast_f64_set_trampoline(JSContext* cx, unsigned argc, JS::Value* vp) {
    JS::CallArgs args = JS::CallArgsFromVp(argc, vp);
    auto* box = static_cast<FastAccessorBox*>(
        js::GetFunctionNativeReserved(&args.callee(), 0).toPrivate());
    if (!box || !box->ctx || !box->f64_setter) return true;
    void* native_ptr = nullptr;
    if (!extract_sm_native_ptr_fast(box->ctx, cx, args.thisv(), box->class_tag, &native_ptr)) {
        throw_sm_error(cx, GJS_ERROR_TYPE, "Incompatible receiver for fast f64 setter");
        return false;
    }
    double v = 0.0;
    if (argc > 0 && !JS::ToNumber(cx, args[0], &v)) {
        return false;
    }
    box->f64_setter(native_ptr, v, box->userdata);
    args.rval().setUndefined();
    return true;
}

GjsStatus define_sm_fast_accessor_common(SmContext* ctx, GjsValueHandle obj_h,
                                         const char* key,
                                         std::unique_ptr<FastAccessorBox> box,
                                         JSNative get_cb, JSNative set_cb) {
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);
    JS::RootedValue ov(cx);
    GjsStatus st = lookup_handle(ctx, obj_h, &ov);
    if (st != GJS_OK) return st;
    if (!ov.isObject()) return GJS_ERR_TYPE;
    JS::RootedObject obj(cx, &ov.toObject());

    FastAccessorBox* raw = box.get();

    JS::RootedObject getter_obj(cx);
    JS::RootedObject setter_obj(cx);
    if (get_cb) {
        JSFunction* gfn = js::NewFunctionWithReserved(cx, get_cb, 0, 0, key);
        if (!gfn) return GJS_ERR_INTERNAL;
        getter_obj = JS_GetFunctionObject(gfn);
        js::SetFunctionNativeReserved(getter_obj, 0, JS::PrivateValue(raw));
    }
    if (set_cb) {
        JSFunction* sfn = js::NewFunctionWithReserved(cx, set_cb, 1, 0, key);
        if (!sfn) return GJS_ERR_INTERNAL;
        setter_obj = JS_GetFunctionObject(sfn);
        js::SetFunctionNativeReserved(setter_obj, 0, JS::PrivateValue(raw));
    }

    if (!JS_DefineProperty(cx, obj, key, getter_obj, setter_obj, JSPROP_ENUMERATE)) {
        capture_pending_exception(ctx);
        return GJS_ERR_EXCEPTION;
    }
    ctx->live_fast_accessors.push_back(std::move(box));
    return GJS_OK;
}

GjsStatus sm_object_define_fast_bool_accessor(GjsEngineContext* c, GjsValueHandle obj_h,
                                              const char* key, uint64_t class_tag,
                                              GjsFastBoolGetter getter,
                                              GjsFastBoolSetter setter,
                                              void* userdata,
                                              GjsFinalizerCallback userdata_finalizer) {
    auto* ctx = smctx(c);
    if (!ctx || !key || (!getter && !setter)) return GJS_ERR_INVALID_ARG;
    auto box = std::make_unique<FastAccessorBox>();
    box->ctx = ctx;
    box->class_tag = class_tag;
    box->bool_getter = getter;
    box->bool_setter = setter;
    box->userdata = userdata;
    box->userdata_finalizer = userdata_finalizer;
    return define_sm_fast_accessor_common(
        ctx, obj_h, key, std::move(box),
        getter ? sm_fast_bool_get_trampoline : nullptr,
        setter ? sm_fast_bool_set_trampoline : nullptr);
}

GjsStatus sm_object_define_fast_i32_accessor(GjsEngineContext* c, GjsValueHandle obj_h,
                                             const char* key, uint64_t class_tag,
                                             GjsFastI32Getter getter,
                                             GjsFastI32Setter setter,
                                             void* userdata,
                                             GjsFinalizerCallback userdata_finalizer) {
    auto* ctx = smctx(c);
    if (!ctx || !key || (!getter && !setter)) return GJS_ERR_INVALID_ARG;
    auto box = std::make_unique<FastAccessorBox>();
    box->ctx = ctx;
    box->class_tag = class_tag;
    box->i32_getter = getter;
    box->i32_setter = setter;
    box->userdata = userdata;
    box->userdata_finalizer = userdata_finalizer;
    return define_sm_fast_accessor_common(
        ctx, obj_h, key, std::move(box),
        getter ? sm_fast_i32_get_trampoline : nullptr,
        setter ? sm_fast_i32_set_trampoline : nullptr);
}

GjsStatus sm_object_define_fast_f64_accessor(GjsEngineContext* c, GjsValueHandle obj_h,
                                             const char* key, uint64_t class_tag,
                                             GjsFastF64Getter getter,
                                             GjsFastF64Setter setter,
                                             void* userdata,
                                             GjsFinalizerCallback userdata_finalizer) {
    auto* ctx = smctx(c);
    if (!ctx || !key || (!getter && !setter)) return GJS_ERR_INVALID_ARG;
    auto box = std::make_unique<FastAccessorBox>();
    box->ctx = ctx;
    box->class_tag = class_tag;
    box->f64_getter = getter;
    box->f64_setter = setter;
    box->userdata = userdata;
    box->userdata_finalizer = userdata_finalizer;
    return define_sm_fast_accessor_common(
        ctx, obj_h, key, std::move(box),
        getter ? sm_fast_f64_get_trampoline : nullptr,
        setter ? sm_fast_f64_set_trampoline : nullptr);
}

bool sm_fast_void_method_trampoline(JSContext* cx, unsigned argc, JS::Value* vp) {
    JS::CallArgs args = JS::CallArgsFromVp(argc, vp);
    auto* box = static_cast<FastVoidMethodBox*>(
        js::GetFunctionNativeReserved(&args.callee(), 0).toPrivate());
    if (!box || !box->ctx || !box->fn) return true;
    void* native_ptr = nullptr;
    if (!extract_sm_native_ptr_fast(box->ctx, cx, args.thisv(), box->class_tag, &native_ptr)) {
        throw_sm_error(cx, GJS_ERROR_TYPE, "Incompatible receiver for fast native method");
        return false;
    }
    box->fn(native_ptr, box->userdata);
    args.rval().setUndefined();
    return true;
}

GjsStatus sm_value_make_fast_void_method(GjsEngineContext* c, const char* name,
                                         uint64_t class_tag, GjsFastVoidMethod fn,
                                         void* userdata,
                                         GjsFinalizerCallback userdata_finalizer,
                                         GjsValueHandle* out) {
    auto* ctx = smctx(c);
    if (!ctx || !fn || !out) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);

    auto box = std::make_unique<FastVoidMethodBox>();
    box->ctx = ctx;
    box->class_tag = class_tag;
    box->fn = fn;
    box->userdata = userdata;
    box->userdata_finalizer = userdata_finalizer;
    FastVoidMethodBox* raw = box.get();

    JSFunction* jfn = js::NewFunctionWithReserved(cx, sm_fast_void_method_trampoline, 0, 0,
                                                  name ? name : "");
    if (!jfn) return GJS_ERR_INTERNAL;
    JSObject* fn_obj = JS_GetFunctionObject(jfn);
    js::SetFunctionNativeReserved(fn_obj, 0, JS::PrivateValue(raw));
    GjsValueHandle h = alloc_handle(ctx, JS::ObjectValue(*fn_obj));
    if (h == GJS_VALUE_HANDLE_INVALID) {
        return GJS_ERR_INTERNAL;
    }
    ctx->live_fast_void_methods.push_back(std::move(box));
    *out = h;
    return GJS_OK;
}

/* SpiderMonkey Chrome DevTools Protocol (CDP) JSON-RPC Dispatcher */

std::vector<char16_t> sm_utf8_to_utf16(const char* src, size_t len) {
    std::vector<char16_t> out;
    out.reserve(len);
    size_t i = 0;
    while (i < len) {
        unsigned char c = static_cast<unsigned char>(src[i]);
        uint32_t cp = 0;
        if (c < 0x80) {
            cp = c;
            i += 1;
        } else if ((c & 0xE0) == 0xC0 && i + 1 < len) {
            cp = ((c & 0x1Fu) << 6) | (static_cast<unsigned char>(src[i + 1]) & 0x3Fu);
            i += 2;
        } else if ((c & 0xF0) == 0xE0 && i + 2 < len) {
            cp = ((c & 0x0Fu) << 12) |
                 ((static_cast<unsigned char>(src[i + 1]) & 0x3Fu) << 6) |
                 (static_cast<unsigned char>(src[i + 2]) & 0x3Fu);
            i += 3;
        } else if ((c & 0xF8) == 0xF0 && i + 3 < len) {
            cp = ((c & 0x07u) << 18) |
                 ((static_cast<unsigned char>(src[i + 1]) & 0x3Fu) << 12) |
                 ((static_cast<unsigned char>(src[i + 2]) & 0x3Fu) << 6) |
                 (static_cast<unsigned char>(src[i + 3]) & 0x3Fu);
            i += 4;
        } else {
            cp = 0xFFFD;
            i += 1;
        }
        if (cp <= 0xFFFF) {
            out.push_back(static_cast<char16_t>(cp));
        } else {
            cp -= 0x10000;
            out.push_back(static_cast<char16_t>(0xD800 + (cp >> 10)));
            out.push_back(static_cast<char16_t>(0xDC00 + (cp & 0x3FF)));
        }
    }
    return out;
}

std::string sm_format_cdp_remote_object(JSContext* cx, JS::HandleValue val, bool return_by_value) {
    std::ostringstream os;
    if (val.isUndefined()) {
        os << "{\"type\":\"undefined\"}";
        return os.str();
    }
    if (val.isNull()) {
        os << "{\"type\":\"object\",\"subtype\":\"null\",\"value\":null}";
        return os.str();
    }
    if (val.isBoolean()) {
        os << "{\"type\":\"boolean\",\"value\":" << (val.toBoolean() ? "true" : "false") << '}';
        return os.str();
    }
    if (val.isNumber()) {
        double d = val.toNumber();
        os << "{\"type\":\"number\"";
        if (std::isnan(d)) {
            os << ",\"unserializableValue\":\"NaN\",\"description\":\"NaN\"";
        } else if (std::isinf(d)) {
            const char* s = d < 0 ? "-Infinity" : "Infinity";
            os << ",\"unserializableValue\":" << json_escape_str(s)
               << ",\"description\":" << json_escape_str(s);
        } else if (val.isInt32()) {
            int32_t iv = val.toInt32();
            os << ",\"value\":" << iv << ",\"description\":\"" << iv << "\"";
        } else {
            char buf[64];
            std::snprintf(buf, sizeof(buf), "%.17g", d);
            os << ",\"value\":" << buf << ",\"description\":" << json_escape_str(buf);
        }
        os << '}';
        return os.str();
    }
    if (val.isString()) {
        std::string s = js_str_to_utf8(cx, val.toString());
        os << "{\"type\":\"string\",\"value\":" << json_escape_str(s) << '}';
        return os.str();
    }
    if (val.isObject()) {
        JS::RootedObject obj(cx, &val.toObject());
        if (JS_ObjectIsFunction(obj)) {
            std::string desc = "function () { [native code] }";
            JS::RootedString ds(cx, JS::ToString(cx, val));
            if (ds) desc = js_str_to_utf8(cx, ds);
            else JS_ClearPendingException(cx);
            os << "{\"type\":\"function\",\"className\":\"Function\",\"description\":"
               << json_escape_str(desc) << '}';
            return os.str();
        }
        const JSClass* clasp = JS::GetClass(obj);
        std::string class_name = (clasp && clasp->name) ? clasp->name : "Object";
        bool is_arr = false;
        (void)JS::IsArrayObject(cx, obj, &is_arr);
        os << "{\"type\":\"object\"";
        if (is_arr) {
            os << ",\"subtype\":\"array\"";
        } else if (JS_ErrorFromException(cx, obj)) {
            os << ",\"subtype\":\"error\"";
        }
        os << ",\"className\":" << json_escape_str(class_name);
        std::string desc = class_name;
        JS::RootedString ds(cx, JS::ToString(cx, val));
        if (ds) desc = js_str_to_utf8(cx, ds);
        else JS_ClearPendingException(cx);
        os << ",\"description\":" << json_escape_str(desc);
        if (return_by_value) {
            std::string jval;
            JS::RootedValue copy_v(cx, val);
            JS::RootedObject replacer(cx, nullptr);
            JS::RootedValue space(cx, JS::UndefinedValue());
            if (JS::ToJSON(cx, copy_v, replacer, space, sm_json_write_cb, &jval) && !jval.empty()) {
                os << ",\"value\":" << jval;
            } else {
                JS_ClearPendingException(cx);
            }
        }
        os << '}';
        return os.str();
    }
    os << "{\"type\":\"undefined\"}";
    return os.str();
}

GjsStatus sm_inspector_cdp_dispatch(GjsEngineContext* c, const char* request_json,
                                    size_t len, GjsOwnedString* out_response_json) {
    auto* ctx = smctx(c);
    if (!ctx || !request_json || !out_response_json) return GJS_ERR_INVALID_ARG;
    JSContext* cx = ctx->rt->cx;
    JSAutoRealm ar(cx, *ctx->global);

    std::vector<char16_t> u16 = sm_utf8_to_utf16(request_json, len);
    JS::RootedValue req_val(cx);
    if (!JS_ParseJSON(cx, u16.data(), static_cast<uint32_t>(u16.size()), &req_val) ||
        !req_val.isObject()) {
        JS_ClearPendingException(cx);
        *out_response_json = make_owned_string(
            "{\"error\":{\"code\":-32700,\"message\":\"Message must be a valid JSON object\"}}");
        return GJS_OK;
    }

    JS::RootedObject req_obj(cx, &req_val.toObject());
    int64_t call_id = 0;
    bool has_id = false;
    JS::RootedValue id_v(cx);
    if (JS_GetProperty(cx, req_obj, "id", &id_v) && id_v.isNumber()) {
        call_id = static_cast<int64_t>(id_v.toNumber());
        has_id = true;
    } else if (JS_IsExceptionPending(cx)) {
        JS_ClearPendingException(cx);
    }

    std::string method;
    JS::RootedValue method_v(cx);
    if (JS_GetProperty(cx, req_obj, "method", &method_v) && method_v.isString()) {
        method = js_str_to_utf8(cx, method_v.toString());
    } else if (JS_IsExceptionPending(cx)) {
        JS_ClearPendingException(cx);
    }

    JS::RootedObject params_obj(cx);
    JS::RootedValue params_v(cx);
    if (JS_GetProperty(cx, req_obj, "params", &params_v) && params_v.isObject()) {
        params_obj = &params_v.toObject();
    } else if (JS_IsExceptionPending(cx)) {
        JS_ClearPendingException(cx);
    }

    std::ostringstream os;
    if (method == "Runtime.enable" || method == "Runtime.disable" ||
        method == "Debugger.disable" || method == "HeapProfiler.enable" ||
        method == "HeapProfiler.disable" || method == "Profiler.enable" ||
        method == "Profiler.disable") {
        os << "{\"id\":" << (has_id ? call_id : 0) << ",\"result\":{}}";
    } else if (method == "Debugger.enable") {
        os << "{\"id\":" << (has_id ? call_id : 0)
           << ",\"result\":{\"debuggerId\":\"sm-debugger-1\"}}";
    } else if (method == "HeapProfiler.collectGarbage") {
        JS_GC(cx);
        ctx->rt->gc_count++;
        os << "{\"id\":" << (has_id ? call_id : 0) << ",\"result\":{}}";
    } else if (method == "Runtime.evaluate") {
        std::string expr;
        bool return_by_value = false;
        if (params_obj) {
            JS::RootedValue ev(cx);
            if (JS_GetProperty(cx, params_obj, "expression", &ev) && ev.isString()) {
                expr = js_str_to_utf8(cx, ev.toString());
            } else if (JS_IsExceptionPending(cx)) {
                JS_ClearPendingException(cx);
            }
            JS::RootedValue rbv(cx);
            if (JS_GetProperty(cx, params_obj, "returnByValue", &rbv) && rbv.isBoolean()) {
                return_by_value = rbv.toBoolean();
            } else if (JS_IsExceptionPending(cx)) {
                JS_ClearPendingException(cx);
            }
        }

        JS::CompileOptions opts(cx);
        opts.setFileAndLine("<cdp-evaluate>", 1);
        JS::SourceText<mozilla::Utf8Unit> src_buf;
        JS::RootedValue rval(cx);
        bool ok = false;
        {
            DepthGuard jg(ctx->js_call_depth);
            ok = src_buf.init(cx, expr.data(), expr.size(), JS::SourceOwnership::Borrowed) &&
                 JS::Evaluate(cx, opts, src_buf, &rval);
        }
        if (ok && ctx->js_call_depth == 0 && !ctx->draining_microtasks) {
            sm_drain_microtasks_internal(ctx, /*flush_rejections=*/true);
            if (JS_IsExceptionPending(cx)) {
                ok = false;
            }
        }

        if (!ok) {
            StoredException saved = ctx->last_exception;
            capture_pending_exception(ctx);
            StoredException err = ctx->last_exception;
            ctx->last_exception = std::move(saved);
            os << "{\"id\":" << (has_id ? call_id : 0)
               << ",\"result\":{\"result\":{\"type\":\"object\",\"subtype\":\"error\",\"description\":"
               << json_escape_str(err.message)
               << "},\"exceptionDetails\":{\"exceptionId\":1,\"text\":\"Uncaught\""
               << ",\"lineNumber\":" << (err.line > 0 ? err.line - 1 : 0)
               << ",\"columnNumber\":" << (err.column > 0 ? err.column - 1 : 0)
               << ",\"exception\":{\"type\":\"object\",\"subtype\":\"error\",\"description\":"
               << json_escape_str(err.message) << "}}}}";
        } else {
            os << "{\"id\":" << (has_id ? call_id : 0)
               << ",\"result\":{\"result\":"
               << sm_format_cdp_remote_object(cx, rval, return_by_value) << "}}";
        }
    } else {
        os << "{\"id\":" << (has_id ? call_id : 0)
           << ",\"error\":{\"code\":-32601,\"message\":"
           << json_escape_str("'" + method + "' wasn't found") << "}}";
    }

    *out_response_json = make_owned_string(os.str());
    return GJS_OK;
}

GjsStatus sm_inspector_attach(GjsEngineContext*, const GjsInspectorCallbacks*, bool) {
    return GJS_ERR_UNSUPPORTED;
}
void sm_inspector_detach(GjsEngineContext*) {}
GjsStatus sm_inspector_dispatch_message(GjsEngineContext*, const char*, size_t) {
    return GJS_ERR_UNSUPPORTED;
}
GjsStatus sm_inspector_reset_session(GjsEngineContext*, bool) {
    return GJS_ERR_UNSUPPORTED;
}
GjsStatus sm_inspector_schedule_pause(GjsEngineContext*, const char*) {
    return GJS_ERR_UNSUPPORTED;
}
GjsStatus sm_inspector_request_interrupt(GjsEngineContext*, GjsInspectorInterruptCallback, void*) {
    return GJS_ERR_UNSUPPORTED;
}

const GjsEngineVTable kSmVTable = {
    GJS_ENGINE_ABI_VERSION,
    sm_get_engine_info,
    sm_free_string,
    sm_runtime_create,
    sm_runtime_destroy,
    sm_runtime_gc,
    sm_runtime_memory_stats,
    sm_context_create,
    sm_context_destroy,
    sm_context_global,
    sm_value_retain,
    sm_value_release,
    sm_value_typeof,
    sm_value_make_undefined,
    sm_value_make_null,
    sm_value_make_bool,
    sm_value_make_i32,
    sm_value_make_f64,
    sm_value_make_string,
    sm_value_get_bool,
    sm_value_get_i32,
    sm_value_get_f64,
    sm_value_get_string,
    sm_value_to_string,
    sm_value_make_object,
    sm_value_make_native_object,
    sm_value_get_native_ptr,
    sm_value_set_native_ptr,
    sm_value_make_array,
    sm_array_length,
    sm_array_get,
    sm_array_set,
    sm_object_get_property,
    sm_object_set_property,
    sm_object_has_property,
    sm_object_define_accessor,
    sm_object_get_own_keys,
    sm_object_set_prototype,
    sm_object_get_prototype,
    sm_value_make_function,
    sm_value_call,
    sm_value_construct,
    sm_eval_script,
    sm_set_module_resolver,
    sm_eval_module,
    sm_has_exception,
    sm_take_exception,
    sm_throw_error,
    sm_promise_new,
    sm_drain_microtasks,
    sm_free_bytes,
    sm_value_make_uint8_array,
    sm_value_get_uint8_array,
    sm_value_instanceof,
    sm_profiler_start,
    sm_profiler_stop,
    sm_debugger_eval_inspect,
    sm_debugger_get_stack,
    sm_value_make_fast_i64_0,
    sm_object_define_fast_bool_accessor,
    sm_object_define_fast_i32_accessor,
    sm_object_define_fast_f64_accessor,
    sm_value_make_fast_void_method,
    sm_inspector_cdp_dispatch,
    sm_context_set_unhandled_rejection_callback,
    sm_inspector_attach,
    sm_inspector_detach,
    sm_inspector_dispatch_message,
    sm_inspector_reset_session,
    sm_inspector_schedule_pause,
    sm_inspector_request_interrupt,
};

}  // namespace

extern "C" __attribute__((visibility("default"))) const GjsEngineVTable*
gjs_engine_adapter_vtable(void) {
    return &kSmVTable;
}
