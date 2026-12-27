/*
 * GJS-V8 C++ Adapter for Google V8 (V8 11 / 12 / 13 multi-provider compatible).
 *
 * Implements gjs_engine_abi.h with strict symbol isolation (-fvisibility=hidden)
 * exporting only gjs_engine_adapter_vtable().
 */

#include "gjs_engine_abi.h"
#include "v8_snapshot_format.hpp"

#include <dlfcn.h>
#include <libplatform/libplatform.h>
#include <v8.h>
#if defined(__has_include)
#if __has_include(<v8-debug.h>)
#include <v8-debug.h>
#endif
#if __has_include(<v8-fast-api-calls.h>)
#include <v8-fast-api-calls.h>
#define GJS_V8_HAS_FAST_API 1
#else
#define GJS_V8_HAS_FAST_API 0
#endif
#if __has_include(<v8-inspector.h>)
#include <v8-inspector.h>
#define GJS_V8_HAS_INSPECTOR 1
#else
#define GJS_V8_HAS_INSPECTOR 0
#endif
#else
#include <v8-debug.h>
#include <v8-fast-api-calls.h>
#include <v8-inspector.h>
#define GJS_V8_HAS_FAST_API 1
#define GJS_V8_HAS_INSPECTOR 1
#endif
#include <v8-profiler.h>
#include <v8-snapshot.h>

#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <memory>
#include <mutex>
#include <sstream>
#include <string>
#include <unordered_map>
#include <unordered_set>
#include <vector>

namespace {

constexpr uint32_t kV8ContextIdBase = 0x100000u;
constexpr int32_t kNativeBoxSmiMagic = 0x1A2B3C4D;

inline v8::Isolate* v8_current_isolate(v8::Local<v8::Context> lctx) {
#if V8_MAJOR_VERSION >= 14
    (void)lctx;
    return v8::Isolate::GetCurrent();
#else
    return lctx->GetIsolate();
#endif
}

inline bool v8_obj_has_native_box_slot(v8::Local<v8::Object> obj) {
    if (obj->InternalFieldCount() < 2) return false;
#if V8_MAJOR_VERSION >= 12
    v8::Local<v8::Data> f1 = obj->GetInternalField(1);
    if (f1.IsEmpty() || !f1->IsValue()) return false;
    v8::Local<v8::Value> v1 = f1.As<v8::Value>();
#else
    v8::Local<v8::Value> v1 = obj->GetInternalField(1);
    if (v1.IsEmpty()) return false;
#endif
    return v1->IsInt32() && v1.As<v8::Int32>()->Value() == kNativeBoxSmiMagic;
}

inline void* v8_obj_get_native_box_raw(v8::Local<v8::Object> obj) {
#if V8_MAJOR_VERSION >= 14
    return obj->GetAlignedPointerFromInternalField(0, v8::kEmbedderDataTypeTagDefault);
#else
    return obj->GetAlignedPointerFromInternalField(0);
#endif
}

inline void v8_obj_set_native_box_raw(v8::Isolate* iso, v8::Local<v8::Object> obj, void* box_ptr) {
#if V8_MAJOR_VERSION >= 14
    obj->SetAlignedPointerInInternalField(0, box_ptr, v8::kEmbedderDataTypeTagDefault);
#else
    obj->SetAlignedPointerInInternalField(0, box_ptr);
#endif
    obj->SetInternalField(1, v8::Integer::New(iso, kNativeBoxSmiMagic));
}

std::once_flag g_v8_init_once;
std::unique_ptr<v8::Platform> g_v8_platform;
std::atomic<uint32_t> g_next_ctx_seq{1};

struct CachedSnapshot {
    std::vector<uint8_t> file_bytes;
    v8::StartupData startup_data{nullptr, 0};
    bool valid = false;
};

std::mutex g_snapshot_cache_mutex;
std::unordered_map<std::string, std::unique_ptr<CachedSnapshot>> g_snapshot_cache;

bool env_flag_truthy(const char* name) {
    const char* val = std::getenv(name);
    if (!val || val[0] == '\0') return false;
    return std::strcmp(val, "1") == 0 ||
           std::strcmp(val, "true") == 0 ||
           std::strcmp(val, "TRUE") == 0 ||
           std::strcmp(val, "yes") == 0 ||
           std::strcmp(val, "YES") == 0;
}

std::string resolve_snapshot_path(const void* adapter_sym_addr) {
    const char* override_path = std::getenv("GJS_V8_SNAPSHOT_PATH");
    if (override_path && override_path[0] != '\0') {
        return std::string(override_path);
    }
    Dl_info dli{};
    if (dladdr(adapter_sym_addr, &dli) != 0 && dli.dli_fname && dli.dli_fname[0] != '\0') {
        std::string so_path(dli.dli_fname);
        size_t slash = so_path.find_last_of('/');
        if (slash != std::string::npos) {
            return so_path.substr(0, slash + 1) + "gjs_v8_snapshot.bin";
        }
        return "gjs_v8_snapshot.bin";
    }
    return {};
}

const v8::StartupData* maybe_load_startup_snapshot(const void* adapter_sym_addr) {
    if (env_flag_truthy("GJS_V8_NO_SNAPSHOT")) {
        return nullptr;
    }
    const std::string path = resolve_snapshot_path(adapter_sym_addr);
    if (path.empty()) {
        return nullptr;
    }

    std::lock_guard<std::mutex> lock(g_snapshot_cache_mutex);
    auto it = g_snapshot_cache.find(path);
    if (it != g_snapshot_cache.end()) {
        return it->second->valid ? &it->second->startup_data : nullptr;
    }

    auto entry = std::make_unique<CachedSnapshot>();
    std::ifstream ifs(path, std::ios::binary | std::ios::ate);
    if (ifs) {
        std::streamsize sz = ifs.tellg();
        if (sz > 0 && static_cast<size_t>(sz) >= gjs_v8_snapshot::kHeaderFixedBytes) {
            entry->file_bytes.resize(static_cast<size_t>(sz));
            ifs.seekg(0, std::ios::beg);
            if (ifs.read(reinterpret_cast<char*>(entry->file_bytes.data()), sz)) {
                gjs_v8_snapshot::SnapshotSlice slice{};
                const char* v8_ver = v8::V8::GetVersion();
                const uint32_t abi_flags = gjs_v8_snapshot::current_abi_flags();
                if (gjs_v8_snapshot::decode_container(
                        entry->file_bytes.data(),
                        entry->file_bytes.size(),
                        v8_ver ? v8_ver : "",
                        abi_flags,
                        &slice) == gjs_v8_snapshot::DecodeStatus::kOk) {
                    v8::StartupData candidate{slice.data, static_cast<int>(slice.size)};
                    if (candidate.IsValid()) {
                        entry->startup_data = candidate;
                        entry->valid = true;
                    }
                }
            }
        }
    }

    const v8::StartupData* result = entry->valid ? &entry->startup_data : nullptr;
    g_snapshot_cache.emplace(path, std::move(entry));
    return result;
}

inline v8::ScriptOrigin make_script_origin(v8::Isolate* iso, v8::Local<v8::Value> resource_name) {
#if V8_MAJOR_VERSION >= 12
    (void)iso;
    return v8::ScriptOrigin(resource_name);
#else
    return v8::ScriptOrigin(iso, resource_name);
#endif
}

inline v8::ScriptOrigin make_module_origin(v8::Isolate* iso, v8::Local<v8::Value> resource_name) {
#if V8_MAJOR_VERSION >= 12
    (void)iso;
    return v8::ScriptOrigin(resource_name, 0, 0, false, -1,
                            v8::Local<v8::Value>(), false, false, /*is_module=*/true);
#else
    return v8::ScriptOrigin(iso, resource_name, 0, 0, false, -1,
                            v8::Local<v8::Value>(), false, false, /*is_module=*/true);
#endif
}

void ensure_v8_initialized() {
    std::call_once(g_v8_init_once, []() {
        g_v8_platform = v8::platform::NewDefaultPlatform();
        v8::V8::InitializePlatform(g_v8_platform.get());
        v8::V8::Initialize();
    });
}

GjsOwnedString make_owned_string(const std::string& s) {
    char* buf = static_cast<char*>(std::malloc(s.size() + 1));
    if (!buf) {
        return GjsOwnedString{nullptr, 0};
    }
    if (!s.empty()) {
        std::memcpy(buf, s.data(), s.size());
    }
    buf[s.size()] = '\0';
    return GjsOwnedString{buf, s.size()};
}

std::string json_escape(const std::string& s) {
    std::string out;
    out.reserve(s.size() + 2);
    out.push_back('"');
    for (unsigned char c : s) {
        switch (c) {
            case '"': out += "\\\""; break;
            case '\\': out += "\\\\"; break;
            case '\b': out += "\\b"; break;
            case '\f': out += "\\f"; break;
            case '\n': out += "\\n"; break;
            case '\r': out += "\\r"; break;
            case '\t': out += "\\t"; break;
            default:
                if (c < 0x20) {
                    char buf[8];
                    std::snprintf(buf, sizeof(buf), "\\u%04x", static_cast<unsigned>(c));
                    out += buf;
                } else {
                    out.push_back(static_cast<char>(c));
                }
                break;
        }
    }
    out.push_back('"');
    return out;
}

std::string v8_str_to_utf8(v8::Isolate* isolate, v8::Local<v8::Value> val) {
    if (val.IsEmpty()) return {};
    v8::String::Utf8Value utf8(isolate, val);
    if (!*utf8) return {};
    return std::string(*utf8, static_cast<size_t>(utf8.length()));
}

v8::Local<v8::String> utf8_to_v8(v8::Isolate* isolate, const char* s, size_t len) {
    if (!s) return v8::String::Empty(isolate);
    return v8::String::NewFromUtf8(isolate, s, v8::NewStringType::kNormal, static_cast<int>(len))
        .ToLocalChecked();
}

v8::Local<v8::String> cstr_to_v8(v8::Isolate* isolate, const char* s) {
    if (!s) return v8::String::Empty(isolate);
    return v8::String::NewFromUtf8(isolate, s, v8::NewStringType::kNormal)
        .ToLocalChecked();
}

struct V8Runtime;
struct V8Context;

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

struct DynamicImportState {
    V8Context* ctx = nullptr;
    v8::Global<v8::Promise::Resolver> resolver;
    v8::Global<v8::Module> module;
};

struct PendingV8Rejection {
    v8::Global<v8::Promise> promise;
    v8::Global<v8::Value> reason;
};

struct HandleSlot {
    v8::Global<v8::Value> value;
    uint32_t refcount = 0;
    uint16_t generation = 1;

    HandleSlot() = default;
    HandleSlot(HandleSlot&& other) noexcept = default;
    HandleSlot& operator=(HandleSlot&& other) noexcept = default;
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

struct NativeBox {
    V8Context* ctx = nullptr;
    uint64_t class_tag = 0;
    void* native_ptr = nullptr;
    GjsFinalizerCallback finalizer = nullptr;
    void* userdata = nullptr;
    v8::Global<v8::Object> weak_ref;
    bool finalized = false;
};

struct CallbackBox {
    V8Context* ctx = nullptr;
    GjsNativeCallback cb = nullptr;
    void* userdata = nullptr;
    GjsFinalizerCallback userdata_finalizer = nullptr;
};

struct FastI64Box {
    GjsFastI64Fn0 fn = nullptr;
};

struct FastAccessorBox {
    V8Context* ctx = nullptr;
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
    V8Context* ctx = nullptr;
    uint64_t class_tag = 0;
    GjsFastVoidMethod fn = nullptr;
    void* userdata = nullptr;
    GjsFinalizerCallback userdata_finalizer = nullptr;
};

struct V8InspectorState;

struct SyntheticModData {
    std::string canonical;
    GjsSyntheticEvalCallback eval_cb = nullptr;
    void* userdata = nullptr;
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

struct V8Runtime {
    v8::Isolate* isolate = nullptr;
    v8::ArrayBuffer::Allocator* array_buffer_allocator = nullptr;
    uint64_t gc_count = 0;
    bool diagnostics = false;
    v8::CpuProfiler* cpu_profiler = nullptr;
    bool profiling_active = false;
    std::string active_profile_title;
    std::unordered_set<V8Context*> contexts;
};

struct V8Context {
    V8Runtime* rt = nullptr;
    uint32_t context_id = 0;
    v8::Global<v8::Context> context;
    v8::Global<v8::ObjectTemplate> native_obj_template;
    v8::Global<v8::Private> native_private_key;

    std::vector<HandleSlot> handle_slab;
    std::vector<uint32_t> free_list;
    uint64_t live_handle_count = 0;

    std::unordered_set<NativeBox*> live_natives;
    std::vector<std::unique_ptr<CallbackBox>> live_callbacks;
    std::vector<std::unique_ptr<FastI64Box>> live_fast_i64;
    std::vector<std::unique_ptr<FastAccessorBox>> live_fast_accessors;
    std::vector<std::unique_ptr<FastVoidMethodBox>> live_fast_void_methods;
    std::unique_ptr<V8InspectorState> inspector_state;

    GjsModuleResolveCallback module_resolver = nullptr;
    void* module_resolver_userdata = nullptr;
    std::unordered_map<std::string, v8::Global<v8::Module>> modules_by_spec;
    std::unordered_map<int, std::string> spec_by_mod_hash;
    std::unordered_map<int, SyntheticModData> synthetic_by_mod_hash;
    std::unordered_map<int, v8::Global<v8::Promise>> module_eval_promises;
    std::unordered_set<DynamicImportState*> live_dynamic_imports;

    uint32_t js_call_depth = 0;
    uint32_t inspector_reentry_depth = 0;
    bool draining_microtasks = false;

    GjsUnhandledRejectionCallback unhandled_rejection_cb = nullptr;
    void* unhandled_rejection_userdata = nullptr;
    std::vector<PendingV8Rejection> pending_unhandled_rejections;

    StoredException last_exception;
    PendingThrow pending_throw;
};

struct V8Scope {
    v8::Locker locker;
    v8::Isolate::Scope isolate_scope;
    v8::HandleScope handle_scope;
    v8::Local<v8::Context> local_ctx;
    v8::Context::Scope context_scope;

    explicit V8Scope(V8Context* ctx)
        : locker(ctx->rt->isolate),
          isolate_scope(ctx->rt->isolate),
          handle_scope(ctx->rt->isolate),
          local_ctx(ctx->context.Get(ctx->rt->isolate)),
          context_scope(local_ctx) {}
};

V8Context* v8ctx(GjsEngineContext* c) { return reinterpret_cast<V8Context*>(c); }
V8Runtime* v8rt(GjsEngineRuntime* r) { return reinterpret_cast<V8Runtime*>(r); }

GjsValueHandle alloc_handle(V8Context* ctx, v8::Local<v8::Value> val) {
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
    slot.value.Reset(ctx->rt->isolate, val);
    slot.refcount = 1;
    ctx->live_handle_count++;
    return gjs_handle_make(ctx->context_id, pack_slab_local_id(idx, slot.generation));
}

GjsStatus lookup_handle(V8Context* ctx, GjsValueHandle h, v8::Local<v8::Value>* out) {
    if (h == GJS_VALUE_HANDLE_INVALID) {
        return GJS_ERR_INVALID_ARG;
    }
    if (gjs_handle_context_id(h) != ctx->context_id) {
        return GJS_ERR_CROSS_ENGINE;
    }
    uint64_t local_id = gjs_handle_local_id(h);
    uint32_t idx = unpack_slab_index(local_id);
    uint16_t gen = unpack_slab_generation(local_id);
    if (idx >= ctx->handle_slab.size()) {
        return GJS_ERR_INVALID_ARG;
    }
    HandleSlot& slot = ctx->handle_slab[idx];
    if (slot.refcount == 0 || slot.generation != gen) {
        return GJS_ERR_INVALID_ARG;
    }
    *out = slot.value.Get(ctx->rt->isolate);
    return GJS_OK;
}

void release_handle_internal(V8Context* ctx, GjsValueHandle h) {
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
        slot.value.Reset();
        slot.refcount = 0;
        slot.generation = bump_generation(slot.generation);
        ctx->free_list.push_back(idx);
        ctx->live_handle_count--;
    }
}

void record_exception_from_value(V8Context* ctx, v8::Local<v8::Context> lctx,
                                 v8::Local<v8::Value> exc, v8::Local<v8::Message> msg) {
    v8::Isolate* iso = ctx->rt->isolate;
    ctx->last_exception = StoredException{};
    ctx->last_exception.present = true;

    if (!msg.IsEmpty()) {
        ctx->last_exception.message = v8_str_to_utf8(iso, msg->Get());
        ctx->last_exception.filename = v8_str_to_utf8(iso, msg->GetScriptResourceName());
        int line = 0;
        if (msg->GetLineNumber(lctx).To(&line) && line > 0) {
            ctx->last_exception.line = static_cast<uint32_t>(line);
        }
        int col = msg->GetStartColumn(lctx).FromMaybe(0);
        if (col >= 0) {
            ctx->last_exception.column = static_cast<uint32_t>(col + 1);
        }
    }
    if (!exc.IsEmpty()) {
        if (ctx->last_exception.message.empty()) {
            ctx->last_exception.message = v8_str_to_utf8(iso, exc);
        }
        if (exc->IsObject()) {
            v8::Local<v8::Object> obj = exc.As<v8::Object>();
            v8::Local<v8::Value> stack_val;
            if (obj->Get(lctx, cstr_to_v8(iso, "stack")).ToLocal(&stack_val) && stack_val->IsString()) {
                ctx->last_exception.stack = v8_str_to_utf8(iso, stack_val);
            }
            if (ctx->last_exception.message.empty()) {
                v8::Local<v8::Value> msg_val;
                if (obj->Get(lctx, cstr_to_v8(iso, "message")).ToLocal(&msg_val) && msg_val->IsString()) {
                    ctx->last_exception.message = v8_str_to_utf8(iso, msg_val);
                }
            }
        }
    }
}

void capture_try_catch(V8Context* ctx, v8::Local<v8::Context> lctx, v8::TryCatch& tc) {
    v8::Isolate* iso = ctx->rt->isolate;
    v8::Local<v8::Value> exc = tc.Exception();
    v8::Local<v8::Message> msg = tc.Message();
    record_exception_from_value(ctx, lctx, exc, msg);
    v8::Local<v8::Value> st;
    if (tc.StackTrace(lctx).ToLocal(&st) && !st.IsEmpty()) {
        ctx->last_exception.stack = v8_str_to_utf8(iso, st);
    }
}

v8::Local<v8::Value> make_v8_error(v8::Isolate* iso, GjsErrorKind kind, const std::string& msg) {
    v8::Local<v8::String> s = utf8_to_v8(iso, msg.data(), msg.size());
    switch (kind) {
        case GJS_ERROR_TYPE: return v8::Exception::TypeError(s);
        case GJS_ERROR_RANGE: return v8::Exception::RangeError(s);
        case GJS_ERROR_REFERENCE: return v8::Exception::ReferenceError(s);
        case GJS_ERROR_SYNTAX: return v8::Exception::SyntaxError(s);
        case GJS_ERROR_GENERIC:
        default: return v8::Exception::Error(s);
    }
}

void native_weak_callback(const v8::WeakCallbackInfo<NativeBox>& data) {
    NativeBox* box = data.GetParameter();
    if (!box) return;
    box->weak_ref.Reset();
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

void native_fn_trampoline(const v8::FunctionCallbackInfo<v8::Value>& info) {
    v8::Isolate* iso = info.GetIsolate();
    if (!info.Data()->IsExternal()) return;
    auto* box = static_cast<CallbackBox*>(info.Data().As<v8::External>()->Value());
    if (!box || !box->ctx || !box->cb) return;
    V8Context* ctx = box->ctx;
    DepthGuard jg(ctx->js_call_depth);

    GjsValueHandle this_h = alloc_handle(ctx, info.This());
    std::vector<GjsValueHandle> argv_h;
    argv_h.reserve(static_cast<size_t>(info.Length()));
    for (int i = 0; i < info.Length(); ++i) {
        argv_h.push_back(alloc_handle(ctx, info[i]));
    }

    GjsCallbackArgs cb_args{};
    cb_args.ctx = reinterpret_cast<GjsEngineContext*>(ctx);
    cb_args.this_val = this_h;
    cb_args.argv = argv_h.empty() ? nullptr : argv_h.data();
    cb_args.argc = argv_h.size();
    cb_args.is_construct = info.IsConstructCall();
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
        if (out_h != GJS_VALUE_HANDLE_INVALID) {
            release_handle_internal(ctx, out_h);
        }
        iso->ThrowException(make_v8_error(iso, pt.kind, pt.message));
        return;
    }

    if (st == GJS_ERR_EXCEPTION) {
        if (out_h != GJS_VALUE_HANDLE_INVALID) {
            release_handle_internal(ctx, out_h);
        }
        if (ctx->last_exception.present) {
            std::string m = ctx->last_exception.message;
            ctx->last_exception = StoredException{};
            iso->ThrowException(make_v8_error(iso, GJS_ERROR_GENERIC, m));
        } else {
            iso->ThrowException(make_v8_error(iso, GJS_ERROR_GENERIC, "Native callback exception"));
        }
        return;
    }

    if (st != GJS_OK) {
        if (out_h != GJS_VALUE_HANDLE_INVALID) {
            release_handle_internal(ctx, out_h);
        }
        iso->ThrowException(make_v8_error(iso, GJS_ERROR_GENERIC, "Native callback failed"));
        return;
    }

    if (out_h != GJS_VALUE_HANDLE_INVALID) {
        v8::Local<v8::Value> ret_val;
        if (lookup_handle(ctx, out_h, &ret_val) == GJS_OK) {
            info.GetReturnValue().Set(ret_val);
        }
        release_handle_internal(ctx, out_h);
    }
}

/* ---------------- ES Modules ---------------- */

struct SyntheticSetterCtx {
    V8Context* ctx = nullptr;
    v8::Isolate* isolate = nullptr;
    v8::Local<v8::Module> module;
};

GjsStatus synthetic_export_setter(GjsEngineContext* c, const char* export_name,
                                  GjsValueHandle value, void* setter_ctx_ptr) {
    auto* sc = static_cast<SyntheticSetterCtx*>(setter_ctx_ptr);
    if (!sc || !export_name || v8ctx(c) != sc->ctx) return GJS_ERR_INVALID_ARG;
    v8::Local<v8::Value> val;
    GjsStatus st = lookup_handle(sc->ctx, value, &val);
    if (st != GJS_OK) return st;
    v8::Maybe<bool> ok = sc->module->SetSyntheticModuleExport(
        sc->isolate, cstr_to_v8(sc->isolate, export_name), val);
    if (ok.IsNothing() || !ok.FromJust()) {
        return GJS_ERR_INTERNAL;
    }
    return GJS_OK;
}

void inspector_enter_internal_script(V8Context* ctx);
void inspector_leave_internal_script(V8Context* ctx);
bool inspector_in_internal_script(V8Context* ctx);
bool inspector_arm_start_breakpoint_if_needed(V8Context* ctx, const char* url);
void inspector_clear_start_breakpoint_if_set(V8Context* ctx);

inline bool is_internal_runtime_script(const char* filename) {
    return filename && (std::strncmp(filename, "<gjs-", 5) == 0 ||
                        std::strncmp(filename, "<gi-", 4) == 0);
}

struct InternalScriptPauseGuard {
    V8Context* ctx = nullptr;
    bool active = false;
    InternalScriptPauseGuard(V8Context* c, bool should_guard)
        : ctx(c), active(c && should_guard) {
        if (active) inspector_enter_internal_script(ctx);
    }
    ~InternalScriptPauseGuard() {
        if (active) inspector_leave_internal_script(ctx);
    }
    InternalScriptPauseGuard(const InternalScriptPauseGuard&) = delete;
    InternalScriptPauseGuard& operator=(const InternalScriptPauseGuard&) = delete;
};

v8::MaybeLocal<v8::Value> v8_synthetic_eval_cb(v8::Local<v8::Context> lctx,
                                               v8::Local<v8::Module> mod) {
    v8::Isolate* iso = v8_current_isolate(lctx);
    auto* ctx = static_cast<V8Context*>(lctx->GetAlignedPointerFromEmbedderData(1));
    if (!ctx) return v8::MaybeLocal<v8::Value>();
    DepthGuard jg(ctx->js_call_depth);
    InternalScriptPauseGuard pause_guard(ctx, true);

    auto it = ctx->synthetic_by_mod_hash.find(mod->GetIdentityHash());
    if (it == ctx->synthetic_by_mod_hash.end() || !it->second.eval_cb) {
        iso->ThrowException(make_v8_error(iso, GJS_ERROR_GENERIC, "Missing synthetic module evaluator"));
        return v8::MaybeLocal<v8::Value>();
    }

    SyntheticSetterCtx sc{ctx, iso, mod};
    GjsStatus st = it->second.eval_cb(
        reinterpret_cast<GjsEngineContext*>(ctx),
        it->second.canonical.c_str(),
        synthetic_export_setter,
        &sc,
        it->second.userdata);

    if (ctx->pending_throw.active) {
        PendingThrow pt = std::move(ctx->pending_throw);
        ctx->pending_throw = PendingThrow{};
        iso->ThrowException(make_v8_error(iso, pt.kind, pt.message));
        return v8::MaybeLocal<v8::Value>();
    }
    if (st != GJS_OK) {
        iso->ThrowException(make_v8_error(iso, GJS_ERROR_GENERIC, "Synthetic module evaluation failed"));
        return v8::MaybeLocal<v8::Value>();
    }

    /* V8 11.3 requires SyntheticModuleEvaluationSteps to return a resolved Promise! */
    v8::Local<v8::Promise::Resolver> resolver;
    if (!v8::Promise::Resolver::New(lctx).ToLocal(&resolver)) {
        return v8::MaybeLocal<v8::Value>();
    }
    if (resolver->Resolve(lctx, v8::Undefined(iso)).IsNothing()) {
        return v8::MaybeLocal<v8::Value>();
    }
    return resolver->GetPromise();
}

v8::MaybeLocal<v8::Module> load_or_compile_module(V8Context* ctx, v8::Local<v8::Context> lctx,
                                                  const std::string& referrer,
                                                  const std::string& specifier) {
    v8::Isolate* iso = ctx->rt->isolate;
    if (!ctx->module_resolver) {
        iso->ThrowException(make_v8_error(iso, GJS_ERROR_GENERIC,
                                          "No module resolver registered for specifier: " + specifier));
        return v8::MaybeLocal<v8::Module>();
    }

    GjsResolvedModule resolved{};
    GjsStatus st = ctx->module_resolver(
        reinterpret_cast<GjsEngineContext*>(ctx),
        referrer.empty() ? nullptr : referrer.c_str(),
        specifier.c_str(),
        &resolved,
        ctx->module_resolver_userdata);

    auto cleanup_resolved = [&]() {
        if (resolved.release_fn) {
            resolved.release_fn(&resolved);
            resolved.release_fn = nullptr;
        }
    };

    if (st != GJS_OK || resolved.kind == GJS_MOD_NOT_FOUND) {
        cleanup_resolved();
        if (ctx->pending_throw.active) {
            PendingThrow pt = std::move(ctx->pending_throw);
            ctx->pending_throw = PendingThrow{};
            iso->ThrowException(make_v8_error(iso, pt.kind, pt.message));
        } else {
            iso->ThrowException(make_v8_error(iso, GJS_ERROR_GENERIC,
                                              "Module not found: " + specifier));
        }
        return v8::MaybeLocal<v8::Module>();
    }

    std::string canonical = resolved.canonical_specifier ? resolved.canonical_specifier : specifier;
    auto cached = ctx->modules_by_spec.find(canonical);
    if (cached != ctx->modules_by_spec.end()) {
        cleanup_resolved();
        return cached->second.Get(iso);
    }

    if (resolved.kind == GJS_MOD_SOURCE) {
        v8::Local<v8::String> src_str = utf8_to_v8(iso, resolved.source_utf8, resolved.source_len);
        v8::Local<v8::String> name_str = utf8_to_v8(iso, canonical.data(), canonical.size());
        cleanup_resolved();

        v8::ScriptOrigin origin = make_module_origin(iso, name_str);
        v8::ScriptCompiler::Source source(src_str, origin);
        v8::Local<v8::Module> mod;
        if (!v8::ScriptCompiler::CompileModule(iso, &source).ToLocal(&mod)) {
            return v8::MaybeLocal<v8::Module>();
        }
        ctx->modules_by_spec[canonical].Reset(iso, mod);
        ctx->spec_by_mod_hash[mod->GetIdentityHash()] = canonical;
        return mod;
    }

    if (resolved.kind == GJS_MOD_SYNTHETIC) {
        std::vector<v8::Local<v8::String>> exports;
        exports.reserve(resolved.export_count);
        for (size_t i = 0; i < resolved.export_count; ++i) {
            if (resolved.export_names && resolved.export_names[i]) {
                exports.push_back(cstr_to_v8(iso, resolved.export_names[i]));
            }
        }
        SyntheticModData sdata{canonical, resolved.synthetic_eval, resolved.synthetic_userdata};
        cleanup_resolved();

        v8::Local<v8::String> name_str = utf8_to_v8(iso, canonical.data(), canonical.size());
#if V8_MAJOR_VERSION >= 13
        v8::MemorySpan<const v8::Local<v8::String>> export_span(exports.data(), exports.size());
        v8::Local<v8::Module> mod = v8::Module::CreateSyntheticModule(
            iso, name_str, export_span, v8_synthetic_eval_cb);
#else
        v8::Local<v8::Module> mod = v8::Module::CreateSyntheticModule(
            iso, name_str, exports, v8_synthetic_eval_cb);
#endif
        ctx->modules_by_spec[canonical].Reset(iso, mod);
        ctx->spec_by_mod_hash[mod->GetIdentityHash()] = canonical;
        ctx->synthetic_by_mod_hash[mod->GetIdentityHash()] = std::move(sdata);
        return mod;
    }

    cleanup_resolved();
    return v8::MaybeLocal<v8::Module>();
}

v8::MaybeLocal<v8::Module> v8_resolve_module_cb(v8::Local<v8::Context> lctx,
                                                v8::Local<v8::String> specifier,
                                                v8::Local<v8::FixedArray> /*import_assertions*/,
                                                v8::Local<v8::Module> referrer) {
    v8::Isolate* iso = v8_current_isolate(lctx);
    auto* ctx = static_cast<V8Context*>(lctx->GetAlignedPointerFromEmbedderData(1));
    if (!ctx) return v8::MaybeLocal<v8::Module>();

    std::string spec = v8_str_to_utf8(iso, specifier);
    std::string ref;
    auto it = ctx->spec_by_mod_hash.find(referrer->GetIdentityHash());
    if (it != ctx->spec_by_mod_hash.end()) {
        ref = it->second;
    }
    return load_or_compile_module(ctx, lctx, ref, spec);
}

void v8_remove_pending_rejection(V8Context* ctx, v8::Local<v8::Promise> promise) {
    if (!ctx || promise.IsEmpty()) return;
    for (auto it = ctx->pending_unhandled_rejections.begin();
         it != ctx->pending_unhandled_rejections.end(); ++it) {
        if (it->promise == promise) {
            it->promise.Reset();
            it->reason.Reset();
            ctx->pending_unhandled_rejections.erase(it);
            return;
        }
    }
}

void v8_extract_rejection_strings(v8::Isolate* iso, v8::Local<v8::Context> lctx,
                                  v8::Local<v8::Value> reason,
                                  std::string& out_reason,
                                  std::string& out_stack) {
    out_reason.clear();
    out_stack.clear();
    if (reason.IsEmpty() || reason->IsUndefined()) {
        out_reason = "undefined";
        return;
    }
    if (reason->IsNull()) {
        out_reason = "null";
        return;
    }
    {
        v8::TryCatch tc(iso);
        v8::Local<v8::String> s;
        if (reason->ToString(lctx).ToLocal(&s)) {
            out_reason = v8_str_to_utf8(iso, s);
        } else {
            out_reason = "<unprintable rejection reason>";
        }
    }
    if (reason->IsObject()) {
        v8::TryCatch tc(iso);
        v8::Local<v8::Object> obj = reason.As<v8::Object>();
        v8::Local<v8::Value> stack_val;
        if (obj->Get(lctx, cstr_to_v8(iso, "stack")).ToLocal(&stack_val) &&
            stack_val->IsString()) {
            out_stack = v8_str_to_utf8(iso, stack_val);
        }
    }
}

void v8_flush_unhandled_rejections(V8Context* ctx, v8::Local<v8::Context> lctx) {
    if (!ctx || ctx->pending_unhandled_rejections.empty()) return;
    v8::Isolate* iso = ctx->rt->isolate;
    std::vector<PendingV8Rejection> batch;
    batch.swap(ctx->pending_unhandled_rejections);

    for (auto& entry : batch) {
        v8::Local<v8::Promise> promise = entry.promise.Get(iso);
        v8::Local<v8::Value> reason = entry.reason.Get(iso);
        entry.promise.Reset();
        entry.reason.Reset();
        if (!promise.IsEmpty() && promise->HasHandler()) {
            continue;
        }
        if (!ctx->unhandled_rejection_cb) {
            continue;
        }
        std::string reason_utf8;
        std::string stack_utf8;
        v8_extract_rejection_strings(iso, lctx, reason, reason_utf8, stack_utf8);
        ctx->unhandled_rejection_cb(
            reinterpret_cast<GjsEngineContext*>(ctx),
            reason_utf8.c_str(),
            stack_utf8.c_str(),
            ctx->unhandled_rejection_userdata);
    }
}

void v8_drain_microtasks_internal(V8Context* ctx, v8::Local<v8::Context> lctx,
                                  bool flush_rejections) {
    if (!ctx || !ctx->rt || !ctx->rt->isolate) return;
    if (ctx->draining_microtasks) return;
    {
        BoolGuard dg(ctx->draining_microtasks);
        ctx->rt->isolate->PerformMicrotaskCheckpoint();
    }
    if (flush_rejections) {
        v8_flush_unhandled_rejections(ctx, lctx);
    }
}

void v8_dynamic_import_on_fulfilled(const v8::FunctionCallbackInfo<v8::Value>& info) {
    if (!info.Data()->IsExternal()) return;
    auto* state = static_cast<DynamicImportState*>(info.Data().As<v8::External>()->Value());
    if (!state || !state->ctx) return;
    v8::Isolate* iso = info.GetIsolate();
    v8::Local<v8::Context> lctx = iso->GetCurrentContext();
    v8::Local<v8::Promise::Resolver> resolver = state->resolver.Get(iso);
    v8::Local<v8::Module> mod = state->module.Get(iso);
    V8Context* ctx = state->ctx;
    ctx->live_dynamic_imports.erase(state);
    state->resolver.Reset();
    state->module.Reset();
    delete state;
    if (!resolver.IsEmpty() && !mod.IsEmpty()) {
        bool ok = resolver->Resolve(lctx, mod->GetModuleNamespace()).FromMaybe(false);
        (void)ok;
    }
}

void v8_dynamic_import_on_rejected(const v8::FunctionCallbackInfo<v8::Value>& info) {
    if (!info.Data()->IsExternal()) return;
    auto* state = static_cast<DynamicImportState*>(info.Data().As<v8::External>()->Value());
    if (!state || !state->ctx) return;
    v8::Isolate* iso = info.GetIsolate();
    v8::Local<v8::Context> lctx = iso->GetCurrentContext();
    v8::Local<v8::Promise::Resolver> resolver = state->resolver.Get(iso);
    v8::Local<v8::Value> reason = info.Length() > 0 ? info[0] : v8::Undefined(iso).As<v8::Value>();
    V8Context* ctx = state->ctx;
    ctx->live_dynamic_imports.erase(state);
    state->resolver.Reset();
    state->module.Reset();
    delete state;
    if (!resolver.IsEmpty()) {
        bool ok = resolver->Reject(lctx, reason).FromMaybe(false);
        (void)ok;
    }
}

void v8_attach_dynamic_import_reactions(V8Context* ctx,
                                        v8::Local<v8::Context> lctx,
                                        v8::Local<v8::Promise> eval_promise,
                                        v8::Local<v8::Promise::Resolver> resolver,
                                        v8::Local<v8::Module> mod) {
    v8::Isolate* iso = v8_current_isolate(lctx);
    v8::Promise::PromiseState pstate = eval_promise->State();
    if (pstate == v8::Promise::kFulfilled) {
        bool ok = resolver->Resolve(lctx, mod->GetModuleNamespace()).FromMaybe(false);
        (void)ok;
        return;
    }
    if (pstate == v8::Promise::kRejected) {
        eval_promise->MarkAsHandled();
        v8_remove_pending_rejection(ctx, eval_promise);
        bool ok = resolver->Reject(lctx, eval_promise->Result()).FromMaybe(false);
        (void)ok;
        return;
    }

    auto* state = new DynamicImportState();
    state->ctx = ctx;
    state->resolver.Reset(iso, resolver);
    state->module.Reset(iso, mod);
    ctx->live_dynamic_imports.insert(state);

    v8::Local<v8::External> ext = v8::External::New(iso, state);
    v8::Local<v8::Function> on_fulfilled;
    v8::Local<v8::Function> on_rejected;
    if (!v8::Function::New(lctx, v8_dynamic_import_on_fulfilled, ext).ToLocal(&on_fulfilled) ||
        !v8::Function::New(lctx, v8_dynamic_import_on_rejected, ext).ToLocal(&on_rejected) ||
        eval_promise->Then(lctx, on_fulfilled, on_rejected).IsEmpty()) {
        ctx->live_dynamic_imports.erase(state);
        state->resolver.Reset();
        state->module.Reset();
        delete state;
        bool ok = resolver->Reject(
            lctx, make_v8_error(iso, GJS_ERROR_GENERIC, "Failed to attach dynamic import reactions"))
            .FromMaybe(false);
        (void)ok;
    }
}

v8::MaybeLocal<v8::Promise> v8_dynamic_import_cb(
    v8::Local<v8::Context> lctx,
    v8::Local<v8::Data> /*host_defined_options*/,
    v8::Local<v8::Value> resource_name,
    v8::Local<v8::String> specifier,
    v8::Local<v8::FixedArray> /*import_assertions*/) {
    v8::Isolate* iso = v8_current_isolate(lctx);
    auto* ctx = static_cast<V8Context*>(lctx->GetAlignedPointerFromEmbedderData(1));
    v8::Local<v8::Promise::Resolver> resolver;
    if (!v8::Promise::Resolver::New(lctx).ToLocal(&resolver)) {
        return v8::MaybeLocal<v8::Promise>();
    }
    if (!ctx) {
        bool ignored = resolver->Reject(lctx, make_v8_error(iso, GJS_ERROR_GENERIC, "Invalid context")).FromMaybe(false);
        (void)ignored;
        return resolver->GetPromise();
    }

    v8::TryCatch tc(iso);
    std::string ref = v8_str_to_utf8(iso, resource_name);
    std::string spec = v8_str_to_utf8(iso, specifier);
    v8::Local<v8::Module> mod;
    if (!load_or_compile_module(ctx, lctx, ref, spec).ToLocal(&mod)) {
        v8::Local<v8::Value> err = tc.HasCaught()
            ? tc.Exception()
            : make_v8_error(iso, GJS_ERROR_GENERIC, "Failed to load module: " + spec);
        bool ignored = resolver->Reject(lctx, err).FromMaybe(false);
        (void)ignored;
        return resolver->GetPromise();
    }
    if (mod->GetStatus() == v8::Module::kUninstantiated) {
        if (mod->InstantiateModule(lctx, v8_resolve_module_cb).IsNothing()) {
            v8::Local<v8::Value> err = tc.HasCaught()
                ? tc.Exception()
                : make_v8_error(iso, GJS_ERROR_GENERIC, "Failed to instantiate module: " + spec);
            bool ignored = resolver->Reject(lctx, err).FromMaybe(false);
            (void)ignored;
            return resolver->GetPromise();
        }
    }

    v8::Module::Status mstatus = mod->GetStatus();
    if (mstatus == v8::Module::kErrored) {
        bool ignored = resolver->Reject(lctx, mod->GetException()).FromMaybe(false);
        (void)ignored;
        return resolver->GetPromise();
    }
    if (mstatus == v8::Module::kEvaluated) {
        bool resolved_ok = resolver->Resolve(lctx, mod->GetModuleNamespace()).FromMaybe(false);
        (void)resolved_ok;
        return resolver->GetPromise();
    }
    if (mstatus == v8::Module::kEvaluating) {
        auto it = ctx->module_eval_promises.find(mod->GetIdentityHash());
        if (it != ctx->module_eval_promises.end() && !it->second.IsEmpty()) {
            v8_attach_dynamic_import_reactions(ctx, lctx, it->second.Get(iso), resolver, mod);
            return resolver->GetPromise();
        }
        bool resolved_ok = resolver->Resolve(lctx, mod->GetModuleNamespace()).FromMaybe(false);
        (void)resolved_ok;
        return resolver->GetPromise();
    }
    if (mstatus == v8::Module::kInstantiated) {
        v8::Local<v8::Value> eval_res;
        {
            DepthGuard jg(ctx->js_call_depth);
            if (!mod->Evaluate(lctx).ToLocal(&eval_res)) {
                v8::Local<v8::Value> err = tc.HasCaught()
                    ? tc.Exception()
                    : make_v8_error(iso, GJS_ERROR_GENERIC, "Failed to evaluate module: " + spec);
                bool ignored = resolver->Reject(lctx, err).FromMaybe(false);
                (void)ignored;
                return resolver->GetPromise();
            }
        }
        if (eval_res->IsPromise()) {
            v8::Local<v8::Promise> eval_promise = eval_res.As<v8::Promise>();
            ctx->module_eval_promises[mod->GetIdentityHash()].Reset(iso, eval_promise);
            v8_attach_dynamic_import_reactions(ctx, lctx, eval_promise, resolver, mod);
            return resolver->GetPromise();
        }
    }
    bool resolved_ok = resolver->Resolve(lctx, mod->GetModuleNamespace()).FromMaybe(false);
    (void)resolved_ok;
    return resolver->GetPromise();
}

void v8_init_import_meta_cb(v8::Local<v8::Context> lctx,
                            v8::Local<v8::Module> mod,
                            v8::Local<v8::Object> meta) {
    v8::Isolate* iso = v8_current_isolate(lctx);
    auto* ctx = static_cast<V8Context*>(lctx->GetAlignedPointerFromEmbedderData(1));
    if (!ctx) return;
    auto it = ctx->spec_by_mod_hash.find(mod->GetIdentityHash());
    if (it != ctx->spec_by_mod_hash.end()) {
        bool ok = meta->CreateDataProperty(
            lctx, cstr_to_v8(iso, "url"),
            utf8_to_v8(iso, it->second.data(), it->second.size())).FromMaybe(false);
        (void)ok;
    }
}

void v8_promise_reject_cb(v8::PromiseRejectMessage msg) {
    v8::Local<v8::Promise> promise = msg.GetPromise();
    if (promise.IsEmpty()) return;
#if V8_MAJOR_VERSION >= 14
    v8::Isolate* iso = v8::Isolate::GetCurrent();
#else
    v8::Isolate* iso = promise->GetIsolate();
#endif
    if (!iso) return;
    v8::Local<v8::Context> lctx = iso->GetCurrentContext();
    if (lctx.IsEmpty()) return;
    auto* ctx = static_cast<V8Context*>(lctx->GetAlignedPointerFromEmbedderData(1));
    if (!ctx) return;

    v8::PromiseRejectEvent ev = msg.GetEvent();
    if (ev == v8::kPromiseRejectWithNoHandler) {
        v8_remove_pending_rejection(ctx, promise);
        PendingV8Rejection entry;
        entry.promise.Reset(iso, promise);
        v8::Local<v8::Value> reason = msg.GetValue().IsEmpty()
            ? v8::Undefined(iso).As<v8::Value>()
            : msg.GetValue();
        entry.reason.Reset(iso, reason);
        ctx->pending_unhandled_rejections.push_back(std::move(entry));
    } else if (ev == v8::kPromiseHandlerAddedAfterReject) {
        v8_remove_pending_rejection(ctx, promise);
    }
}

/* ---------------- VTable Implementations ---------------- */

void v8_get_engine_info(GjsEngineInfo* out_info) {
    if (!out_info) return;
    out_info->abi_version = GJS_ENGINE_ABI_VERSION;
    out_info->kind = GJS_ENGINE_V8;
    out_info->caps = GJS_CAP_VALUE_API | GJS_CAP_ESM | GJS_CAP_SYNTHETIC_MODULES |
                     GJS_CAP_PROMISES | GJS_CAP_WEAK_FINALIZERS |
                     GJS_CAP_PROFILER | GJS_CAP_DEBUGGER | GJS_CAP_TYPED_ARRAYS |
                     GJS_CAP_FAST_API | GJS_CAP_CDP_INSPECTOR
#if GJS_V8_HAS_INSPECTOR
                     | GJS_CAP_LIVE_CDP_INSPECTOR
#endif
                     ;
    out_info->engine_name = "Google V8";
    out_info->engine_version = v8::V8::GetVersion();
}

void v8_free_string(GjsOwnedString str) {
    if (str.data) {
        std::free(str.data);
    }
}

GjsStatus v8_runtime_create(const GjsRuntimeConfig* config, GjsEngineRuntime** out_rt) {
    if (!out_rt) return GJS_ERR_INVALID_ARG;
    ensure_v8_initialized();

    auto* rt = new V8Runtime();
    rt->array_buffer_allocator = v8::ArrayBuffer::Allocator::NewDefaultAllocator();
    rt->diagnostics = config ? config->enable_diagnostics : false;

    v8::Isolate::CreateParams params;
    params.array_buffer_allocator = rt->array_buffer_allocator;
    if (config && config->max_heap_bytes > 0) {
        params.constraints.set_max_old_generation_size_in_bytes(config->max_heap_bytes);
    }

    const v8::StartupData* snapshot_blob =
        maybe_load_startup_snapshot(reinterpret_cast<const void*>(&v8_runtime_create));
    if (snapshot_blob) {
        params.snapshot_blob = snapshot_blob;
        params.external_references = gjs_v8_snapshot::kExternalReferences;
    }
#if V8_MAJOR_VERSION >= 12
    else if (!params.external_references) {
        params.external_references = gjs_v8_snapshot::kExternalReferences;
    }
#endif

    rt->isolate = v8::Isolate::New(params);
    if (!rt->isolate) {
        delete rt->array_buffer_allocator;
        delete rt;
        return GJS_ERR_INTERNAL;
    }

    {
        v8::Locker locker(rt->isolate);
        v8::Isolate::Scope iso_scope(rt->isolate);
        rt->isolate->SetMicrotasksPolicy(v8::MicrotasksPolicy::kExplicit);
        rt->isolate->SetHostImportModuleDynamicallyCallback(v8_dynamic_import_cb);
        rt->isolate->SetHostInitializeImportMetaObjectCallback(v8_init_import_meta_cb);
        rt->isolate->SetPromiseRejectCallback(v8_promise_reject_cb);
    }

    *out_rt = reinterpret_cast<GjsEngineRuntime*>(rt);
    return GJS_OK;
}

void v8_context_destroy(GjsEngineContext* c);
void destroy_v8_inspector_state(V8Context* ctx);

void v8_runtime_destroy(GjsEngineRuntime* r) {
    auto* rt = v8rt(r);
    if (!rt) return;

    std::vector<V8Context*> remaining(rt->contexts.begin(), rt->contexts.end());
    for (V8Context* ctx : remaining) {
        v8_context_destroy(reinterpret_cast<GjsEngineContext*>(ctx));
    }

    if (rt->isolate) {
        if (rt->cpu_profiler) {
            v8::Locker locker(rt->isolate);
            v8::Isolate::Scope iso_scope(rt->isolate);
            v8::HandleScope hs(rt->isolate);
            if (rt->profiling_active) {
                v8::Local<v8::String> t = utf8_to_v8(
                    rt->isolate, rt->active_profile_title.data(), rt->active_profile_title.size());
                v8::CpuProfile* prof = rt->cpu_profiler->StopProfiling(t);
                if (prof) prof->Delete();
                rt->profiling_active = false;
            }
            rt->cpu_profiler->Dispose();
            rt->cpu_profiler = nullptr;
        }
        rt->isolate->Dispose();
        rt->isolate = nullptr;
    }
    delete rt->array_buffer_allocator;
    rt->array_buffer_allocator = nullptr;
    delete rt;
}

GjsStatus v8_runtime_gc(GjsEngineRuntime* r, bool full) {
    auto* rt = v8rt(r);
    if (!rt || !rt->isolate) return GJS_ERR_INVALID_ARG;
    v8::Locker locker(rt->isolate);
    v8::Isolate::Scope iso_scope(rt->isolate);
    rt->isolate->LowMemoryNotification();
    if (full) {
        rt->isolate->LowMemoryNotification();
    }
    rt->gc_count++;
    return GJS_OK;
}

GjsStatus v8_runtime_memory_stats(GjsEngineRuntime* r, GjsMemoryStats* out_stats) {
    auto* rt = v8rt(r);
    if (!rt || !rt->isolate || !out_stats) return GJS_ERR_INVALID_ARG;
    v8::Locker locker(rt->isolate);
    v8::Isolate::Scope iso_scope(rt->isolate);
    v8::HeapStatistics hs;
    rt->isolate->GetHeapStatistics(&hs);

    uint64_t handles = 0;
    uint64_t natives = 0;
    for (V8Context* ctx : rt->contexts) {
        handles += ctx->live_handle_count;
        natives += ctx->live_natives.size();
    }

    out_stats->used_heap_bytes = hs.used_heap_size();
    out_stats->total_heap_bytes = hs.total_heap_size();
    out_stats->external_bytes = hs.external_memory();
    out_stats->gc_count = rt->gc_count;
    out_stats->live_handles = handles;
    out_stats->live_native_objects = natives;
    return GJS_OK;
}

GjsStatus v8_context_create(GjsEngineRuntime* r, GjsEngineContext** out_ctx) {
    auto* rt = v8rt(r);
    if (!rt || !rt->isolate || !out_ctx) return GJS_ERR_INVALID_ARG;

    auto* ctx = new V8Context();
    ctx->rt = rt;
    ctx->context_id = kV8ContextIdBase + (g_next_ctx_seq.fetch_add(1) & 0xFFFFFu);
    ctx->handle_slab.reserve(256);
    ctx->free_list.reserve(64);

    {
        v8::Locker locker(rt->isolate);
        v8::Isolate::Scope iso_scope(rt->isolate);
        v8::HandleScope hs(rt->isolate);

        v8::Local<v8::Context> lctx = v8::Context::New(rt->isolate);
        lctx->SetAlignedPointerInEmbedderData(1, ctx);
        ctx->context.Reset(rt->isolate, lctx);

        v8::Local<v8::ObjectTemplate> tmpl = v8::ObjectTemplate::New(rt->isolate);
        tmpl->SetInternalFieldCount(2);
        ctx->native_obj_template.Reset(rt->isolate, tmpl);

        v8::Local<v8::Private> priv = v8::Private::New(rt->isolate, cstr_to_v8(rt->isolate, "__gjs_native_box__"));
        ctx->native_private_key.Reset(rt->isolate, priv);
    }

    rt->contexts.insert(ctx);
    *out_ctx = reinterpret_cast<GjsEngineContext*>(ctx);
    return GJS_OK;
}

void v8_context_destroy(GjsEngineContext* c) {
    auto* ctx = v8ctx(c);
    if (!ctx) return;

    if (ctx->rt && ctx->rt->isolate) {
        v8::Locker locker(ctx->rt->isolate);
        v8::Isolate::Scope iso_scope(ctx->rt->isolate);

        /* Finalize any remaining live native attachments deterministically. */
        std::vector<NativeBox*> natives(ctx->live_natives.begin(), ctx->live_natives.end());
        ctx->live_natives.clear();
        for (NativeBox* box : natives) {
            box->weak_ref.Reset();
            if (!box->finalized) {
                box->finalized = true;
                if (box->finalizer) {
                    box->finalizer(box->native_ptr, box->userdata);
                }
            }
            delete box;
        }

        for (auto& slot : ctx->handle_slab) {
            if (slot.refcount > 0) {
                slot.value.Reset();
                slot.refcount = 0;
            }
        }
        ctx->handle_slab.clear();
        ctx->free_list.clear();
        ctx->live_handle_count = 0;

        for (auto& kv : ctx->modules_by_spec) {
            kv.second.Reset();
        }
        ctx->modules_by_spec.clear();
        ctx->spec_by_mod_hash.clear();
        ctx->synthetic_by_mod_hash.clear();

        for (auto& kv : ctx->module_eval_promises) {
            kv.second.Reset();
        }
        ctx->module_eval_promises.clear();

        for (DynamicImportState* dis : ctx->live_dynamic_imports) {
            if (dis) {
                dis->resolver.Reset();
                dis->module.Reset();
                delete dis;
            }
        }
        ctx->live_dynamic_imports.clear();

        for (auto& rej : ctx->pending_unhandled_rejections) {
            rej.promise.Reset();
            rej.reason.Reset();
        }
        ctx->pending_unhandled_rejections.clear();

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

        if (ctx->inspector_state) {
            v8::HandleScope hs(ctx->rt->isolate);
            destroy_v8_inspector_state(ctx);
        }

        ctx->native_private_key.Reset();
        ctx->native_obj_template.Reset();
        ctx->context.Reset();
    }

    if (ctx->rt) {
        ctx->rt->contexts.erase(ctx);
    }
    delete ctx;
}

GjsStatus v8_context_global(GjsEngineContext* c, GjsValueHandle* out_global) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out_global) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    *out_global = alloc_handle(ctx, scope.local_ctx->Global());
    return GJS_OK;
}

GjsStatus v8_value_retain(GjsEngineContext* c, GjsValueHandle h) {
    auto* ctx = v8ctx(c);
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

void v8_value_release(GjsEngineContext* c, GjsValueHandle h) {
    auto* ctx = v8ctx(c);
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
        return;
    }
    v8::Locker locker(ctx->rt->isolate);
    v8::Isolate::Scope iso_scope(ctx->rt->isolate);
    release_handle_internal(ctx, h);
}

GjsValueKind v8_value_typeof(GjsEngineContext* c, GjsValueHandle h) {
    auto* ctx = v8ctx(c);
    if (!ctx || h == GJS_VALUE_HANDLE_INVALID) return GJS_VAL_INVALID;
    V8Scope scope(ctx);
    v8::Local<v8::Value> v;
    if (lookup_handle(ctx, h, &v) != GJS_OK) return GJS_VAL_INVALID;
    if (v->IsUndefined()) return GJS_VAL_UNDEFINED;
    if (v->IsNull()) return GJS_VAL_NULL;
    if (v->IsBoolean()) return GJS_VAL_BOOL;
    if (v->IsInt32()) return GJS_VAL_INT32;
    if (v->IsNumber()) return GJS_VAL_DOUBLE;
    if (v->IsString()) return GJS_VAL_STRING;
    if (v->IsUint8Array()) return GJS_VAL_UINT8_ARRAY;
    if (v->IsPromise()) return GJS_VAL_PROMISE;
    if (v->IsNativeError()) return GJS_VAL_ERROR;
    if (v->IsFunction()) return GJS_VAL_FUNCTION;
    if (v->IsArray()) return GJS_VAL_ARRAY;
    if (v->IsObject()) return GJS_VAL_OBJECT;
    return GJS_VAL_INVALID;
}

GjsStatus v8_value_make_undefined(GjsEngineContext* c, GjsValueHandle* out) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    *out = alloc_handle(ctx, v8::Undefined(ctx->rt->isolate));
    return GJS_OK;
}

GjsStatus v8_value_make_null(GjsEngineContext* c, GjsValueHandle* out) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    *out = alloc_handle(ctx, v8::Null(ctx->rt->isolate));
    return GJS_OK;
}

GjsStatus v8_value_make_bool(GjsEngineContext* c, bool v, GjsValueHandle* out) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    *out = alloc_handle(ctx, v8::Boolean::New(ctx->rt->isolate, v));
    return GJS_OK;
}

GjsStatus v8_value_make_i32(GjsEngineContext* c, int32_t v, GjsValueHandle* out) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    *out = alloc_handle(ctx, v8::Integer::New(ctx->rt->isolate, v));
    return GJS_OK;
}

GjsStatus v8_value_make_f64(GjsEngineContext* c, double v, GjsValueHandle* out) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    *out = alloc_handle(ctx, v8::Number::New(ctx->rt->isolate, v));
    return GJS_OK;
}

GjsStatus v8_value_make_string(GjsEngineContext* c, const char* utf8, size_t len, GjsValueHandle* out) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    *out = alloc_handle(ctx, utf8_to_v8(ctx->rt->isolate, utf8, len));
    return GJS_OK;
}

GjsStatus v8_value_get_bool(GjsEngineContext* c, GjsValueHandle h, bool* out) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Local<v8::Value> v;
    GjsStatus st = lookup_handle(ctx, h, &v);
    if (st != GJS_OK) return st;
    *out = v->BooleanValue(ctx->rt->isolate);
    return GJS_OK;
}

GjsStatus v8_value_get_i32(GjsEngineContext* c, GjsValueHandle h, int32_t* out) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Local<v8::Value> v;
    GjsStatus st = lookup_handle(ctx, h, &v);
    if (st != GJS_OK) return st;
    if (!v->IsNumber()) return GJS_ERR_TYPE;
    int32_t res = 0;
    if (!v->Int32Value(scope.local_ctx).To(&res)) return GJS_ERR_TYPE;
    *out = res;
    return GJS_OK;
}

GjsStatus v8_value_get_f64(GjsEngineContext* c, GjsValueHandle h, double* out) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Local<v8::Value> v;
    GjsStatus st = lookup_handle(ctx, h, &v);
    if (st != GJS_OK) return st;
    if (!v->IsNumber()) return GJS_ERR_TYPE;
    double res = 0.0;
    if (!v->NumberValue(scope.local_ctx).To(&res)) return GJS_ERR_TYPE;
    *out = res;
    return GJS_OK;
}

GjsStatus v8_value_get_string(GjsEngineContext* c, GjsValueHandle h, GjsOwnedString* out) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Local<v8::Value> v;
    GjsStatus st = lookup_handle(ctx, h, &v);
    if (st != GJS_OK) return st;
    if (!v->IsString()) return GJS_ERR_TYPE;
    *out = make_owned_string(v8_str_to_utf8(ctx->rt->isolate, v));
    return GJS_OK;
}

GjsStatus v8_value_to_string(GjsEngineContext* c, GjsValueHandle h, GjsOwnedString* out) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Local<v8::Value> v;
    GjsStatus st = lookup_handle(ctx, h, &v);
    if (st != GJS_OK) return st;
    v8::TryCatch tc(ctx->rt->isolate);
    v8::Local<v8::String> s;
    if (!v->ToString(scope.local_ctx).ToLocal(&s)) {
        if (tc.HasCaught()) capture_try_catch(ctx, scope.local_ctx, tc);
        return GJS_ERR_EXCEPTION;
    }
    *out = make_owned_string(v8_str_to_utf8(ctx->rt->isolate, s));
    return GJS_OK;
}

GjsStatus v8_value_make_object(GjsEngineContext* c, GjsValueHandle* out) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    *out = alloc_handle(ctx, v8::Object::New(ctx->rt->isolate));
    return GJS_OK;
}

GjsStatus v8_value_make_native_object(GjsEngineContext* c, uint64_t class_tag,
                                      void* native_ptr, GjsFinalizerCallback finalizer,
                                      void* finalizer_userdata, GjsValueHandle* out) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Isolate* iso = ctx->rt->isolate;

    v8::Local<v8::ObjectTemplate> tmpl = ctx->native_obj_template.Get(iso);
    v8::Local<v8::Object> obj;
    if (!tmpl->NewInstance(scope.local_ctx).ToLocal(&obj)) {
        return GJS_ERR_INTERNAL;
    }

    auto* box = new NativeBox();
    box->ctx = ctx;
    box->class_tag = class_tag;
    box->native_ptr = native_ptr;
    box->finalizer = finalizer;
    box->userdata = finalizer_userdata;

    v8_obj_set_native_box_raw(iso, obj, box);

    box->weak_ref.Reset(iso, obj);
    box->weak_ref.SetWeak(box, native_weak_callback, v8::WeakCallbackType::kParameter);
    ctx->live_natives.insert(box);

    *out = alloc_handle(ctx, obj);
    return GJS_OK;
}

GjsStatus v8_value_set_native_ptr(GjsEngineContext* c, GjsValueHandle h,
                                  uint64_t class_tag, void* native_ptr,
                                  GjsFinalizerCallback finalizer,
                                  void* finalizer_userdata) {
    auto* ctx = v8ctx(c);
    if (!ctx) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Isolate* iso = ctx->rt->isolate;
    v8::Local<v8::Value> v;
    GjsStatus st = lookup_handle(ctx, h, &v);
    if (st != GJS_OK) return st;
    if (!v->IsObject()) return GJS_ERR_TYPE;

    v8::Local<v8::Object> obj = v.As<v8::Object>();
    auto* box = new NativeBox();
    box->ctx = ctx;
    box->class_tag = class_tag;
    box->native_ptr = native_ptr;
    box->finalizer = finalizer;
    box->userdata = finalizer_userdata;

    if (obj->InternalFieldCount() >= 2) {
        if (v8_obj_has_native_box_slot(obj)) {
            auto* old_box = static_cast<NativeBox*>(v8_obj_get_native_box_raw(obj));
            if (old_box && !old_box->finalized) {
                old_box->finalized = true;
                old_box->weak_ref.Reset();
                ctx->live_natives.erase(old_box);
                if (old_box->finalizer) old_box->finalizer(old_box->native_ptr, old_box->userdata);
                delete old_box;
            }
        }
        v8_obj_set_native_box_raw(iso, obj, box);
    } else {
        v8::Local<v8::Private> key = ctx->native_private_key.Get(iso);
        v8::Local<v8::Value> existing;
        if (obj->GetPrivate(scope.local_ctx, key).ToLocal(&existing) && existing->IsExternal()) {
            auto* old_box = static_cast<NativeBox*>(existing.As<v8::External>()->Value());
            if (old_box && !old_box->finalized) {
                old_box->finalized = true;
                old_box->weak_ref.Reset();
                ctx->live_natives.erase(old_box);
                if (old_box->finalizer) old_box->finalizer(old_box->native_ptr, old_box->userdata);
                delete old_box;
            }
        }
        (void)obj->SetPrivate(scope.local_ctx, key, v8::External::New(iso, box));
    }

    box->weak_ref.Reset(iso, obj);
    box->weak_ref.SetWeak(box, native_weak_callback, v8::WeakCallbackType::kParameter);
    ctx->live_natives.insert(box);
    return GJS_OK;
}

GjsStatus v8_value_get_native_ptr(GjsEngineContext* c, GjsValueHandle h,
                                  uint64_t expected_class_tag, void** out_ptr) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out_ptr) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Isolate* iso = ctx->rt->isolate;
    v8::Local<v8::Value> v;
    GjsStatus st = lookup_handle(ctx, h, &v);
    if (st != GJS_OK) return st;
    if (!v->IsObject()) return GJS_ERR_TYPE;

    v8::Local<v8::Object> obj = v.As<v8::Object>();
    NativeBox* box = nullptr;
    if (v8_obj_has_native_box_slot(obj)) {
        box = static_cast<NativeBox*>(v8_obj_get_native_box_raw(obj));
    } else {
        v8::Local<v8::Private> key = ctx->native_private_key.Get(iso);
        v8::Local<v8::Value> existing;
        if (obj->GetPrivate(scope.local_ctx, key).ToLocal(&existing) && existing->IsExternal()) {
            box = static_cast<NativeBox*>(existing.As<v8::External>()->Value());
        }
    }
    if (!box || box->finalized || box->class_tag != expected_class_tag) {
        return GJS_ERR_TYPE;
    }
    *out_ptr = box->native_ptr;
    return GJS_OK;
}

GjsStatus v8_value_make_array(GjsEngineContext* c, size_t len, GjsValueHandle* out) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    *out = alloc_handle(ctx, v8::Array::New(ctx->rt->isolate, static_cast<int>(len)));
    return GJS_OK;
}

GjsStatus v8_array_length(GjsEngineContext* c, GjsValueHandle arr, size_t* out_len) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out_len) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Local<v8::Value> v;
    GjsStatus st = lookup_handle(ctx, arr, &v);
    if (st != GJS_OK) return st;
    if (!v->IsArray()) return GJS_ERR_TYPE;
    *out_len = v.As<v8::Array>()->Length();
    return GJS_OK;
}

GjsStatus v8_array_get(GjsEngineContext* c, GjsValueHandle arr, size_t index, GjsValueHandle* out) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Local<v8::Value> v;
    GjsStatus st = lookup_handle(ctx, arr, &v);
    if (st != GJS_OK) return st;
    if (!v->IsObject()) return GJS_ERR_TYPE;
    v8::TryCatch tc(ctx->rt->isolate);
    v8::Local<v8::Value> elem;
    if (!v.As<v8::Object>()->Get(scope.local_ctx, static_cast<uint32_t>(index)).ToLocal(&elem)) {
        if (tc.HasCaught()) capture_try_catch(ctx, scope.local_ctx, tc);
        return GJS_ERR_EXCEPTION;
    }
    *out = alloc_handle(ctx, elem);
    return GJS_OK;
}

GjsStatus v8_array_set(GjsEngineContext* c, GjsValueHandle arr, size_t index, GjsValueHandle val) {
    auto* ctx = v8ctx(c);
    if (!ctx) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Local<v8::Value> av, vv;
    GjsStatus st = lookup_handle(ctx, arr, &av);
    if (st != GJS_OK) return st;
    st = lookup_handle(ctx, val, &vv);
    if (st != GJS_OK) return st;
    if (!av->IsObject()) return GJS_ERR_TYPE;
    v8::TryCatch tc(ctx->rt->isolate);
    if (av.As<v8::Object>()->Set(scope.local_ctx, static_cast<uint32_t>(index), vv).IsNothing()) {
        if (tc.HasCaught()) capture_try_catch(ctx, scope.local_ctx, tc);
        return GJS_ERR_EXCEPTION;
    }
    return GJS_OK;
}

GjsStatus v8_object_get_property(GjsEngineContext* c, GjsValueHandle obj_h, const char* key, GjsValueHandle* out) {
    auto* ctx = v8ctx(c);
    if (!ctx || !key || !out) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Local<v8::Value> ov;
    GjsStatus st = lookup_handle(ctx, obj_h, &ov);
    if (st != GJS_OK) return st;
    if (!ov->IsObject()) return GJS_ERR_TYPE;
    v8::TryCatch tc(ctx->rt->isolate);
    v8::Local<v8::Value> res;
    if (!ov.As<v8::Object>()->Get(scope.local_ctx, cstr_to_v8(ctx->rt->isolate, key)).ToLocal(&res)) {
        if (tc.HasCaught()) capture_try_catch(ctx, scope.local_ctx, tc);
        return GJS_ERR_EXCEPTION;
    }
    *out = alloc_handle(ctx, res);
    return GJS_OK;
}

GjsStatus v8_object_set_property(GjsEngineContext* c, GjsValueHandle obj_h, const char* key, GjsValueHandle val_h) {
    auto* ctx = v8ctx(c);
    if (!ctx || !key) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Local<v8::Value> ov, vv;
    GjsStatus st = lookup_handle(ctx, obj_h, &ov);
    if (st != GJS_OK) return st;
    st = lookup_handle(ctx, val_h, &vv);
    if (st != GJS_OK) return st;
    if (!ov->IsObject()) return GJS_ERR_TYPE;
    v8::TryCatch tc(ctx->rt->isolate);
    if (ov.As<v8::Object>()->Set(scope.local_ctx, cstr_to_v8(ctx->rt->isolate, key), vv).IsNothing()) {
        if (tc.HasCaught()) capture_try_catch(ctx, scope.local_ctx, tc);
        return GJS_ERR_EXCEPTION;
    }
    return GJS_OK;
}

GjsStatus v8_object_has_property(GjsEngineContext* c, GjsValueHandle obj_h, const char* key, bool* out) {
    auto* ctx = v8ctx(c);
    if (!ctx || !key || !out) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Local<v8::Value> ov;
    GjsStatus st = lookup_handle(ctx, obj_h, &ov);
    if (st != GJS_OK) return st;
    if (!ov->IsObject()) return GJS_ERR_TYPE;
    v8::TryCatch tc(ctx->rt->isolate);
    v8::Maybe<bool> has = ov.As<v8::Object>()->Has(scope.local_ctx, cstr_to_v8(ctx->rt->isolate, key));
    if (has.IsNothing()) {
        if (tc.HasCaught()) capture_try_catch(ctx, scope.local_ctx, tc);
        return GJS_ERR_EXCEPTION;
    }
    *out = has.FromJust();
    return GJS_OK;
}

GjsStatus v8_object_define_accessor(GjsEngineContext* c, GjsValueHandle obj_h,
                                    const char* key, GjsNativeCallback getter,
                                    GjsNativeCallback setter, void* userdata,
                                    GjsFinalizerCallback userdata_finalizer) {
    auto* ctx = v8ctx(c);
    if (!ctx || !key || (!getter && !setter)) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Isolate* iso = ctx->rt->isolate;
    v8::Local<v8::Value> ov;
    GjsStatus st = lookup_handle(ctx, obj_h, &ov);
    if (st != GJS_OK) return st;
    if (!ov->IsObject()) return GJS_ERR_TYPE;

    v8::Local<v8::Function> getter_fn;
    v8::Local<v8::Function> setter_fn;
    bool finalizer_assigned = false;

    if (getter) {
        auto gbox = std::make_unique<CallbackBox>();
        gbox->ctx = ctx;
        gbox->cb = getter;
        gbox->userdata = userdata;
        gbox->userdata_finalizer = userdata_finalizer;
        finalizer_assigned = true;
        CallbackBox* raw = gbox.get();
        ctx->live_callbacks.push_back(std::move(gbox));
        v8::Local<v8::FunctionTemplate> ft = v8::FunctionTemplate::New(
            iso, native_fn_trampoline, v8::External::New(iso, raw));
        if (!ft->GetFunction(scope.local_ctx).ToLocal(&getter_fn)) return GJS_ERR_INTERNAL;
    }
    if (setter) {
        auto sbox = std::make_unique<CallbackBox>();
        sbox->ctx = ctx;
        sbox->cb = setter;
        sbox->userdata = userdata;
        sbox->userdata_finalizer = finalizer_assigned ? nullptr : userdata_finalizer;
        CallbackBox* raw = sbox.get();
        ctx->live_callbacks.push_back(std::move(sbox));
        v8::Local<v8::FunctionTemplate> ft = v8::FunctionTemplate::New(
            iso, native_fn_trampoline, v8::External::New(iso, raw));
        if (!ft->GetFunction(scope.local_ctx).ToLocal(&setter_fn)) return GJS_ERR_INTERNAL;
    }

    v8::Local<v8::Value> getter_val = getter_fn.IsEmpty()
        ? v8::Undefined(iso).As<v8::Value>()
        : getter_fn.As<v8::Value>();
    v8::Local<v8::Value> setter_val = setter_fn.IsEmpty()
        ? v8::Undefined(iso).As<v8::Value>()
        : setter_fn.As<v8::Value>();

    v8::PropertyDescriptor desc(getter_val, setter_val);
    desc.set_enumerable(true);
    desc.set_configurable(true);
    v8::TryCatch tc(iso);
    v8::Maybe<bool> ok = ov.As<v8::Object>()->DefineProperty(
        scope.local_ctx, cstr_to_v8(iso, key), desc);
    if (ok.IsNothing() || !ok.FromJust()) {
        if (tc.HasCaught()) capture_try_catch(ctx, scope.local_ctx, tc);
        return GJS_ERR_EXCEPTION;
    }
    return GJS_OK;
}

GjsStatus v8_object_get_own_keys(GjsEngineContext* c, GjsValueHandle obj_h, GjsValueHandle* out_array) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out_array) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Local<v8::Value> ov;
    GjsStatus st = lookup_handle(ctx, obj_h, &ov);
    if (st != GJS_OK) return st;
    if (!ov->IsObject()) return GJS_ERR_TYPE;
    v8::TryCatch tc(ctx->rt->isolate);
    v8::Local<v8::Array> keys;
    if (!ov.As<v8::Object>()->GetOwnPropertyNames(scope.local_ctx).ToLocal(&keys)) {
        if (tc.HasCaught()) capture_try_catch(ctx, scope.local_ctx, tc);
        return GJS_ERR_EXCEPTION;
    }
    *out_array = alloc_handle(ctx, keys);
    return GJS_OK;
}

GjsStatus v8_object_set_prototype(GjsEngineContext* c, GjsValueHandle obj_h, GjsValueHandle proto_h) {
    auto* ctx = v8ctx(c);
    if (!ctx) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Local<v8::Value> ov, pv;
    GjsStatus st = lookup_handle(ctx, obj_h, &ov);
    if (st != GJS_OK) return st;
    st = lookup_handle(ctx, proto_h, &pv);
    if (st != GJS_OK) return st;
    if (!ov->IsObject()) return GJS_ERR_TYPE;
#if V8_MAJOR_VERSION >= 14
    v8::Maybe<bool> ok = ov.As<v8::Object>()->SetPrototypeV2(scope.local_ctx, pv);
#else
    v8::Maybe<bool> ok = ov.As<v8::Object>()->SetPrototype(scope.local_ctx, pv);
#endif
    if (ok.IsNothing() || !ok.FromJust()) return GJS_ERR_INTERNAL;
    return GJS_OK;
}

GjsStatus v8_object_get_prototype(GjsEngineContext* c, GjsValueHandle obj_h, GjsValueHandle* out_proto) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out_proto) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Local<v8::Value> ov;
    GjsStatus st = lookup_handle(ctx, obj_h, &ov);
    if (st != GJS_OK) return st;
    if (!ov->IsObject()) return GJS_ERR_TYPE;
#if V8_MAJOR_VERSION >= 14
    *out_proto = alloc_handle(ctx, ov.As<v8::Object>()->GetPrototypeV2());
#else
    *out_proto = alloc_handle(ctx, ov.As<v8::Object>()->GetPrototype());
#endif
    return GJS_OK;
}

GjsStatus v8_value_make_function(GjsEngineContext* c, const char* name,
                                 GjsNativeCallback cb, void* userdata,
                                 GjsFinalizerCallback userdata_finalizer,
                                 GjsValueHandle* out) {
    auto* ctx = v8ctx(c);
    if (!ctx || !cb || !out) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Isolate* iso = ctx->rt->isolate;

    auto box = std::make_unique<CallbackBox>();
    box->ctx = ctx;
    box->cb = cb;
    box->userdata = userdata;
    box->userdata_finalizer = userdata_finalizer;
    CallbackBox* raw = box.get();
    ctx->live_callbacks.push_back(std::move(box));

    v8::Local<v8::FunctionTemplate> ft = v8::FunctionTemplate::New(
        iso, native_fn_trampoline, v8::External::New(iso, raw));
    ft->InstanceTemplate()->SetInternalFieldCount(2);
    if (name && name[0] != '\0') {
        ft->SetClassName(cstr_to_v8(iso, name));
    }
    v8::Local<v8::Function> fn;
    if (!ft->GetFunction(scope.local_ctx).ToLocal(&fn)) {
        return GJS_ERR_INTERNAL;
    }
    if (name && name[0] != '\0') {
        fn->SetName(cstr_to_v8(iso, name));
    }
    *out = alloc_handle(ctx, fn);
    return GJS_OK;
}

GjsStatus v8_value_call(GjsEngineContext* c, GjsValueHandle func_h, GjsValueHandle recv_h,
                        size_t argc, const GjsValueHandle* argv, GjsValueHandle* out_result) {
    auto* ctx = v8ctx(c);
    if (!ctx) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Isolate* iso = ctx->rt->isolate;

    v8::Local<v8::Value> fv;
    GjsStatus st = lookup_handle(ctx, func_h, &fv);
    if (st != GJS_OK) return st;
    if (!fv->IsFunction()) return GJS_ERR_TYPE;

    v8::Local<v8::Value> rv = v8::Undefined(iso);
    if (recv_h != GJS_VALUE_HANDLE_INVALID) {
        st = lookup_handle(ctx, recv_h, &rv);
        if (st != GJS_OK) return st;
    }

    std::vector<v8::Local<v8::Value>> args;
    args.reserve(argc);
    for (size_t i = 0; i < argc; ++i) {
        v8::Local<v8::Value> av;
        st = lookup_handle(ctx, argv[i], &av);
        if (st != GJS_OK) return st;
        args.push_back(av);
    }

    v8::TryCatch tc(iso);
    v8::Local<v8::Value> res;
    {
        DepthGuard jg(ctx->js_call_depth);
        if (!fv.As<v8::Function>()->Call(scope.local_ctx, rv, static_cast<int>(args.size()), args.data()).ToLocal(&res)) {
            if (tc.HasCaught()) capture_try_catch(ctx, scope.local_ctx, tc);
            return GJS_ERR_EXCEPTION;
        }
    }
    if (out_result) {
        *out_result = alloc_handle(ctx, res);
    }
    return GJS_OK;
}

GjsStatus v8_value_construct(GjsEngineContext* c, GjsValueHandle ctor_h,
                             size_t argc, const GjsValueHandle* argv,
                             GjsValueHandle* out_result) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out_result) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Isolate* iso = ctx->rt->isolate;

    v8::Local<v8::Value> fv;
    GjsStatus st = lookup_handle(ctx, ctor_h, &fv);
    if (st != GJS_OK) return st;
    if (!fv->IsFunction()) return GJS_ERR_TYPE;

    std::vector<v8::Local<v8::Value>> args;
    args.reserve(argc);
    for (size_t i = 0; i < argc; ++i) {
        v8::Local<v8::Value> av;
        st = lookup_handle(ctx, argv[i], &av);
        if (st != GJS_OK) return st;
        args.push_back(av);
    }

    v8::TryCatch tc(iso);
    v8::Local<v8::Object> res;
    {
        DepthGuard jg(ctx->js_call_depth);
        if (!fv.As<v8::Function>()->NewInstance(scope.local_ctx, static_cast<int>(args.size()), args.data()).ToLocal(&res)) {
            if (tc.HasCaught()) capture_try_catch(ctx, scope.local_ctx, tc);
            return GJS_ERR_EXCEPTION;
        }
    }
    *out_result = alloc_handle(ctx, res);
    return GJS_OK;
}

GjsStatus v8_eval_script(GjsEngineContext* c, const char* source, size_t len,
                         const char* filename, GjsValueHandle* out_result) {
    auto* ctx = v8ctx(c);
    if (!ctx || !source) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Isolate* iso = ctx->rt->isolate;

    v8::TryCatch tc(iso);
    const char* effective_fname = filename ? filename : "<eval>";
    v8::Local<v8::String> src = utf8_to_v8(iso, source, len);
    v8::Local<v8::String> fname = cstr_to_v8(iso, effective_fname);
    v8::ScriptOrigin origin = make_script_origin(iso, fname);

    bool is_internal = is_internal_runtime_script(filename) || inspector_in_internal_script(ctx);
    bool armed_start_bp = !is_internal && inspector_arm_start_breakpoint_if_needed(ctx, effective_fname);

    v8::Local<v8::Script> script;
    if (!v8::Script::Compile(scope.local_ctx, src, &origin).ToLocal(&script)) {
        if (armed_start_bp) inspector_clear_start_breakpoint_if_set(ctx);
        if (tc.HasCaught()) capture_try_catch(ctx, scope.local_ctx, tc);
        return GJS_ERR_EXCEPTION;
    }
    v8::Local<v8::Value> res;
    {
        DepthGuard jg(ctx->js_call_depth);
        InternalScriptPauseGuard pause_guard(ctx, is_internal);
        if (!script->Run(scope.local_ctx).ToLocal(&res)) {
            if (armed_start_bp) inspector_clear_start_breakpoint_if_set(ctx);
            if (tc.HasCaught()) capture_try_catch(ctx, scope.local_ctx, tc);
            return GJS_ERR_EXCEPTION;
        }
    }
    if (armed_start_bp) {
        inspector_clear_start_breakpoint_if_set(ctx);
    }
    if (ctx->js_call_depth == 0 && !ctx->draining_microtasks) {
        v8_drain_microtasks_internal(ctx, scope.local_ctx, /*flush_rejections=*/true);
    }
    if (out_result) {
        *out_result = alloc_handle(ctx, res);
    }
    return GJS_OK;
}

GjsStatus v8_set_module_resolver(GjsEngineContext* c, GjsModuleResolveCallback cb, void* userdata) {
    auto* ctx = v8ctx(c);
    if (!ctx) return GJS_ERR_INVALID_ARG;
    ctx->module_resolver = cb;
    ctx->module_resolver_userdata = userdata;
    return GJS_OK;
}

GjsStatus v8_eval_module(GjsEngineContext* c, const char* source, size_t len,
                         const char* specifier, GjsValueHandle* out_result) {
    auto* ctx = v8ctx(c);
    if (!ctx || !source || !specifier) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Isolate* iso = ctx->rt->isolate;

    v8::TryCatch tc(iso);
    std::string spec(specifier);
    v8::Local<v8::String> src_str = utf8_to_v8(iso, source, len);
    v8::Local<v8::String> name_str = utf8_to_v8(iso, spec.data(), spec.size());
    v8::ScriptOrigin origin = make_module_origin(iso, name_str);
    v8::ScriptCompiler::Source v8_src(src_str, origin);

    bool armed_start_bp = inspector_arm_start_breakpoint_if_needed(ctx, spec.c_str());
    v8::Local<v8::Module> mod;
    if (!v8::ScriptCompiler::CompileModule(iso, &v8_src).ToLocal(&mod)) {
        if (armed_start_bp) inspector_clear_start_breakpoint_if_set(ctx);
        if (tc.HasCaught()) capture_try_catch(ctx, scope.local_ctx, tc);
        return GJS_ERR_EXCEPTION;
    }
    ctx->modules_by_spec[spec].Reset(iso, mod);
    ctx->spec_by_mod_hash[mod->GetIdentityHash()] = spec;

    if (mod->InstantiateModule(scope.local_ctx, v8_resolve_module_cb).IsNothing()) {
        if (armed_start_bp) inspector_clear_start_breakpoint_if_set(ctx);
        if (tc.HasCaught()) capture_try_catch(ctx, scope.local_ctx, tc);
        return GJS_ERR_EXCEPTION;
    }

    v8::Local<v8::Value> eval_res;
    {
        DepthGuard jg(ctx->js_call_depth);
        if (!mod->Evaluate(scope.local_ctx).ToLocal(&eval_res)) {
            if (armed_start_bp) inspector_clear_start_breakpoint_if_set(ctx);
            if (tc.HasCaught()) capture_try_catch(ctx, scope.local_ctx, tc);
            return GJS_ERR_EXCEPTION;
        }
    }
    if (eval_res->IsPromise()) {
        ctx->module_eval_promises[mod->GetIdentityHash()].Reset(iso, eval_res.As<v8::Promise>());
    }

    bool should_drain = (ctx->js_call_depth == 0 && !ctx->draining_microtasks);
    if (should_drain) {
        v8_drain_microtasks_internal(ctx, scope.local_ctx, /*flush_rejections=*/false);
    }
    if (armed_start_bp) {
        inspector_clear_start_breakpoint_if_set(ctx);
    }

    if (eval_res->IsPromise()) {
        v8::Local<v8::Promise> p = eval_res.As<v8::Promise>();
        if (p->State() == v8::Promise::kRejected) {
            p->MarkAsHandled();
            v8_remove_pending_rejection(ctx, p);
            record_exception_from_value(ctx, scope.local_ctx, p->Result(), v8::Local<v8::Message>());
            if (should_drain) {
                v8_flush_unhandled_rejections(ctx, scope.local_ctx);
            }
            return GJS_ERR_EXCEPTION;
        }
        if (should_drain) {
            v8_flush_unhandled_rejections(ctx, scope.local_ctx);
        }
        if (out_result) {
            *out_result = alloc_handle(ctx, p->State() == v8::Promise::kFulfilled ? p->Result() : eval_res);
        }
    } else {
        if (should_drain) {
            v8_flush_unhandled_rejections(ctx, scope.local_ctx);
        }
        if (out_result) {
            *out_result = alloc_handle(ctx, eval_res);
        }
    }
    return GJS_OK;
}

bool v8_has_exception(GjsEngineContext* c) {
    auto* ctx = v8ctx(c);
    return ctx && ctx->last_exception.present;
}

GjsStatus v8_take_exception(GjsEngineContext* c, GjsExceptionInfo* out_exc) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out_exc) return GJS_ERR_INVALID_ARG;
    if (!ctx->last_exception.present) return GJS_ERR_INVALID_ARG;
    out_exc->message = make_owned_string(ctx->last_exception.message);
    out_exc->stack = make_owned_string(ctx->last_exception.stack);
    out_exc->filename = make_owned_string(ctx->last_exception.filename);
    out_exc->line = ctx->last_exception.line;
    out_exc->column = ctx->last_exception.column;
    ctx->last_exception = StoredException{};
    return GJS_OK;
}

void v8_throw_error(GjsEngineContext* c, GjsErrorKind kind, const char* message) {
    auto* ctx = v8ctx(c);
    if (!ctx) return;
    ctx->pending_throw.active = true;
    ctx->pending_throw.kind = kind;
    ctx->pending_throw.message = message ? message : "";
    ctx->last_exception = StoredException{};
    ctx->last_exception.present = true;
    ctx->last_exception.message = ctx->pending_throw.message;
}

struct PromiseResolverPair {
    v8::Global<v8::Promise::Resolver> resolver;
    V8Context* ctx = nullptr;
};

void promise_resolve_cb(const v8::FunctionCallbackInfo<v8::Value>& info) {
    auto* pair = static_cast<PromiseResolverPair*>(info.Data().As<v8::External>()->Value());
    if (!pair || !pair->ctx) return;
    v8::Isolate* iso = info.GetIsolate();
    v8::Local<v8::Context> lctx = iso->GetCurrentContext();
    v8::Local<v8::Value> arg = info.Length() > 0 ? info[0] : v8::Undefined(iso).As<v8::Value>();
    bool ok = pair->resolver.Get(iso)->Resolve(lctx, arg).FromMaybe(false);
    (void)ok;
}

void promise_reject_cb(const v8::FunctionCallbackInfo<v8::Value>& info) {
    auto* pair = static_cast<PromiseResolverPair*>(info.Data().As<v8::External>()->Value());
    if (!pair || !pair->ctx) return;
    v8::Isolate* iso = info.GetIsolate();
    v8::Local<v8::Context> lctx = iso->GetCurrentContext();
    v8::Local<v8::Value> arg = info.Length() > 0 ? info[0] : v8::Undefined(iso).As<v8::Value>();
    bool ok = pair->resolver.Get(iso)->Reject(lctx, arg).FromMaybe(false);
    (void)ok;
}

void delete_resolver_pair(void* ptr, void*) {
    auto* pair = static_cast<PromiseResolverPair*>(ptr);
    if (pair) {
        pair->resolver.Reset();
        delete pair;
    }
}

GjsStatus v8_promise_new(GjsEngineContext* c, GjsValueHandle* out_promise,
                         GjsValueHandle* out_resolve, GjsValueHandle* out_reject) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out_promise || !out_resolve || !out_reject) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Isolate* iso = ctx->rt->isolate;

    v8::Local<v8::Promise::Resolver> resolver;
    if (!v8::Promise::Resolver::New(scope.local_ctx).ToLocal(&resolver)) {
        return GJS_ERR_INTERNAL;
    }

    auto* pair = new PromiseResolverPair();
    pair->ctx = ctx;
    pair->resolver.Reset(iso, resolver);

    /* Track cleanup on context destroy */
    auto cleanup_box = std::make_unique<CallbackBox>();
    cleanup_box->ctx = ctx;
    cleanup_box->userdata = pair;
    cleanup_box->userdata_finalizer = delete_resolver_pair;
    ctx->live_callbacks.push_back(std::move(cleanup_box));

    v8::Local<v8::External> ext = v8::External::New(iso, pair);
    v8::Local<v8::Function> res_fn, rej_fn;
    if (!v8::Function::New(scope.local_ctx, promise_resolve_cb, ext).ToLocal(&res_fn)) {
        return GJS_ERR_INTERNAL;
    }
    if (!v8::Function::New(scope.local_ctx, promise_reject_cb, ext).ToLocal(&rej_fn)) {
        return GJS_ERR_INTERNAL;
    }

    *out_promise = alloc_handle(ctx, resolver->GetPromise());
    *out_resolve = alloc_handle(ctx, res_fn);
    *out_reject = alloc_handle(ctx, rej_fn);
    return GJS_OK;
}

GjsStatus v8_drain_microtasks(GjsEngineContext* c) {
    auto* ctx = v8ctx(c);
    if (!ctx || !ctx->rt || !ctx->rt->isolate) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8_drain_microtasks_internal(ctx, scope.local_ctx, /*flush_rejections=*/true);
    return GJS_OK;
}

GjsStatus v8_context_set_unhandled_rejection_callback(
    GjsEngineContext* c,
    GjsUnhandledRejectionCallback cb,
    void* userdata) {
    auto* ctx = v8ctx(c);
    if (!ctx) return GJS_ERR_INVALID_ARG;
    ctx->unhandled_rejection_cb = cb;
    ctx->unhandled_rejection_userdata = userdata;
    return GJS_OK;
}

/* ---------------- ABI v2: Uint8Array, instanceof, Profiler & Debugger ---------------- */

void v8_free_bytes(GjsOwnedBytes bytes) {
    if (bytes.data) {
        std::free(bytes.data);
    }
}

GjsStatus v8_value_make_uint8_array(GjsEngineContext* c, const uint8_t* bytes,
                                    size_t len, GjsValueHandle* out) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out || (len > 0 && !bytes)) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Isolate* iso = ctx->rt->isolate;
    v8::Local<v8::ArrayBuffer> ab = v8::ArrayBuffer::New(iso, len);
    if (len > 0 && bytes) {
        auto bs = ab->GetBackingStore();
        if (!bs || !bs->Data()) return GJS_ERR_INTERNAL;
        std::memcpy(bs->Data(), bytes, len);
    }
    v8::Local<v8::Uint8Array> u8 = v8::Uint8Array::New(ab, 0, len);
    *out = alloc_handle(ctx, u8);
    return *out != GJS_VALUE_HANDLE_INVALID ? GJS_OK : GJS_ERR_INTERNAL;
}

GjsStatus v8_value_get_uint8_array(GjsEngineContext* c, GjsValueHandle h,
                                   GjsOwnedBytes* out_buf) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out_buf) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Local<v8::Value> v;
    GjsStatus st = lookup_handle(ctx, h, &v);
    if (st != GJS_OK) return st;
    if (!v->IsUint8Array()) return GJS_ERR_TYPE;
    v8::Local<v8::Uint8Array> u8 = v.As<v8::Uint8Array>();
    size_t len = u8->ByteLength();
    if (len == 0) {
        out_buf->data = nullptr;
        out_buf->len = 0;
        return GJS_OK;
    }
    auto* buf = static_cast<uint8_t*>(std::malloc(len));
    if (!buf) return GJS_ERR_INTERNAL;
    size_t copied = u8->CopyContents(buf, len);
    out_buf->data = buf;
    out_buf->len = copied;
    return GJS_OK;
}

GjsStatus v8_value_instanceof(GjsEngineContext* c, GjsValueHandle obj_h,
                              GjsValueHandle ctor_h, bool* out_bool) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out_bool) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Local<v8::Value> ov, cv;
    GjsStatus st = lookup_handle(ctx, obj_h, &ov);
    if (st != GJS_OK) return st;
    st = lookup_handle(ctx, ctor_h, &cv);
    if (st != GJS_OK) return st;
    if (!cv->IsObject()) return GJS_ERR_TYPE;
    v8::TryCatch tc(ctx->rt->isolate);
    v8::Maybe<bool> res = ov->InstanceOf(scope.local_ctx, cv.As<v8::Object>());
    if (res.IsNothing()) {
        if (tc.HasCaught()) capture_try_catch(ctx, scope.local_ctx, tc);
        return GJS_ERR_EXCEPTION;
    }
    *out_bool = res.FromJust();
    return GJS_OK;
}

void collect_v8_profile_nodes(const v8::CpuProfileNode* node,
                              std::vector<const v8::CpuProfileNode*>& out) {
    if (!node) return;
    out.push_back(node);
    int n = node->GetChildrenCount();
    for (int i = 0; i < n; ++i) {
        collect_v8_profile_nodes(node->GetChild(i), out);
    }
}

GjsStatus v8_profiler_start(GjsEngineRuntime* r, const char* title) {
    auto* rt = v8rt(r);
    if (!rt || !rt->isolate) return GJS_ERR_INVALID_ARG;
    if (rt->profiling_active) return GJS_ERR_INVALID_ARG;
    v8::Locker locker(rt->isolate);
    v8::Isolate::Scope iso_scope(rt->isolate);
    v8::HandleScope hs(rt->isolate);

    if (!rt->cpu_profiler) {
        rt->cpu_profiler = v8::CpuProfiler::New(rt->isolate);
        if (!rt->cpu_profiler) return GJS_ERR_INTERNAL;
    }
    rt->cpu_profiler->SetSamplingInterval(100);
    std::string t = (title && title[0] != '\0') ? std::string(title) : std::string("gjs-v8-profile");
    v8::Local<v8::String> v8_title = utf8_to_v8(rt->isolate, t.data(), t.size());
    v8::CpuProfilingStatus status = rt->cpu_profiler->StartProfiling(v8_title, /*record_samples=*/true);
    if (status != v8::CpuProfilingStatus::kStarted) {
        return GJS_ERR_INTERNAL;
    }
    rt->profiling_active = true;
    rt->active_profile_title = std::move(t);
    return GJS_OK;
}

GjsStatus v8_profiler_stop(GjsEngineRuntime* r, GjsOwnedString* out_json) {
    auto* rt = v8rt(r);
    if (!rt || !rt->isolate || !out_json) return GJS_ERR_INVALID_ARG;
    if (!rt->profiling_active || !rt->cpu_profiler) return GJS_ERR_INVALID_ARG;
    v8::Locker locker(rt->isolate);
    v8::Isolate::Scope iso_scope(rt->isolate);
    v8::HandleScope hs(rt->isolate);

    v8::Local<v8::String> v8_title = utf8_to_v8(
        rt->isolate, rt->active_profile_title.data(), rt->active_profile_title.size());
    v8::CpuProfile* profile = rt->cpu_profiler->StopProfiling(v8_title);
    rt->profiling_active = false;
    if (!profile) return GJS_ERR_INTERNAL;

    std::vector<const v8::CpuProfileNode*> nodes;
    collect_v8_profile_nodes(profile->GetTopDownRoot(), nodes);

    int64_t start_us = profile->GetStartTime();
    int64_t end_us = profile->GetEndTime();
    int sample_count = profile->GetSamplesCount();

    std::ostringstream os;
    os << "{\"title\":" << json_escape(rt->active_profile_title)
       << ",\"engine\":\"v8\""
       << ",\"startTime\":" << start_us
       << ",\"endTime\":" << end_us
       << ",\"nodes\":[";

    for (size_t i = 0; i < nodes.size(); ++i) {
        const v8::CpuProfileNode* n = nodes[i];
        if (i > 0) os << ',';
        const char* fn = n->GetFunctionNameStr();
        const char* url = n->GetScriptResourceNameStr();
        int line = n->GetLineNumber();
        int col = n->GetColumnNumber();
        int json_line = (line == v8::CpuProfileNode::kNoLineNumberInfo) ? -1 : (line - 1);
        int json_col = (col == v8::CpuProfileNode::kNoColumnNumberInfo) ? -1 : (col - 1);
        os << "{\"id\":" << n->GetNodeId()
           << ",\"callFrame\":{\"functionName\":" << json_escape(fn ? fn : "")
           << ",\"scriptId\":\"" << n->GetScriptId() << "\""
           << ",\"url\":" << json_escape(url ? url : "")
           << ",\"lineNumber\":" << json_line
           << ",\"columnNumber\":" << json_col << "}"
           << ",\"hitCount\":" << n->GetHitCount();
        int child_count = n->GetChildrenCount();
        if (child_count > 0) {
            os << ",\"children\":[";
            for (int c = 0; c < child_count; ++c) {
                if (c > 0) os << ',';
                os << n->GetChild(c)->GetNodeId();
            }
            os << ']';
        }
        os << '}';
    }
    os << "],\"samples\":[";
    for (int i = 0; i < sample_count; ++i) {
        if (i > 0) os << ',';
        const v8::CpuProfileNode* sn = profile->GetSample(i);
        os << (sn ? sn->GetNodeId() : 0u);
    }
    os << "],\"timeDeltas\":[";
    int64_t prev_ts = start_us;
    for (int i = 0; i < sample_count; ++i) {
        if (i > 0) os << ',';
        int64_t ts = profile->GetSampleTimestamp(i);
        int64_t delta = ts >= prev_ts ? (ts - prev_ts) : 0;
        os << delta;
        prev_ts = ts;
    }
    os << "]}";

    profile->Delete();
    *out_json = make_owned_string(os.str());
    return GJS_OK;
}

std::string v8_value_type_name(v8::Local<v8::Value> v) {
    if (v->IsUndefined()) return "undefined";
    if (v->IsNull()) return "null";
    if (v->IsBoolean()) return "boolean";
    if (v->IsNumber()) return "number";
    if (v->IsString()) return "string";
    if (v->IsUint8Array()) return "uint8array";
    if (v->IsArray()) return "array";
    if (v->IsFunction()) return "function";
    if (v->IsPromise()) return "promise";
    if (v->IsNativeError()) return "error";
    if (v->IsObject()) return "object";
    return "unknown";
}

GjsStatus v8_debugger_eval_inspect(GjsEngineContext* c, const char* expr, size_t len,
                                   GjsOwnedString* out_json) {
    auto* ctx = v8ctx(c);
    if (!ctx || !expr || !out_json) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Isolate* iso = ctx->rt->isolate;
    v8::TryCatch tc(iso);

    v8::Local<v8::String> src = utf8_to_v8(iso, expr, len);
    v8::Local<v8::String> fname = cstr_to_v8(iso, "<debugger-inspect>");
    v8::ScriptOrigin origin = make_script_origin(iso, fname);
    v8::Local<v8::Script> script;
    if (!v8::Script::Compile(scope.local_ctx, src, &origin).ToLocal(&script)) {
        if (tc.HasCaught()) capture_try_catch(ctx, scope.local_ctx, tc);
        return GJS_ERR_EXCEPTION;
    }
    v8::Local<v8::Value> val;
    {
        DepthGuard jg(ctx->js_call_depth);
        if (!script->Run(scope.local_ctx).ToLocal(&val)) {
            if (tc.HasCaught()) capture_try_catch(ctx, scope.local_ctx, tc);
            return GJS_ERR_EXCEPTION;
        }
    }
    if (ctx->js_call_depth == 0 && !ctx->draining_microtasks) {
        v8_drain_microtasks_internal(ctx, scope.local_ctx, /*flush_rejections=*/true);
    }

    std::string type_str = v8_value_type_name(val);
    std::string class_name;
    std::string desc;
    if (val->IsUndefined()) {
        desc = "undefined";
    } else if (val->IsNull()) {
        desc = "null";
    } else {
        v8::TryCatch desc_tc(iso);
        v8::Local<v8::String> s;
        if (val->ToString(scope.local_ctx).ToLocal(&s)) {
            desc = v8_str_to_utf8(iso, s);
        }
    }

    std::string json_val;
    bool has_json_val = false;
    {
        v8::TryCatch json_tc(iso);
        v8::Local<v8::String> jstr;
        if (!val->IsUndefined() && !val->IsFunction() &&
            v8::JSON::Stringify(scope.local_ctx, val).ToLocal(&jstr)) {
            json_val = v8_str_to_utf8(iso, jstr);
            has_json_val = !json_val.empty();
        }
    }

    std::ostringstream os;
    os << "{\"type\":" << json_escape(type_str);
    if (val->IsObject()) {
        v8::Local<v8::Object> obj = val.As<v8::Object>();
        class_name = v8_str_to_utf8(iso, obj->GetConstructorName());
        if (!class_name.empty()) {
            os << ",\"className\":" << json_escape(class_name);
        }
    }
    os << ",\"description\":" << json_escape(desc);
    if (has_json_val) {
        os << ",\"value\":" << json_val;
    }
    if (val->IsObject()) {
        v8::Local<v8::Object> obj = val.As<v8::Object>();
        v8::TryCatch prop_tc(iso);
        v8::Local<v8::Array> keys;
        os << ",\"preview\":{\"properties\":[";
        if (obj->GetOwnPropertyNames(scope.local_ctx).ToLocal(&keys)) {
            uint32_t limit = keys->Length() < 32u ? keys->Length() : 32u;
            bool first = true;
            for (uint32_t i = 0; i < limit; ++i) {
                v8::Local<v8::Value> k, pv;
                if (!keys->Get(scope.local_ctx, i).ToLocal(&k)) continue;
                if (!obj->Get(scope.local_ctx, k).ToLocal(&pv)) continue;
                if (!first) os << ',';
                first = false;
                std::string kstr = v8_str_to_utf8(iso, k);
                std::string ptype = v8_value_type_name(pv);
                std::string pdesc = pv->IsUndefined() ? "undefined"
                                  : pv->IsNull()      ? "null"
                                                      : v8_str_to_utf8(iso, pv);
                os << "{\"name\":" << json_escape(kstr)
                   << ",\"type\":" << json_escape(ptype)
                   << ",\"value\":" << json_escape(pdesc) << '}';
            }
        }
        os << "]}";
    }
    os << '}';
    *out_json = make_owned_string(os.str());
    return GJS_OK;
}

GjsStatus v8_debugger_get_stack(GjsEngineContext* c, GjsOwnedString* out_json) {
    auto* ctx = v8ctx(c);
    if (!ctx || !out_json) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Isolate* iso = ctx->rt->isolate;
    v8::Local<v8::StackTrace> st = v8::StackTrace::CurrentStackTrace(
        iso, 64, v8::StackTrace::kDetailed);

    std::ostringstream os;
    os << "{\"engine\":\"v8\",\"frames\":[";
    if (!st.IsEmpty()) {
        int count = st->GetFrameCount();
        for (int i = 0; i < count; ++i) {
            v8::Local<v8::StackFrame> frame = st->GetFrame(iso, static_cast<uint32_t>(i));
            if (i > 0) os << ',';
            std::string fn = v8_str_to_utf8(iso, frame->GetFunctionName());
            std::string url = v8_str_to_utf8(iso, frame->GetScriptNameOrSourceURL());
            os << "{\"functionName\":" << json_escape(fn)
               << ",\"url\":" << json_escape(url)
               << ",\"lineNumber\":" << frame->GetLineNumber()
               << ",\"columnNumber\":" << frame->GetColumn()
               << ",\"scriptId\":" << frame->GetScriptId()
               << ",\"isEval\":" << (frame->IsEval() ? "true" : "false")
               << ",\"isConstructor\":" << (frame->IsConstructor() ? "true" : "false")
               << '}';
        }
    }
    os << "]}";
    *out_json = make_owned_string(os.str());
    return GJS_OK;
}

/* ---------------- ABI v3: V8 Fast API, Zero-Handle Accessors & CDP Inspector ---------------- */

#if GJS_V8_HAS_FAST_API
constexpr size_t kMaxFastI64Slots = 64;
std::atomic<GjsFastI64Fn0> g_fast_i64_slots[kMaxFastI64Slots]{};
std::mutex g_fast_i64_mutex;
size_t g_fast_i64_count = 0;

#if V8_MAJOR_VERSION >= 13
template <size_t Slot>
double v8_fast_i64_slot_trampoline(v8::Local<v8::Value> /*receiver*/) {
#else
template <size_t Slot>
double v8_fast_i64_slot_trampoline(v8::Local<v8::Object> /*receiver*/) {
#endif
    GjsFastI64Fn0 fn = g_fast_i64_slots[Slot].load(std::memory_order_relaxed);
    return fn ? static_cast<double>(fn()) : 0.0;
}

template <size_t... Is>
const v8::CFunction* get_fast_i64_cfunc_table(std::index_sequence<Is...>) {
    static const v8::CFunction table[kMaxFastI64Slots] = {
        v8::CFunction::Make(&v8_fast_i64_slot_trampoline<Is>)...
    };
    return table;
}

const v8::CFunction* alloc_fast_i64_cfunc(GjsFastI64Fn0 fn) {
    std::lock_guard<std::mutex> lock(g_fast_i64_mutex);
    for (size_t i = 0; i < g_fast_i64_count; ++i) {
        if (g_fast_i64_slots[i].load(std::memory_order_relaxed) == fn) {
            static const v8::CFunction* table =
                get_fast_i64_cfunc_table(std::make_index_sequence<kMaxFastI64Slots>{});
            return &table[i];
        }
    }
    if (g_fast_i64_count >= kMaxFastI64Slots) {
        return nullptr;
    }
    size_t slot = g_fast_i64_count++;
    g_fast_i64_slots[slot].store(fn, std::memory_order_release);
    static const v8::CFunction* table =
        get_fast_i64_cfunc_table(std::make_index_sequence<kMaxFastI64Slots>{});
    return &table[slot];
}
#endif

void v8_slow_i64_0_trampoline(const v8::FunctionCallbackInfo<v8::Value>& info) {
    if (!info.Data()->IsExternal()) return;
    auto* box = static_cast<FastI64Box*>(info.Data().As<v8::External>()->Value());
    if (!box || !box->fn) return;
    info.GetReturnValue().Set(static_cast<double>(box->fn()));
}

GjsStatus v8_value_make_fast_i64_0(GjsEngineContext* c, const char* name,
                                   GjsFastI64Fn0 fn, GjsValueHandle* out) {
    auto* ctx = v8ctx(c);
    if (!ctx || !fn || !out) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Isolate* iso = ctx->rt->isolate;

    auto box = std::make_unique<FastI64Box>();
    box->fn = fn;
    FastI64Box* raw_box = box.get();
    ctx->live_fast_i64.push_back(std::move(box));

#if GJS_V8_HAS_FAST_API
    const v8::CFunction* c_fn = alloc_fast_i64_cfunc(fn);
    v8::Local<v8::FunctionTemplate> ft = v8::FunctionTemplate::New(
        iso,
        v8_slow_i64_0_trampoline,
        v8::External::New(iso, raw_box),
        v8::Local<v8::Signature>(),
        0,
        v8::ConstructorBehavior::kThrow,
        v8::SideEffectType::kHasSideEffect,
        c_fn);
#else
    v8::Local<v8::FunctionTemplate> ft = v8::FunctionTemplate::New(
        iso,
        v8_slow_i64_0_trampoline,
        v8::External::New(iso, raw_box),
        v8::Local<v8::Signature>(),
        0,
        v8::ConstructorBehavior::kThrow,
        v8::SideEffectType::kHasSideEffect);
#endif
    if (name && name[0] != '\0') {
        ft->SetClassName(cstr_to_v8(iso, name));
    }
    v8::Local<v8::Function> js_fn;
    if (!ft->GetFunction(scope.local_ctx).ToLocal(&js_fn)) {
        return GJS_ERR_INTERNAL;
    }
    if (name && name[0] != '\0') {
        js_fn->SetName(cstr_to_v8(iso, name));
    }
    *out = alloc_handle(ctx, js_fn);
    return *out != GJS_VALUE_HANDLE_INVALID ? GJS_OK : GJS_ERR_INTERNAL;
}

inline bool extract_v8_native_ptr_fast(V8Context* ctx, v8::Isolate* iso,
                                       v8::Local<v8::Context> lctx,
                                       v8::Local<v8::Value> recv,
                                       uint64_t expected_class_tag,
                                       void** out_ptr) {
    if (recv.IsEmpty() || !recv->IsObject()) return false;
    v8::Local<v8::Object> obj = recv.As<v8::Object>();
    NativeBox* box = nullptr;
    if (v8_obj_has_native_box_slot(obj)) {
        box = static_cast<NativeBox*>(v8_obj_get_native_box_raw(obj));
    } else {
        v8::Local<v8::Private> key = ctx->native_private_key.Get(iso);
        v8::Local<v8::Value> existing;
        if (obj->GetPrivate(lctx, key).ToLocal(&existing) && existing->IsExternal()) {
            box = static_cast<NativeBox*>(existing.As<v8::External>()->Value());
        }
    }
    if (!box || box->finalized || box->class_tag != expected_class_tag) {
        return false;
    }
    *out_ptr = box->native_ptr;
    return true;
}

void v8_fast_bool_get_trampoline(const v8::FunctionCallbackInfo<v8::Value>& info) {
    v8::Isolate* iso = info.GetIsolate();
    if (!info.Data()->IsExternal()) return;
    auto* box = static_cast<FastAccessorBox*>(info.Data().As<v8::External>()->Value());
    if (!box || !box->ctx || !box->bool_getter) return;
    void* native_ptr = nullptr;
    if (!extract_v8_native_ptr_fast(box->ctx, iso, iso->GetCurrentContext(),
                                    info.This(), box->class_tag, &native_ptr)) {
        iso->ThrowException(make_v8_error(iso, GJS_ERROR_TYPE,
                                          "Incompatible receiver for fast bool getter"));
        return;
    }
    info.GetReturnValue().Set(box->bool_getter(native_ptr, box->userdata));
}

void v8_fast_bool_set_trampoline(const v8::FunctionCallbackInfo<v8::Value>& info) {
    v8::Isolate* iso = info.GetIsolate();
    if (!info.Data()->IsExternal()) return;
    auto* box = static_cast<FastAccessorBox*>(info.Data().As<v8::External>()->Value());
    if (!box || !box->ctx || !box->bool_setter) return;
    void* native_ptr = nullptr;
    if (!extract_v8_native_ptr_fast(box->ctx, iso, iso->GetCurrentContext(),
                                    info.This(), box->class_tag, &native_ptr)) {
        iso->ThrowException(make_v8_error(iso, GJS_ERROR_TYPE,
                                          "Incompatible receiver for fast bool setter"));
        return;
    }
    bool v = info.Length() > 0 ? info[0]->BooleanValue(iso) : false;
    box->bool_setter(native_ptr, v, box->userdata);
}

void v8_fast_i32_get_trampoline(const v8::FunctionCallbackInfo<v8::Value>& info) {
    v8::Isolate* iso = info.GetIsolate();
    if (!info.Data()->IsExternal()) return;
    auto* box = static_cast<FastAccessorBox*>(info.Data().As<v8::External>()->Value());
    if (!box || !box->ctx || !box->i32_getter) return;
    void* native_ptr = nullptr;
    if (!extract_v8_native_ptr_fast(box->ctx, iso, iso->GetCurrentContext(),
                                    info.This(), box->class_tag, &native_ptr)) {
        iso->ThrowException(make_v8_error(iso, GJS_ERROR_TYPE,
                                          "Incompatible receiver for fast i32 getter"));
        return;
    }
    info.GetReturnValue().Set(box->i32_getter(native_ptr, box->userdata));
}

void v8_fast_i32_set_trampoline(const v8::FunctionCallbackInfo<v8::Value>& info) {
    v8::Isolate* iso = info.GetIsolate();
    if (!info.Data()->IsExternal()) return;
    auto* box = static_cast<FastAccessorBox*>(info.Data().As<v8::External>()->Value());
    if (!box || !box->ctx || !box->i32_setter) return;
    v8::Local<v8::Context> lctx = iso->GetCurrentContext();
    void* native_ptr = nullptr;
    if (!extract_v8_native_ptr_fast(box->ctx, iso, lctx,
                                    info.This(), box->class_tag, &native_ptr)) {
        iso->ThrowException(make_v8_error(iso, GJS_ERROR_TYPE,
                                          "Incompatible receiver for fast i32 setter"));
        return;
    }
    int32_t v = 0;
    if (info.Length() > 0 && !info[0]->Int32Value(lctx).To(&v)) {
        return;
    }
    box->i32_setter(native_ptr, v, box->userdata);
}

void v8_fast_f64_get_trampoline(const v8::FunctionCallbackInfo<v8::Value>& info) {
    v8::Isolate* iso = info.GetIsolate();
    if (!info.Data()->IsExternal()) return;
    auto* box = static_cast<FastAccessorBox*>(info.Data().As<v8::External>()->Value());
    if (!box || !box->ctx || !box->f64_getter) return;
    void* native_ptr = nullptr;
    if (!extract_v8_native_ptr_fast(box->ctx, iso, iso->GetCurrentContext(),
                                    info.This(), box->class_tag, &native_ptr)) {
        iso->ThrowException(make_v8_error(iso, GJS_ERROR_TYPE,
                                          "Incompatible receiver for fast f64 getter"));
        return;
    }
    info.GetReturnValue().Set(box->f64_getter(native_ptr, box->userdata));
}

void v8_fast_f64_set_trampoline(const v8::FunctionCallbackInfo<v8::Value>& info) {
    v8::Isolate* iso = info.GetIsolate();
    if (!info.Data()->IsExternal()) return;
    auto* box = static_cast<FastAccessorBox*>(info.Data().As<v8::External>()->Value());
    if (!box || !box->ctx || !box->f64_setter) return;
    v8::Local<v8::Context> lctx = iso->GetCurrentContext();
    void* native_ptr = nullptr;
    if (!extract_v8_native_ptr_fast(box->ctx, iso, lctx,
                                    info.This(), box->class_tag, &native_ptr)) {
        iso->ThrowException(make_v8_error(iso, GJS_ERROR_TYPE,
                                          "Incompatible receiver for fast f64 setter"));
        return;
    }
    double v = 0.0;
    if (info.Length() > 0 && !info[0]->NumberValue(lctx).To(&v)) {
        return;
    }
    box->f64_setter(native_ptr, v, box->userdata);
}

GjsStatus define_v8_fast_accessor_common(V8Context* ctx, GjsValueHandle obj_h,
                                         const char* key,
                                         std::unique_ptr<FastAccessorBox> box,
                                         v8::FunctionCallback get_cb,
                                         v8::FunctionCallback set_cb) {
    V8Scope scope(ctx);
    v8::Isolate* iso = ctx->rt->isolate;
    v8::Local<v8::Value> ov;
    GjsStatus st = lookup_handle(ctx, obj_h, &ov);
    if (st != GJS_OK) return st;
    if (!ov->IsObject()) return GJS_ERR_TYPE;

    FastAccessorBox* raw = box.get();

    v8::Local<v8::External> data = v8::External::New(iso, raw);
    v8::Local<v8::Value> getter_val = v8::Undefined(iso);
    v8::Local<v8::Value> setter_val = v8::Undefined(iso);

    if (get_cb) {
        v8::Local<v8::FunctionTemplate> ft = v8::FunctionTemplate::New(
            iso, get_cb, data, v8::Local<v8::Signature>(), 0, v8::ConstructorBehavior::kThrow);
        v8::Local<v8::Function> fn;
        if (!ft->GetFunction(scope.local_ctx).ToLocal(&fn)) return GJS_ERR_INTERNAL;
        getter_val = fn;
    }
    if (set_cb) {
        v8::Local<v8::FunctionTemplate> ft = v8::FunctionTemplate::New(
            iso, set_cb, data, v8::Local<v8::Signature>(), 1, v8::ConstructorBehavior::kThrow);
        v8::Local<v8::Function> fn;
        if (!ft->GetFunction(scope.local_ctx).ToLocal(&fn)) return GJS_ERR_INTERNAL;
        setter_val = fn;
    }

    v8::PropertyDescriptor desc(getter_val, setter_val);
    desc.set_enumerable(true);
    desc.set_configurable(true);
    v8::TryCatch tc(iso);
    v8::Maybe<bool> ok = ov.As<v8::Object>()->DefineProperty(
        scope.local_ctx, cstr_to_v8(iso, key), desc);
    if (ok.IsNothing() || !ok.FromJust()) {
        if (tc.HasCaught()) capture_try_catch(ctx, scope.local_ctx, tc);
        return GJS_ERR_EXCEPTION;
    }
    ctx->live_fast_accessors.push_back(std::move(box));
    return GJS_OK;
}

GjsStatus v8_object_define_fast_bool_accessor(GjsEngineContext* c, GjsValueHandle obj_h,
                                              const char* key, uint64_t class_tag,
                                              GjsFastBoolGetter getter,
                                              GjsFastBoolSetter setter,
                                              void* userdata,
                                              GjsFinalizerCallback userdata_finalizer) {
    auto* ctx = v8ctx(c);
    if (!ctx || !key || (!getter && !setter)) return GJS_ERR_INVALID_ARG;
    auto box = std::make_unique<FastAccessorBox>();
    box->ctx = ctx;
    box->class_tag = class_tag;
    box->bool_getter = getter;
    box->bool_setter = setter;
    box->userdata = userdata;
    box->userdata_finalizer = userdata_finalizer;
    return define_v8_fast_accessor_common(
        ctx, obj_h, key, std::move(box),
        getter ? v8_fast_bool_get_trampoline : nullptr,
        setter ? v8_fast_bool_set_trampoline : nullptr);
}

GjsStatus v8_object_define_fast_i32_accessor(GjsEngineContext* c, GjsValueHandle obj_h,
                                             const char* key, uint64_t class_tag,
                                             GjsFastI32Getter getter,
                                             GjsFastI32Setter setter,
                                             void* userdata,
                                             GjsFinalizerCallback userdata_finalizer) {
    auto* ctx = v8ctx(c);
    if (!ctx || !key || (!getter && !setter)) return GJS_ERR_INVALID_ARG;
    auto box = std::make_unique<FastAccessorBox>();
    box->ctx = ctx;
    box->class_tag = class_tag;
    box->i32_getter = getter;
    box->i32_setter = setter;
    box->userdata = userdata;
    box->userdata_finalizer = userdata_finalizer;
    return define_v8_fast_accessor_common(
        ctx, obj_h, key, std::move(box),
        getter ? v8_fast_i32_get_trampoline : nullptr,
        setter ? v8_fast_i32_set_trampoline : nullptr);
}

GjsStatus v8_object_define_fast_f64_accessor(GjsEngineContext* c, GjsValueHandle obj_h,
                                             const char* key, uint64_t class_tag,
                                             GjsFastF64Getter getter,
                                             GjsFastF64Setter setter,
                                             void* userdata,
                                             GjsFinalizerCallback userdata_finalizer) {
    auto* ctx = v8ctx(c);
    if (!ctx || !key || (!getter && !setter)) return GJS_ERR_INVALID_ARG;
    auto box = std::make_unique<FastAccessorBox>();
    box->ctx = ctx;
    box->class_tag = class_tag;
    box->f64_getter = getter;
    box->f64_setter = setter;
    box->userdata = userdata;
    box->userdata_finalizer = userdata_finalizer;
    return define_v8_fast_accessor_common(
        ctx, obj_h, key, std::move(box),
        getter ? v8_fast_f64_get_trampoline : nullptr,
        setter ? v8_fast_f64_set_trampoline : nullptr);
}

void v8_slow_void_method_trampoline(const v8::FunctionCallbackInfo<v8::Value>& info) {
    v8::Isolate* iso = info.GetIsolate();
    if (!info.Data()->IsExternal()) return;
    auto* box = static_cast<FastVoidMethodBox*>(info.Data().As<v8::External>()->Value());
    if (!box || !box->ctx || !box->fn) return;
    void* native_ptr = nullptr;
    if (!extract_v8_native_ptr_fast(box->ctx, iso, iso->GetCurrentContext(),
                                    info.This(), box->class_tag, &native_ptr)) {
        iso->ThrowException(make_v8_error(iso, GJS_ERROR_TYPE,
                                          "Incompatible receiver for fast native method"));
        return;
    }
    box->fn(native_ptr, box->userdata);
}

GjsStatus v8_value_make_fast_void_method(GjsEngineContext* c, const char* name,
                                         uint64_t class_tag, GjsFastVoidMethod fn,
                                         void* userdata,
                                         GjsFinalizerCallback userdata_finalizer,
                                         GjsValueHandle* out) {
    auto* ctx = v8ctx(c);
    if (!ctx || !fn || !out) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Isolate* iso = ctx->rt->isolate;

    auto box = std::make_unique<FastVoidMethodBox>();
    box->ctx = ctx;
    box->class_tag = class_tag;
    box->fn = fn;
    box->userdata = userdata;
    box->userdata_finalizer = userdata_finalizer;
    FastVoidMethodBox* raw = box.get();

    /* Note: Do NOT attach a v8::CFunction Fast API target here — arbitrary GObject
       void methods (e.g., g_action_activate) can emit signals that re-enter JS,
       which V8 forbids under DisallowJavascriptExecution inside Fast API calls.
       The direct FunctionCallback still runs with zero handle allocations and
       O(1) internal-field native_ptr extraction. */
    v8::Local<v8::FunctionTemplate> ft = v8::FunctionTemplate::New(
        iso,
        v8_slow_void_method_trampoline,
        v8::External::New(iso, raw),
        v8::Local<v8::Signature>(),
        0,
        v8::ConstructorBehavior::kThrow,
        v8::SideEffectType::kHasSideEffect);
    if (name && name[0] != '\0') {
        ft->SetClassName(cstr_to_v8(iso, name));
    }
    v8::Local<v8::Function> js_fn;
    if (!ft->GetFunction(scope.local_ctx).ToLocal(&js_fn)) {
        return GJS_ERR_INTERNAL;
    }
    if (name && name[0] != '\0') {
        js_fn->SetName(cstr_to_v8(iso, name));
    }
    GjsValueHandle h = alloc_handle(ctx, js_fn);
    if (h == GJS_VALUE_HANDLE_INVALID) {
        return GJS_ERR_INTERNAL;
    }
    ctx->live_fast_void_methods.push_back(std::move(box));
    *out = h;
    return GJS_OK;
}

/* Real V8 Inspector (Chrome DevTools Protocol) or JSON-RPC fallback when v8-inspector.h is absent */

#if GJS_V8_HAS_INSPECTOR
std::string inspector_string_view_to_utf8(const v8_inspector::StringView& sv) {
    if (sv.length() == 0) return {};
    if (sv.is8Bit()) {
        const uint8_t* src = sv.characters8();
        std::string out;
        out.reserve(sv.length());
        for (size_t i = 0; i < sv.length(); ++i) {
            uint8_t ch = src[i];
            if (ch < 0x80) {
                out.push_back(static_cast<char>(ch));
            } else {
                out.push_back(static_cast<char>(0xC0 | (ch >> 6)));
                out.push_back(static_cast<char>(0x80 | (ch & 0x3F)));
            }
        }
        return out;
    }
    const uint16_t* src = sv.characters16();
    std::string out;
    out.reserve(sv.length());
    for (size_t i = 0; i < sv.length(); ++i) {
        uint32_t cp = src[i];
        if (cp >= 0xD800 && cp <= 0xDBFF && (i + 1) < sv.length()) {
            uint32_t lo = src[i + 1];
            if (lo >= 0xDC00 && lo <= 0xDFFF) {
                cp = 0x10000 + (((cp - 0xD800) << 10) | (lo - 0xDC00));
                ++i;
            }
        }
        if (cp < 0x80) {
            out.push_back(static_cast<char>(cp));
        } else if (cp < 0x800) {
            out.push_back(static_cast<char>(0xC0 | (cp >> 6)));
            out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
        } else if (cp < 0x10000) {
            out.push_back(static_cast<char>(0xE0 | (cp >> 12)));
            out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
            out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
        } else {
            out.push_back(static_cast<char>(0xF0 | (cp >> 18)));
            out.push_back(static_cast<char>(0x80 | ((cp >> 12) & 0x3F)));
            out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
            out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
        }
    }
    return out;
}

std::vector<uint16_t> utf8_to_utf16(const char* src, size_t len) {
    std::vector<uint16_t> out;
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
            out.push_back(static_cast<uint16_t>(cp));
        } else {
            cp -= 0x10000;
            out.push_back(static_cast<uint16_t>(0xD800 + (cp >> 10)));
            out.push_back(static_cast<uint16_t>(0xDC00 + (cp & 0x3FF)));
        }
    }
    return out;
}

void dispatch_protocol_utf8(v8_inspector::V8InspectorSession* session,
                            const char* data, size_t len) {
    if (!session || !data || len == 0) return;
    bool is_ascii = true;
    for (size_t i = 0; i < len; ++i) {
        if (static_cast<unsigned char>(data[i]) >= 0x80) {
            is_ascii = false;
            break;
        }
    }
    if (is_ascii) {
        v8_inspector::StringView msg(reinterpret_cast<const uint8_t*>(data), len);
        session->dispatchProtocolMessage(msg);
    } else {
        std::vector<uint16_t> u16 = utf8_to_utf16(data, len);
        v8_inspector::StringView msg(u16.data(), u16.size());
        session->dispatchProtocolMessage(msg);
    }
}

constexpr int kInternalSetBpCallId = 2147483001;
constexpr int kInternalRemoveBpCallId = 2147483002;

std::string extract_json_string_field(const std::string& json, const char* key) {
    std::string needle = std::string("\"") + key + "\":\"";
    size_t pos = json.find(needle);
    if (pos == std::string::npos) return {};
    pos += needle.size();
    std::string out;
    while (pos < json.size()) {
        char ch = json[pos++];
        if (ch == '\\' && pos < json.size()) {
            out.push_back(json[pos++]);
            continue;
        }
        if (ch == '"') break;
        out.push_back(ch);
    }
    return out;
}

std::string json_escape_for_cdp(const std::string& s) {
    std::string out;
    out.reserve(s.size() + 8);
    for (unsigned char c : s) {
        switch (c) {
            case '"': out += "\\\""; break;
            case '\\': out += "\\\\"; break;
            case '\n': out += "\\n"; break;
            case '\r': out += "\\r"; break;
            case '\t': out += "\\t"; break;
            default:
                if (c < 0x20) {
                    char buf[8];
                    std::snprintf(buf, sizeof(buf), "\\u%04x", c);
                    out += buf;
                } else {
                    out.push_back(static_cast<char>(c));
                }
        }
    }
    return out;
}

class GjsV8InspectorClient;
class GjsV8InspectorChannel;

struct V8InspectorState {
    GjsInspectorCallbacks callbacks{};
    bool live_attached = false;
    bool paused = false;
    bool break_on_next_user_statement = false;
    bool disconnected_skip_pauses = false;
    uint32_t internal_script_depth = 0;
    std::string pending_break_reason;
    std::string start_breakpoint_id;
    std::unique_ptr<GjsV8InspectorClient> client;
    std::unique_ptr<GjsV8InspectorChannel> channel;
    std::unique_ptr<v8_inspector::V8Inspector> inspector;
    std::unique_ptr<v8_inspector::V8InspectorSession> session;
};

class GjsV8InspectorChannel final : public v8_inspector::V8Inspector::Channel {
  public:
    explicit GjsV8InspectorChannel(V8InspectorState* state) : state_(state) {}

    void sendResponse(int callId,
                      std::unique_ptr<v8_inspector::StringBuffer> message) override {
        if (!message) return;
        std::string utf8 = inspector_string_view_to_utf8(message->string());
        if (callId == kInternalSetBpCallId) {
            if (state_) {
                state_->start_breakpoint_id = extract_json_string_field(utf8, "breakpointId");
            }
            return;
        }
        if (callId == kInternalRemoveBpCallId) {
            return;
        }
        last_response = utf8;
        has_response = true;
        if (state_ && state_->live_attached && state_->callbacks.send_message) {
            state_->callbacks.send_message(utf8.data(), utf8.size(), state_->callbacks.userdata);
        }
    }

    void sendNotification(std::unique_ptr<v8_inspector::StringBuffer> message) override {
        if (!message) return;
        std::string utf8 = inspector_string_view_to_utf8(message->string());
        if (state_ && !state_->start_breakpoint_id.empty() &&
            utf8.find("\"method\":\"Debugger.breakpointResolved\"") != std::string::npos &&
            extract_json_string_field(utf8, "breakpointId") == state_->start_breakpoint_id) {
            return;
        }
        if (state_ && state_->live_attached && state_->callbacks.send_message) {
            state_->callbacks.send_message(utf8.data(), utf8.size(), state_->callbacks.userdata);
        } else {
            notifications.push_back(std::move(utf8));
        }
    }

    void flushProtocolNotifications() override {}

    V8InspectorState* state_ = nullptr;
    std::string last_response;
    bool has_response = false;
    std::vector<std::string> notifications;
};

class GjsV8InspectorClient final : public v8_inspector::V8InspectorClient {
  public:
    explicit GjsV8InspectorClient(V8Context* ctx) : ctx_(ctx) {}

    v8::Local<v8::Context> ensureDefaultContextInGroup(int /*contextGroupId*/) override {
        return ctx_->context.Get(ctx_->rt->isolate);
    }

    double currentTimeMS() override {
        using namespace std::chrono;
        return static_cast<double>(
            duration_cast<milliseconds>(system_clock::now().time_since_epoch()).count());
    }

    void consoleAPIMessage(int /*contextGroupId*/,
                           v8::Isolate::MessageErrorLevel /*level*/,
                           const v8_inspector::StringView& /*message*/,
                           const v8_inspector::StringView& /*url*/,
                           unsigned /*lineNumber*/,
                           unsigned /*columnNumber*/,
                           v8_inspector::V8StackTrace* /*stack*/) override {
        /* GJS WHATWG console in builtins.rs already writes to GLib / stdout;
         * V8Inspector emits Runtime.consoleAPICalled through sendNotification. */
    }

    void runIfWaitingForDebugger(int /*contextGroupId*/) override {
        if (!ctx_ || !ctx_->inspector_state) return;
        auto* st = ctx_->inspector_state.get();
        if (st->live_attached && st->callbacks.run_if_waiting_for_debugger) {
            st->callbacks.run_if_waiting_for_debugger(st->callbacks.userdata);
        }
    }

    void runMessageLoopOnPause(int /*contextGroupId*/) override {
        if (!ctx_ || !ctx_->inspector_state) return;
        auto* st = ctx_->inspector_state.get();
        if (st->paused) return;
        st->paused = true;
        st->break_on_next_user_statement = false;
        DepthGuard rg(ctx_->inspector_reentry_depth);
        v8::Isolate* iso = ctx_->rt->isolate;
        {
            v8::HandleScope hs(iso);
            inspector_clear_start_breakpoint_if_set(ctx_);
        }

        while (st->paused) {
            if (!st->live_attached || !st->callbacks.wait_for_message || !st->session) {
                st->paused = false;
                if (st->session) {
                    st->session->setSkipAllPauses(true);
                    st->session->resume(false);
                }
                break;
            }
            const char* msg = nullptr;
            size_t len = 0;
            bool ok = st->callbacks.wait_for_message(&msg, &len, st->callbacks.userdata);
            if (!ok) {
                st->disconnected_skip_pauses = true;
                st->paused = false;
                if (st->session) {
                    st->session->setSkipAllPauses(true);
                    st->session->resume(false);
                }
                break;
            }
            if (msg && len > 0 && st->session) {
                v8::HandleScope hs(iso);
                dispatch_protocol_utf8(st->session.get(), msg, len);
            }
        }
    }

    void quitMessageLoopOnPause() override {
        if (!ctx_ || !ctx_->inspector_state) return;
        ctx_->inspector_state->paused = false;
    }

  private:
    V8Context* ctx_;
};

void inspector_enter_internal_script(V8Context* ctx) {
    if (!ctx || !ctx->inspector_state || !ctx->inspector_state->session) return;
    auto* st = ctx->inspector_state.get();
    if (st->paused) return;
    if (st->internal_script_depth++ == 0) {
        st->session->setSkipAllPauses(true);
    }
}

void inspector_leave_internal_script(V8Context* ctx) {
    if (!ctx || !ctx->inspector_state || !ctx->inspector_state->session) return;
    auto* st = ctx->inspector_state.get();
    if (st->internal_script_depth == 0) return;
    if (--st->internal_script_depth == 0) {
        st->session->setSkipAllPauses(st->disconnected_skip_pauses);
    }
}

bool inspector_in_internal_script(V8Context* ctx) {
    return ctx && ctx->inspector_state && ctx->inspector_state->internal_script_depth > 0;
}

bool inspector_arm_start_breakpoint_if_needed(V8Context* ctx, const char* url) {
    if (!ctx || !ctx->inspector_state || !ctx->inspector_state->session || !url || !url[0]) {
        return false;
    }
    auto* st = ctx->inspector_state.get();
    if (!st->break_on_next_user_statement || st->disconnected_skip_pauses ||
        !st->start_breakpoint_id.empty()) {
        return false;
    }
    std::string cmd = "{\"id\":2147483001,\"method\":\"Debugger.setBreakpointByUrl\","
                      "\"params\":{\"lineNumber\":0,\"url\":\"" +
                      json_escape_for_cdp(url) + "\"}}";
    dispatch_protocol_utf8(st->session.get(), cmd.data(), cmd.size());
    return !st->start_breakpoint_id.empty();
}

void inspector_clear_start_breakpoint_if_set(V8Context* ctx) {
    if (!ctx || !ctx->inspector_state || !ctx->inspector_state->session) return;
    auto* st = ctx->inspector_state.get();
    if (st->start_breakpoint_id.empty()) return;
    std::string bp_id = std::move(st->start_breakpoint_id);
    st->start_breakpoint_id.clear();
    std::string cmd = "{\"id\":2147483002,\"method\":\"Debugger.removeBreakpoint\","
                      "\"params\":{\"breakpointId\":\"" +
                      json_escape_for_cdp(bp_id) + "\"}}";
    dispatch_protocol_utf8(st->session.get(), cmd.data(), cmd.size());
}

void destroy_v8_inspector_state(V8Context* ctx) {
    if (!ctx || !ctx->inspector_state) return;
    auto& st = ctx->inspector_state;
    st->live_attached = false;
    st->callbacks = GjsInspectorCallbacks{};
    st->paused = false;
    st->break_on_next_user_statement = false;
    if (st->inspector && !ctx->context.IsEmpty()) {
        st->inspector->contextDestroyed(ctx->context.Get(ctx->rt->isolate));
    }
    if (st->session) {
        st->session->stop();
        st->session.reset();
    }
    st->inspector.reset();
    st->channel.reset();
    st->client.reset();
    ctx->inspector_state.reset();
}

GjsStatus ensure_v8_inspector(V8Context* ctx, v8::Local<v8::Context> lctx,
                              bool wait_for_debugger = false) {
    if (ctx->inspector_state) return GJS_OK;
    auto st = std::make_unique<V8InspectorState>();
    st->client = std::make_unique<GjsV8InspectorClient>(ctx);
    st->channel = std::make_unique<GjsV8InspectorChannel>(st.get());
    st->inspector = v8_inspector::V8Inspector::create(ctx->rt->isolate, st->client.get());
    if (!st->inspector) return GJS_ERR_INTERNAL;

    auto pause_state = wait_for_debugger
        ? v8_inspector::V8Inspector::kWaitingForDebugger
        : v8_inspector::V8Inspector::kNotWaitingForDebugger;
    st->session = st->inspector->connect(
        1, st->channel.get(), v8_inspector::StringView(),
        v8_inspector::V8Inspector::kFullyTrusted, pause_state);
    if (!st->session) return GJS_ERR_INTERNAL;

    const char* name = "gjs-v8";
    v8_inspector::V8ContextInfo info(
        lctx, 1,
        v8_inspector::StringView(reinterpret_cast<const uint8_t*>(name), std::strlen(name)));
    st->inspector->contextCreated(info);
    ctx->inspector_state = std::move(st);
    return GJS_OK;
}

GjsStatus v8_inspector_attach(GjsEngineContext* c, const GjsInspectorCallbacks* callbacks,
                              bool wait_for_debugger) {
    auto* ctx = v8ctx(c);
    if (!ctx || !callbacks || !callbacks->send_message) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);

    GjsStatus st = ensure_v8_inspector(ctx, scope.local_ctx, wait_for_debugger);
    if (st != GJS_OK) return st;

    auto* ist = ctx->inspector_state.get();
    ist->callbacks = *callbacks;
    ist->live_attached = true;
    ist->disconnected_skip_pauses = false;
    ist->break_on_next_user_statement = wait_for_debugger;
    ist->pending_break_reason = wait_for_debugger ? "Break on start" : "";
    ist->start_breakpoint_id.clear();

    if (ist->session) {
        ist->session->stop();
        ist->session.reset();
    }
    auto pause_state = wait_for_debugger
        ? v8_inspector::V8Inspector::kWaitingForDebugger
        : v8_inspector::V8Inspector::kNotWaitingForDebugger;
    ist->session = ist->inspector->connect(
        1, ist->channel.get(), v8_inspector::StringView(),
        v8_inspector::V8Inspector::kFullyTrusted, pause_state);
    if (!ist->session) return GJS_ERR_INTERNAL;
    return GJS_OK;
}

void v8_inspector_detach(GjsEngineContext* c) {
    auto* ctx = v8ctx(c);
    if (!ctx || !ctx->inspector_state) return;
    V8Scope scope(ctx);
    destroy_v8_inspector_state(ctx);
}

GjsStatus v8_inspector_dispatch_message(GjsEngineContext* c, const char* message_json,
                                        size_t len) {
    auto* ctx = v8ctx(c);
    if (!ctx || !message_json) return GJS_ERR_INVALID_ARG;

    if (ctx->inspector_reentry_depth > 0) {
        if (!ctx->inspector_state || !ctx->inspector_state->session) {
            return GJS_ERR_INVALID_ARG;
        }
        v8::Isolate* iso = ctx->rt->isolate;
        v8::HandleScope hs(iso);
        v8::Local<v8::Context> lctx = ctx->context.Get(iso);
        v8::Context::Scope cs(lctx);
        dispatch_protocol_utf8(ctx->inspector_state->session.get(), message_json, len);
        return GJS_OK;
    }

    V8Scope scope(ctx);
    v8::Isolate* iso = ctx->rt->isolate;
    GjsStatus st = ensure_v8_inspector(ctx, scope.local_ctx);
    if (st != GJS_OK) return st;

    {
        DepthGuard jg(ctx->js_call_depth);
        dispatch_protocol_utf8(ctx->inspector_state->session.get(), message_json, len);
    }

    auto* ist = ctx->inspector_state.get();
    if (ctx->js_call_depth == 0 && !ctx->draining_microtasks && (!ist || !ist->paused)) {
        v8_drain_microtasks_internal(ctx, scope.local_ctx, /*flush_rejections=*/true);
    }
    if (g_v8_platform && (!ist || !ist->paused)) {
        for (int iter = 0; iter < 16; ++iter) {
            if (!v8::platform::PumpMessageLoop(
                    g_v8_platform.get(), iso,
                    v8::platform::MessageLoopBehavior::kDoNotWait)) {
                break;
            }
        }
        if (ctx->js_call_depth == 0 && !ctx->draining_microtasks && (!ist || !ist->paused)) {
            v8_drain_microtasks_internal(ctx, scope.local_ctx, /*flush_rejections=*/true);
        }
    }
    return GJS_OK;
}

GjsStatus v8_inspector_reset_session(GjsEngineContext* c, bool wait_for_debugger) {
    auto* ctx = v8ctx(c);
    if (!ctx) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);

    if (!ctx->inspector_state) {
        return ensure_v8_inspector(ctx, scope.local_ctx, wait_for_debugger);
    }
    auto* ist = ctx->inspector_state.get();
    ist->paused = false;
    ist->disconnected_skip_pauses = false;
    ist->break_on_next_user_statement = wait_for_debugger;
    ist->pending_break_reason = wait_for_debugger ? "Break on start" : "";
    ist->start_breakpoint_id.clear();
    if (ist->session) {
        ist->session->stop();
        ist->session.reset();
    }
    auto pause_state = wait_for_debugger
        ? v8_inspector::V8Inspector::kWaitingForDebugger
        : v8_inspector::V8Inspector::kNotWaitingForDebugger;
    ist->session = ist->inspector->connect(
        1, ist->channel.get(), v8_inspector::StringView(),
        v8_inspector::V8Inspector::kFullyTrusted, pause_state);
    if (!ist->session) return GJS_ERR_INTERNAL;
    return GJS_OK;
}

GjsStatus v8_inspector_schedule_pause(GjsEngineContext* c, const char* reason_utf8) {
    auto* ctx = v8ctx(c);
    if (!ctx) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    GjsStatus st = ensure_v8_inspector(ctx, scope.local_ctx);
    if (st != GJS_OK) return st;

    auto* ist = ctx->inspector_state.get();
    ist->break_on_next_user_statement = true;
    ist->pending_break_reason = (reason_utf8 && reason_utf8[0]) ? reason_utf8 : "Break on start";
    if (ist->session) {
        v8_inspector::StringView rview(
            reinterpret_cast<const uint8_t*>(ist->pending_break_reason.data()),
            ist->pending_break_reason.size());
        ist->session->schedulePauseOnNextStatement(rview, v8_inspector::StringView());
    }
    return GJS_OK;
}

struct V8InterruptTask {
    V8Context* ctx = nullptr;
    GjsInspectorInterruptCallback cb = nullptr;
    void* userdata = nullptr;
};

void v8_interrupt_trampoline(v8::Isolate* iso, void* data) {
    std::unique_ptr<V8InterruptTask> task(static_cast<V8InterruptTask*>(data));
    if (!task || !task->ctx || !task->cb) return;
    V8Context* ctx = task->ctx;
    DepthGuard rg(ctx->inspector_reentry_depth);
    v8::HandleScope hs(iso);
    v8::Local<v8::Context> lctx = ctx->context.Get(iso);
    v8::Context::Scope cs(lctx);
    task->cb(reinterpret_cast<GjsEngineContext*>(ctx), task->userdata);
}

GjsStatus v8_inspector_request_interrupt(GjsEngineContext* c,
                                         GjsInspectorInterruptCallback cb,
                                         void* userdata) {
    auto* ctx = v8ctx(c);
    if (!ctx || !ctx->rt || !ctx->rt->isolate || !cb) return GJS_ERR_INVALID_ARG;
    auto* task = new V8InterruptTask{ctx, cb, userdata};
    ctx->rt->isolate->RequestInterrupt(v8_interrupt_trampoline, task);
    return GJS_OK;
}

GjsStatus v8_inspector_cdp_dispatch(GjsEngineContext* c, const char* request_json,
                                    size_t len, GjsOwnedString* out_response_json) {
    auto* ctx = v8ctx(c);
    if (!ctx || !request_json || !out_response_json) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Isolate* iso = ctx->rt->isolate;

    GjsStatus st = ensure_v8_inspector(ctx, scope.local_ctx);
    if (st != GJS_OK) return st;

    auto* ch = ctx->inspector_state->channel.get();
    ch->last_response.clear();
    ch->has_response = false;
    ch->notifications.clear();

    {
        DepthGuard jg(ctx->js_call_depth);
        dispatch_protocol_utf8(ctx->inspector_state->session.get(), request_json, len);
    }

    if (ctx->js_call_depth == 0 && !ctx->draining_microtasks) {
        v8_drain_microtasks_internal(ctx, scope.local_ctx, /*flush_rejections=*/true);
    }
    if (!ch->has_response && g_v8_platform) {
        for (int iter = 0; iter < 64 && !ch->has_response; ++iter) {
            if (!v8::platform::PumpMessageLoop(
                    g_v8_platform.get(), iso,
                    v8::platform::MessageLoopBehavior::kDoNotWait)) {
                break;
            }
        }
        if (ctx->js_call_depth == 0 && !ctx->draining_microtasks) {
            v8_drain_microtasks_internal(ctx, scope.local_ctx, /*flush_rejections=*/true);
        }
    }

    if (ch->has_response) {
        *out_response_json = make_owned_string(ch->last_response);
    } else {
        *out_response_json = make_owned_string("{}");
    }
    return GJS_OK;
}
#else
struct V8InspectorState {
    bool dummy = false;
};

void inspector_enter_internal_script(V8Context*) {}
void inspector_leave_internal_script(V8Context*) {}
bool inspector_in_internal_script(V8Context*) { return false; }
bool inspector_arm_start_breakpoint_if_needed(V8Context*, const char*) { return false; }
void inspector_clear_start_breakpoint_if_set(V8Context*) {}

void destroy_v8_inspector_state(V8Context* ctx) {
    if (ctx) ctx->inspector_state.reset();
}

GjsStatus v8_inspector_attach(GjsEngineContext*, const GjsInspectorCallbacks*, bool) {
    return GJS_ERR_UNSUPPORTED;
}
void v8_inspector_detach(GjsEngineContext*) {}
GjsStatus v8_inspector_dispatch_message(GjsEngineContext*, const char*, size_t) {
    return GJS_ERR_UNSUPPORTED;
}
GjsStatus v8_inspector_reset_session(GjsEngineContext*, bool) {
    return GJS_ERR_UNSUPPORTED;
}
GjsStatus v8_inspector_schedule_pause(GjsEngineContext*, const char*) {
    return GJS_ERR_UNSUPPORTED;
}
GjsStatus v8_inspector_request_interrupt(GjsEngineContext*, GjsInspectorInterruptCallback, void*) {
    return GJS_ERR_UNSUPPORTED;
}

GjsStatus v8_inspector_cdp_dispatch(GjsEngineContext* c, const char* request_json,
                                    size_t len, GjsOwnedString* out_response_json) {
    auto* ctx = v8ctx(c);
    if (!ctx || !request_json || !out_response_json) return GJS_ERR_INVALID_ARG;
    V8Scope scope(ctx);
    v8::Isolate* iso = ctx->rt->isolate;
    v8::Local<v8::Context> lctx = scope.local_ctx;

    v8::Local<v8::String> req_str;
    if (!v8::String::NewFromUtf8(iso, request_json, v8::NewStringType::kNormal,
                                 static_cast<int>(len)).ToLocal(&req_str)) {
        *out_response_json = make_owned_string("{\"error\":{\"code\":-32700,\"message\":\"Invalid UTF-8\"}}");
        return GJS_OK;
    }

    v8::TryCatch parse_tc(iso);
    v8::Local<v8::Value> parsed;
    if (!v8::JSON::Parse(lctx, req_str).ToLocal(&parsed) || !parsed->IsObject()) {
        *out_response_json = make_owned_string("{\"error\":{\"code\":-32700,\"message\":\"Parse error\"}}");
        return GJS_OK;
    }
    v8::Local<v8::Object> req = parsed.As<v8::Object>();

    int64_t id = 0;
    v8::Local<v8::Value> id_val;
    if (req->Get(lctx, cstr_to_v8(iso, "id")).ToLocal(&id_val) && id_val->IsNumber()) {
        id = static_cast<int64_t>(id_val->NumberValue(lctx).FromMaybe(0.0));
    }

    std::string method;
    v8::Local<v8::Value> method_val;
    if (req->Get(lctx, cstr_to_v8(iso, "method")).ToLocal(&method_val) && method_val->IsString()) {
        method = v8_str_to_utf8(iso, method_val.As<v8::String>());
    }

    auto make_ok = [&](const std::string& result_json) {
        std::ostringstream oss;
        oss << "{\"id\":" << id << ",\"result\":" << result_json << "}";
        *out_response_json = make_owned_string(oss.str());
        return GJS_OK;
    };

    if (method == "Runtime.enable" || method == "Runtime.runIfWaitingForDebugger" ||
        method == "HeapProfiler.enable" || method == "Profiler.enable") {
        return make_ok("{}");
    }
    if (method == "Debugger.enable") {
        return make_ok("{\"debuggerId\":\"gjs-v8-fallback-1\"}");
    }
    if (method == "HeapProfiler.collectGarbage") {
        iso->LowMemoryNotification();
        return make_ok("{}");
    }
    auto set_prop = [&](v8::Local<v8::Object> target, const char* k, v8::Local<v8::Value> v) {
        bool ignored = target->Set(lctx, cstr_to_v8(iso, k), v).FromMaybe(false);
        (void)ignored;
    };

    if (method == "Runtime.evaluate") {
        std::string expr;
        v8::Local<v8::Value> params_val;
        if (req->Get(lctx, cstr_to_v8(iso, "params")).ToLocal(&params_val) && params_val->IsObject()) {
            v8::Local<v8::Value> expr_val;
            if (params_val.As<v8::Object>()->Get(lctx, cstr_to_v8(iso, "expression")).ToLocal(&expr_val) &&
                expr_val->IsString()) {
                expr = v8_str_to_utf8(iso, expr_val.As<v8::String>());
            }
        }
        v8::TryCatch eval_tc(iso);
        v8::Local<v8::String> src = cstr_to_v8(iso, expr.c_str());
        v8::Local<v8::Script> script;
        v8::Local<v8::Value> val;
        bool ok = false;
        {
            DepthGuard jg(ctx->js_call_depth);
            if (v8::Script::Compile(lctx, src).ToLocal(&script) && script->Run(lctx).ToLocal(&val)) {
                ok = true;
            }
        }
        if (ctx->js_call_depth == 0 && !ctx->draining_microtasks) {
            v8_drain_microtasks_internal(ctx, lctx, /*flush_rejections=*/true);
        }
        if (!ok || eval_tc.HasCaught()) {
            std::string emsg = "Evaluation failed";
            if (eval_tc.HasCaught()) {
                v8::Local<v8::String> es;
                if (eval_tc.Exception()->ToString(lctx).ToLocal(&es)) {
                    emsg = v8_str_to_utf8(iso, es);
                }
            }
            v8::Local<v8::Object> err_res = v8::Object::New(iso);
            v8::Local<v8::Object> exc = v8::Object::New(iso);
            set_prop(exc, "text", cstr_to_v8(iso, emsg.c_str()));
            set_prop(err_res, "exceptionDetails", exc);
            v8::Local<v8::String> jstr;
            if (v8::JSON::Stringify(lctx, err_res).ToLocal(&jstr)) {
                return make_ok(v8_str_to_utf8(iso, jstr));
            }
            return make_ok("{\"exceptionDetails\":{\"text\":\"Exception\"}}");
        }
        v8::Local<v8::Object> remote = v8::Object::New(iso);
        if (val->IsUndefined()) {
            set_prop(remote, "type", cstr_to_v8(iso, "undefined"));
        } else if (val->IsNull()) {
            set_prop(remote, "type", cstr_to_v8(iso, "object"));
            set_prop(remote, "subtype", cstr_to_v8(iso, "null"));
            set_prop(remote, "value", v8::Null(iso));
        } else if (val->IsBoolean()) {
            set_prop(remote, "type", cstr_to_v8(iso, "boolean"));
            set_prop(remote, "value", val);
        } else if (val->IsNumber()) {
            set_prop(remote, "type", cstr_to_v8(iso, "number"));
            set_prop(remote, "value", val);
        } else if (val->IsString()) {
            set_prop(remote, "type", cstr_to_v8(iso, "string"));
            set_prop(remote, "value", val);
        } else {
            set_prop(remote, "type", cstr_to_v8(iso, "object"));
            v8::Local<v8::String> desc;
            if (val->ToString(lctx).ToLocal(&desc)) {
                set_prop(remote, "description", desc);
            }
        }
        v8::Local<v8::Object> wrap = v8::Object::New(iso);
        set_prop(wrap, "result", remote);
        v8::Local<v8::String> jstr;
        if (v8::JSON::Stringify(lctx, wrap).ToLocal(&jstr)) {
            return make_ok(v8_str_to_utf8(iso, jstr));
        }
        return make_ok("{\"result\":{\"type\":\"undefined\"}}");
    }

    return make_ok("{}");
}
#endif

const GjsEngineVTable kV8VTable = {
    GJS_ENGINE_ABI_VERSION,
    v8_get_engine_info,
    v8_free_string,
    v8_runtime_create,
    v8_runtime_destroy,
    v8_runtime_gc,
    v8_runtime_memory_stats,
    v8_context_create,
    v8_context_destroy,
    v8_context_global,
    v8_value_retain,
    v8_value_release,
    v8_value_typeof,
    v8_value_make_undefined,
    v8_value_make_null,
    v8_value_make_bool,
    v8_value_make_i32,
    v8_value_make_f64,
    v8_value_make_string,
    v8_value_get_bool,
    v8_value_get_i32,
    v8_value_get_f64,
    v8_value_get_string,
    v8_value_to_string,
    v8_value_make_object,
    v8_value_make_native_object,
    v8_value_get_native_ptr,
    v8_value_set_native_ptr,
    v8_value_make_array,
    v8_array_length,
    v8_array_get,
    v8_array_set,
    v8_object_get_property,
    v8_object_set_property,
    v8_object_has_property,
    v8_object_define_accessor,
    v8_object_get_own_keys,
    v8_object_set_prototype,
    v8_object_get_prototype,
    v8_value_make_function,
    v8_value_call,
    v8_value_construct,
    v8_eval_script,
    v8_set_module_resolver,
    v8_eval_module,
    v8_has_exception,
    v8_take_exception,
    v8_throw_error,
    v8_promise_new,
    v8_drain_microtasks,
    v8_free_bytes,
    v8_value_make_uint8_array,
    v8_value_get_uint8_array,
    v8_value_instanceof,
    v8_profiler_start,
    v8_profiler_stop,
    v8_debugger_eval_inspect,
    v8_debugger_get_stack,
    v8_value_make_fast_i64_0,
    v8_object_define_fast_bool_accessor,
    v8_object_define_fast_i32_accessor,
    v8_object_define_fast_f64_accessor,
    v8_value_make_fast_void_method,
    v8_inspector_cdp_dispatch,
    v8_context_set_unhandled_rejection_callback,
    v8_inspector_attach,
    v8_inspector_detach,
    v8_inspector_dispatch_message,
    v8_inspector_reset_session,
    v8_inspector_schedule_pause,
    v8_inspector_request_interrupt,
};

}  // namespace

extern "C" __attribute__((visibility("default"))) const GjsEngineVTable*
gjs_engine_adapter_vtable(void) {
    return &kV8VTable;
}
