/*
 * Engine-Neutral C ABI Conformance Test Suite.
 * Loads any adapter .so via dlopen(..., RTLD_NOW | RTLD_LOCAL) and verifies
 * all GjsEngineVTable contracts identically across V8 and SpiderMonkey.
 */

#include "gjs_engine_abi.h"
#include "gjs_engine_cpp.hpp"

#include <dlfcn.h>

#include <atomic>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <iostream>
#include <string>
#include <vector>

#define CHECK(cond)                                                              \
    do {                                                                         \
        if (!(cond)) {                                                           \
            std::cerr << "FAIL [" << __FILE__ << ":" << __LINE__ << "]: " #cond  \
                      << std::endl;                                              \
            return 1;                                                            \
        }                                                                        \
    } while (0)

struct NativeCounter {
    int magic = 12345;
    std::atomic<int>* finalized_count = nullptr;
};

static void native_finalizer(void* ptr, void* /*userdata*/) {
    auto* c = static_cast<NativeCounter*>(ptr);
    if (c && c->finalized_count) {
        c->finalized_count->fetch_add(1);
    }
    delete c;
}

struct AddCallbackData {
    const GjsEngineVTable* vt;
};

static GjsStatus cb_add(const GjsCallbackArgs* args, GjsValueHandle* out_res) {
    auto* d = static_cast<AddCallbackData*>(args->userdata);
    if (args->argc < 2) {
        d->vt->throw_error(args->ctx, GJS_ERROR_TYPE, "add expects 2 arguments");
        return GJS_ERR_EXCEPTION;
    }
    int32_t a = 0, b = 0;
    if (d->vt->value_get_i32(args->ctx, args->argv[0], &a) != GJS_OK ||
        d->vt->value_get_i32(args->ctx, args->argv[1], &b) != GJS_OK) {
        d->vt->throw_error(args->ctx, GJS_ERROR_TYPE, "arguments must be int32");
        return GJS_ERR_EXCEPTION;
    }
    return d->vt->value_make_i32(args->ctx, a + b, out_res);
}

static GjsStatus cb_ctor(const GjsCallbackArgs* args, GjsValueHandle* /*out_res*/) {
    auto* d = static_cast<AddCallbackData*>(args->userdata);
    if (!args->is_construct) {
        d->vt->throw_error(args->ctx, GJS_ERROR_TYPE, "must be called with new");
        return GJS_ERR_EXCEPTION;
    }
    int32_t val = 0;
    if (args->argc >= 1) {
        d->vt->value_get_i32(args->ctx, args->argv[0], &val);
    }
    GjsValueHandle vh = 0;
    d->vt->value_make_i32(args->ctx, val * 10, &vh);
    d->vt->object_set_property(args->ctx, args->this_val, "scaled", vh);
    d->vt->value_release(args->ctx, vh);
    return GJS_OK;
}

struct AccessorData {
    const GjsEngineVTable* vt;
    int32_t value = 42;
};

static GjsStatus cb_acc_get(const GjsCallbackArgs* args, GjsValueHandle* out_res) {
    auto* d = static_cast<AccessorData*>(args->userdata);
    return d->vt->value_make_i32(args->ctx, d->value, out_res);
}

static GjsStatus cb_acc_set(const GjsCallbackArgs* args, GjsValueHandle* /*out_res*/) {
    auto* d = static_cast<AccessorData*>(args->userdata);
    if (args->argc >= 1) {
        d->vt->value_get_i32(args->ctx, args->argv[0], &d->value);
    }
    return GJS_OK;
}

struct ResolverState {
    const GjsEngineVTable* vt;
};

static GjsStatus synthetic_gi_eval(GjsEngineContext* ctx, const char* /*canonical*/,
                                   GjsSyntheticExportSetter set_export, void* setter_ctx,
                                   void* userdata) {
    auto* st = static_cast<ResolverState*>(userdata);
    GjsValueHandle ns = 0, ver = 0;
    if (st->vt->value_make_object(ctx, &ns) != GJS_OK) return GJS_ERR_INTERNAL;
    if (st->vt->value_make_i32(ctx, 286, &ver) != GJS_OK) return GJS_ERR_INTERNAL;
    st->vt->object_set_property(ctx, ns, "VERSION_CODE", ver);
    GjsStatus r1 = set_export(ctx, "default", ns, setter_ctx);
    GjsStatus r2 = set_export(ctx, "VERSION_CODE", ver, setter_ctx);
    st->vt->value_release(ctx, ver);
    st->vt->value_release(ctx, ns);
    return (r1 == GJS_OK && r2 == GJS_OK) ? GJS_OK : GJS_ERR_INTERNAL;
}

static void release_resolved_mod(GjsResolvedModule* m) {
    std::free(m->canonical_specifier);
    std::free(m->source_utf8);
    if (m->export_names) {
        for (size_t i = 0; i < m->export_count; ++i) {
            std::free(m->export_names[i]);
        }
        std::free(m->export_names);
    }
}

struct UnhandledRejectionRecord {
    std::string reason;
    std::string stack;
};

struct UnhandledRejectionCollector {
    std::vector<UnhandledRejectionRecord> records;
};

static void cb_unhandled_rejection(GjsEngineContext* /*ctx*/,
                                   const char* reason_utf8,
                                   const char* stack_utf8,
                                   void* userdata) {
    auto* col = static_cast<UnhandledRejectionCollector*>(userdata);
    if (!col) return;
    col->records.push_back(UnhandledRejectionRecord{
        reason_utf8 ? reason_utf8 : "",
        stack_utf8 ? stack_utf8 : "",
    });
}

static GjsStatus cb_reentrant_eval_helper(const GjsCallbackArgs* args,
                                          GjsValueHandle* out_res) {
    auto* d = static_cast<AddCallbackData*>(args->userdata);
    /* Mimics gjs-gi::build_object_class invoking eval_script() re-entrantly
       from a native getter while an async ESM module graph is evaluating! */
    const char* helper = "((x) => x * 2)(21)";
    return d->vt->eval_script(args->ctx, helper, std::strlen(helper), "reentrant_helper.js", out_res);
}

static GjsStatus test_module_resolver(GjsEngineContext* /*ctx*/, const char* /*referrer*/,
                                      const char* specifier, GjsResolvedModule* out,
                                      void* userdata) {
    if (std::strcmp(specifier, "./math.mjs") == 0) {
        const char* src = "export const factor = 7; export function mul(a, b) { return a * b; }\n";
        out->kind = GJS_MOD_SOURCE;
        out->canonical_specifier = strdup("file:///virtual/math.mjs");
        out->source_utf8 = strdup(src);
        out->source_len = std::strlen(src);
        out->release_fn = release_resolved_mod;
        return GJS_OK;
    }
    if (std::strcmp(specifier, "./async_leaf1.mjs") == 0) {
        const char* src =
            "const helperVal = globalThis.__reentrantHelper();\n"
            "const awaited = await Promise.resolve(helperVal + 1);\n"
            "export const leaf1 = awaited;\n";
        out->kind = GJS_MOD_SOURCE;
        out->canonical_specifier = strdup("file:///virtual/async_leaf1.mjs");
        out->source_utf8 = strdup(src);
        out->source_len = std::strlen(src);
        out->release_fn = release_resolved_mod;
        return GJS_OK;
    }
    if (std::strcmp(specifier, "./async_leaf2.mjs") == 0) {
        const char* src =
            "const helperVal = globalThis.__reentrantHelper();\n"
            "const awaited = await Promise.resolve(helperVal + 2);\n"
            "export const leaf2 = awaited;\n";
        out->kind = GJS_MOD_SOURCE;
        out->canonical_specifier = strdup("file:///virtual/async_leaf2.mjs");
        out->source_utf8 = strdup(src);
        out->source_len = std::strlen(src);
        out->release_fn = release_resolved_mod;
        return GJS_OK;
    }
    if (std::strcmp(specifier, "./cycle_a.mjs") == 0) {
        const char* src =
            "import { bVal } from './cycle_b.mjs';\n"
            "export const aVal = 10;\n"
            "export function getSum() { return aVal + bVal; }\n";
        out->kind = GJS_MOD_SOURCE;
        out->canonical_specifier = strdup("file:///virtual/cycle_a.mjs");
        out->source_utf8 = strdup(src);
        out->source_len = std::strlen(src);
        out->release_fn = release_resolved_mod;
        return GJS_OK;
    }
    if (std::strcmp(specifier, "./cycle_b.mjs") == 0) {
        const char* src =
            "import { aVal } from './cycle_a.mjs';\n"
            "export const bVal = 32;\n"
            "export function getA() { return aVal; }\n";
        out->kind = GJS_MOD_SOURCE;
        out->canonical_specifier = strdup("file:///virtual/cycle_b.mjs");
        out->source_utf8 = strdup(src);
        out->source_len = std::strlen(src);
        out->release_fn = release_resolved_mod;
        return GJS_OK;
    }
    if (std::strcmp(specifier, "./async_parent.mjs") == 0) {
        const char* src =
            "import { leaf1 } from './async_leaf1.mjs';\n"
            "import { leaf2 } from './async_leaf2.mjs';\n"
            "import { getSum } from './cycle_a.mjs';\n"
            "export const total = leaf1 + leaf2 + getSum();\n";
        out->kind = GJS_MOD_SOURCE;
        out->canonical_specifier = strdup("file:///virtual/async_parent.mjs");
        out->source_utf8 = strdup(src);
        out->source_len = std::strlen(src);
        out->release_fn = release_resolved_mod;
        return GJS_OK;
    }
    if (std::strcmp(specifier, "gi://MockGLib") == 0) {
        out->kind = GJS_MOD_SYNTHETIC;
        out->canonical_specifier = strdup("gi://MockGLib");
        out->export_count = 2;
        out->export_names = static_cast<char**>(std::malloc(sizeof(char*) * 2));
        out->export_names[0] = strdup("default");
        out->export_names[1] = strdup("VERSION_CODE");
        out->synthetic_eval = synthetic_gi_eval;
        out->synthetic_userdata = userdata;
        out->release_fn = release_resolved_mod;
        return GJS_OK;
    }
    out->kind = GJS_MOD_NOT_FOUND;
    return GJS_ERR_MODULE_NOT_FOUND;
}

struct StackCaptureData {
    const GjsEngineVTable* vt;
    std::string captured_json;
};

static std::atomic<int64_t> g_fast_i64_counter{0};
static int64_t fast_i64_counter_fn(void) {
    return g_fast_i64_counter.fetch_add(1, std::memory_order_relaxed) + 1;
}

struct FastNativeWidget {
    bool visible = false;
    int32_t width = 100;
    double opacity = 0.5;
    int32_t show_calls = 0;
};

static bool fast_widget_get_visible(void* ptr, void* /*ud*/) {
    return static_cast<FastNativeWidget*>(ptr)->visible;
}
static void fast_widget_set_visible(void* ptr, bool v, void* /*ud*/) {
    static_cast<FastNativeWidget*>(ptr)->visible = v;
}
static int32_t fast_widget_get_width(void* ptr, void* ud) {
    int32_t bias = ud ? *static_cast<int32_t*>(ud) : 0;
    return static_cast<FastNativeWidget*>(ptr)->width + bias;
}
static void fast_widget_set_width(void* ptr, int32_t v, void* /*ud*/) {
    static_cast<FastNativeWidget*>(ptr)->width = v;
}
static double fast_widget_get_opacity(void* ptr, void* /*ud*/) {
    return static_cast<FastNativeWidget*>(ptr)->opacity;
}
static void fast_widget_set_opacity(void* ptr, double v, void* /*ud*/) {
    static_cast<FastNativeWidget*>(ptr)->opacity = v;
}
static void fast_widget_show(void* ptr, void* ud) {
    int32_t step = ud ? *static_cast<int32_t*>(ud) : 1;
    static_cast<FastNativeWidget*>(ptr)->show_calls += step;
}
static void fast_widget_finalizer(void* ptr, void* /*ud*/) {
    delete static_cast<FastNativeWidget*>(ptr);
}

static GjsStatus cb_capture_stack(const GjsCallbackArgs* args, GjsValueHandle* out_res) {
    auto* d = static_cast<StackCaptureData*>(args->userdata);
    GjsOwnedString json{};
    GjsStatus st = d->vt->debugger_get_stack(args->ctx, &json);
    if (st != GJS_OK) return st;
    d->captured_json = gjs_engine::take_owned_string(d->vt, json);
    return d->vt->value_make_string(args->ctx, d->captured_json.data(),
                                    d->captured_json.size(), out_res);
}

static bool validate_json_in_js(const GjsEngineVTable* vt, GjsEngineContext* ctx,
                                const std::string& json_str) {
    GjsValueHandle glob = 0, s = 0, ok_h = 0;
    if (vt->context_global(ctx, &glob) != GJS_OK) return false;
    if (vt->value_make_string(ctx, json_str.data(), json_str.size(), &s) != GJS_OK) {
        vt->value_release(ctx, glob);
        return false;
    }
    vt->object_set_property(ctx, glob, "__test_json", s);
    const char* check = "(() => { const v = JSON.parse(globalThis.__test_json); return v !== null && typeof v === 'object'; })()";
    GjsStatus st = vt->eval_script(ctx, check, std::strlen(check), "json_check.js", &ok_h);
    bool ok = false;
    if (st == GJS_OK) {
        vt->value_get_bool(ctx, ok_h, &ok);
        vt->value_release(ctx, ok_h);
    }
    vt->value_release(ctx, s);
    vt->value_release(ctx, glob);
    return st == GJS_OK && ok;
}

int main(int argc, char** argv) {
    if (argc < 2) {
        std::cerr << "Usage: test_adapter_abi <path-to-adapter.so>" << std::endl;
        return 2;
    }
    const char* so_path = argv[1];
    void* lib = dlopen(so_path, RTLD_NOW | RTLD_LOCAL);
    if (!lib) {
        std::cerr << "dlopen failed: " << dlerror() << std::endl;
        return 1;
    }

    auto entry = reinterpret_cast<GjsEngineAdapterEntryFn>(
        dlsym(lib, GJS_ENGINE_ADAPTER_ENTRY_SYMBOL));
    CHECK(entry != nullptr);

    const GjsEngineVTable* vt = entry();
    CHECK(vt != nullptr);
    CHECK(vt->abi_version == GJS_ENGINE_ABI_VERSION);

    GjsEngineInfo info{};
    vt->get_engine_info(&info);
    std::cout << "Testing adapter: " << info.engine_name << " (" << info.engine_version
              << "), kind=" << info.kind << ", caps=0x" << std::hex << info.caps << std::dec
              << std::endl;
    CHECK(info.abi_version == GJS_ENGINE_ABI_VERSION);

    GjsRuntimeConfig cfg{};
    cfg.max_heap_bytes = 0;
    cfg.enable_diagnostics = true;
    gjs_engine::Runtime rt(vt, cfg);
    CHECK(rt.raw() != nullptr);

    /* If adapter only has native GJS builtins (gjs-legacy), run legacy eval test and exit. */
    if ((info.caps & GJS_CAP_VALUE_API) == 0) {
        CHECK((info.caps & GJS_CAP_PROFILER) == 0);
        CHECK((info.caps & GJS_CAP_DEBUGGER) == 0);
        CHECK((info.caps & GJS_CAP_TYPED_ARRAYS) == 0);
        CHECK((info.caps & GJS_CAP_FAST_API) == 0);
        CHECK((info.caps & GJS_CAP_CDP_INSPECTOR) == 0);
        gjs_engine::Context ctx(rt);
        CHECK(ctx.raw() != nullptr);
        CHECK(vt->profiler_start(rt.raw(), "legacy") == GJS_ERR_UNSUPPORTED);
        GjsOwnedString dummy_json{};
        CHECK(vt->profiler_stop(rt.raw(), &dummy_json) == GJS_ERR_UNSUPPORTED);
        CHECK(vt->debugger_eval_inspect(ctx.raw(), "1+1", 3, &dummy_json) == GJS_ERR_UNSUPPORTED);
        CHECK(vt->debugger_get_stack(ctx.raw(), &dummy_json) == GJS_ERR_UNSUPPORTED);
        GjsValueHandle dummy_h = 0;
        CHECK(vt->value_make_uint8_array(ctx.raw(), nullptr, 0, &dummy_h) == GJS_ERR_UNSUPPORTED);
        bool dummy_b = false;
        CHECK(vt->value_instanceof(ctx.raw(), 0, 0, &dummy_b) == GJS_ERR_UNSUPPORTED);
        CHECK(vt->value_make_fast_i64_0(ctx.raw(), "f", fast_i64_counter_fn, &dummy_h) == GJS_ERR_UNSUPPORTED);
        CHECK(vt->object_define_fast_bool_accessor(ctx.raw(), 0, "b", 1, fast_widget_get_visible, nullptr, nullptr, nullptr) == GJS_ERR_UNSUPPORTED);
        CHECK(vt->object_define_fast_i32_accessor(ctx.raw(), 0, "i", 1, fast_widget_get_width, nullptr, nullptr, nullptr) == GJS_ERR_UNSUPPORTED);
        CHECK(vt->object_define_fast_f64_accessor(ctx.raw(), 0, "d", 1, fast_widget_get_opacity, nullptr, nullptr, nullptr) == GJS_ERR_UNSUPPORTED);
        CHECK(vt->value_make_fast_void_method(ctx.raw(), "m", 1, fast_widget_show, nullptr, nullptr, &dummy_h) == GJS_ERR_UNSUPPORTED);
        const char* cdp_req = "{\"id\":1,\"method\":\"Runtime.enable\"}";
        CHECK(vt->inspector_cdp_dispatch(ctx.raw(), cdp_req, std::strlen(cdp_req), &dummy_json) == GJS_ERR_UNSUPPORTED);
        CHECK(vt->context_set_unhandled_rejection_callback(ctx.raw(), cb_unhandled_rejection, nullptr) == GJS_ERR_UNSUPPORTED);
        GjsInspectorCallbacks dummy_cbs{};
        CHECK((info.caps & GJS_CAP_LIVE_CDP_INSPECTOR) == 0);
        CHECK(vt->inspector_attach(ctx.raw(), &dummy_cbs, false) == GJS_ERR_UNSUPPORTED);
        CHECK(vt->inspector_dispatch_message(ctx.raw(), cdp_req, std::strlen(cdp_req)) == GJS_ERR_UNSUPPORTED);
        CHECK(vt->inspector_reset_session(ctx.raw(), false) == GJS_ERR_UNSUPPORTED);
        CHECK(vt->inspector_schedule_pause(ctx.raw(), "test") == GJS_ERR_UNSUPPORTED);
        CHECK(vt->inspector_request_interrupt(ctx.raw(), nullptr, nullptr) == GJS_ERR_UNSUPPORTED);
        const char* code = "const GLib = imports.gi.GLib; if (GLib.MAJOR_VERSION < 2) throw new Error('bad');";
        GjsStatus st = vt->eval_script(ctx.raw(), code, std::strlen(code), "legacy_smoke.js", nullptr);
        CHECK(st == GJS_OK);
        std::cout << "PASS (legacy mode): " << info.engine_name << std::endl;
        return 0;
    }

    CHECK((info.caps & GJS_CAP_PROFILER) != 0);
    CHECK((info.caps & GJS_CAP_DEBUGGER) != 0);
    CHECK((info.caps & GJS_CAP_TYPED_ARRAYS) != 0);
    CHECK((info.caps & GJS_CAP_FAST_API) != 0);
    CHECK((info.caps & GJS_CAP_CDP_INSPECTOR) != 0);

    gjs_engine::Context ctx(rt);
    CHECK(ctx.raw() != nullptr);

    /* 1. Primitives & Strings */
    {
        GjsValueHandle u = 0, n = 0, b = 0, i = 0, d = 0, s = 0;
        CHECK(vt->value_make_undefined(ctx.raw(), &u) == GJS_OK);
        CHECK(vt->value_typeof(ctx.raw(), u) == GJS_VAL_UNDEFINED);
        CHECK(vt->value_make_null(ctx.raw(), &n) == GJS_OK);
        CHECK(vt->value_typeof(ctx.raw(), n) == GJS_VAL_NULL);
        CHECK(vt->value_make_bool(ctx.raw(), true, &b) == GJS_OK);
        bool bv = false;
        CHECK(vt->value_get_bool(ctx.raw(), b, &bv) == GJS_OK && bv);
        CHECK(vt->value_make_i32(ctx.raw(), -123456, &i) == GJS_OK);
        int32_t iv = 0;
        CHECK(vt->value_get_i32(ctx.raw(), i, &iv) == GJS_OK && iv == -123456);
        CHECK(vt->value_make_f64(ctx.raw(), 3.25, &d) == GJS_OK);
        double dv = 0;
        CHECK(vt->value_get_f64(ctx.raw(), d, &dv) == GJS_OK && std::fabs(dv - 3.25) < 1e-9);
        const char* hello = "Hello GJS-V8 \xF0\x9F\x9A\x80";
        CHECK(vt->value_make_string(ctx.raw(), hello, std::strlen(hello), &s) == GJS_OK);
        GjsOwnedString os{};
        CHECK(vt->value_get_string(ctx.raw(), s, &os) == GJS_OK);
        CHECK(gjs_engine::take_owned_string(vt, os) == hello);

        vt->value_release(ctx.raw(), u);
        vt->value_release(ctx.raw(), n);
        vt->value_release(ctx.raw(), b);
        vt->value_release(ctx.raw(), i);
        vt->value_release(ctx.raw(), d);
        vt->value_release(ctx.raw(), s);
    }

    /* 2. Objects, Arrays, Prototypes, Accessors */
    {
        GjsValueHandle obj = 0, arr = 0, val = 0;
        CHECK(vt->value_make_object(ctx.raw(), &obj) == GJS_OK);
        CHECK(vt->value_make_i32(ctx.raw(), 99, &val) == GJS_OK);
        CHECK(vt->object_set_property(ctx.raw(), obj, "answer", val) == GJS_OK);
        bool has = false;
        CHECK(vt->object_has_property(ctx.raw(), obj, "answer", &has) == GJS_OK && has);

        AccessorData acc{vt, 42};
        CHECK(vt->object_define_accessor(ctx.raw(), obj, "dyn", cb_acc_get, cb_acc_set, &acc, nullptr) == GJS_OK);

        GjsValueHandle glob = 0;
        CHECK(vt->context_global(ctx.raw(), &glob) == GJS_OK);
        CHECK(vt->object_set_property(ctx.raw(), glob, "testObj", obj) == GJS_OK);

        const char* script = "testObj.dyn = testObj.dyn + testObj.answer; testObj.dyn;";
        GjsValueHandle res = 0;
        CHECK(vt->eval_script(ctx.raw(), script, std::strlen(script), "acc.js", &res) == GJS_OK);
        int32_t rv = 0;
        CHECK(vt->value_get_i32(ctx.raw(), res, &rv) == GJS_OK && rv == 141);
        CHECK(acc.value == 141);

        CHECK(vt->value_make_array(ctx.raw(), 3, &arr) == GJS_OK);
        CHECK(vt->array_set(ctx.raw(), arr, 2, val) == GJS_OK);
        size_t alen = 0;
        CHECK(vt->array_length(ctx.raw(), arr, &alen) == GJS_OK && alen == 3);
        GjsValueHandle a2 = 0;
        CHECK(vt->array_get(ctx.raw(), arr, 2, &a2) == GJS_OK);
        int32_t a2v = 0;
        CHECK(vt->value_get_i32(ctx.raw(), a2, &a2v) == GJS_OK && a2v == 99);

        vt->value_release(ctx.raw(), a2);
        vt->value_release(ctx.raw(), arr);
        vt->value_release(ctx.raw(), res);
        vt->value_release(ctx.raw(), glob);
        vt->value_release(ctx.raw(), val);
        vt->value_release(ctx.raw(), obj);
    }

    /* 3. Native Functions, Constructors & ES6 Subclassing + value_set_native_ptr */
    {
        AddCallbackData add_data{vt};
        GjsValueHandle fn = 0, ctor = 0, glob = 0;
        CHECK(vt->value_make_function(ctx.raw(), "nativeAdd", cb_add, &add_data, nullptr, &fn) == GJS_OK);
        CHECK(vt->value_make_function(ctx.raw(), "NativeBase", cb_ctor, &add_data, nullptr, &ctor) == GJS_OK);
        CHECK(vt->context_global(ctx.raw(), &glob) == GJS_OK);
        CHECK(vt->object_set_property(ctx.raw(), glob, "nativeAdd", fn) == GJS_OK);
        CHECK(vt->object_set_property(ctx.raw(), glob, "NativeBase", ctor) == GJS_OK);

        const char* sc = "const inst = new NativeBase(5); nativeAdd(inst.scaled, 7);";
        GjsValueHandle res = 0;
        CHECK(vt->eval_script(ctx.raw(), sc, std::strlen(sc), "fn.js", &res) == GJS_OK);
        int32_t rv = 0;
        CHECK(vt->value_get_i32(ctx.raw(), res, &rv) == GJS_OK && rv == 57);

        /* Exception thrown from native callback */
        const char* bad = "nativeAdd(1);";
        GjsStatus st = vt->eval_script(ctx.raw(), bad, std::strlen(bad), "bad.js", nullptr);
        CHECK(st == GJS_ERR_EXCEPTION);
        CHECK(vt->has_exception(ctx.raw()));
        auto ex = gjs_engine::take_exception(vt, ctx.raw());
        CHECK(ex.message.find("add expects 2 arguments") != std::string::npos);

        vt->value_release(ctx.raw(), res);
        vt->value_release(ctx.raw(), glob);
        vt->value_release(ctx.raw(), ctor);
        vt->value_release(ctx.raw(), fn);
    }

    /* 4. Native Objects, value_set_native_ptr & GC Finalization */
    {
        std::atomic<int> fin_count{0};
        constexpr uint64_t kTag = 0xCAFE0001u;
        {
            GjsValueHandle nh = 0;
            auto* nc = new NativeCounter{12345, &fin_count};
            CHECK(vt->value_make_native_object(ctx.raw(), kTag, nc, native_finalizer, nullptr, &nh) == GJS_OK);
            void* ptr = nullptr;
            CHECK(vt->value_get_native_ptr(ctx.raw(), nh, kTag, &ptr) == GJS_OK);
            CHECK(static_cast<NativeCounter*>(ptr)->magic == 12345);
            CHECK(vt->value_get_native_ptr(ctx.raw(), nh, kTag + 1, &ptr) == GJS_ERR_TYPE);
            vt->value_release(ctx.raw(), nh);
        }
        {
            GjsValueHandle plain = 0;
            CHECK(vt->value_make_object(ctx.raw(), &plain) == GJS_OK);
            auto* nc2 = new NativeCounter{67890, &fin_count};
            CHECK(vt->value_set_native_ptr(ctx.raw(), plain, kTag, nc2, native_finalizer, nullptr) == GJS_OK);
            void* ptr = nullptr;
            CHECK(vt->value_get_native_ptr(ctx.raw(), plain, kTag, &ptr) == GJS_OK);
            CHECK(static_cast<NativeCounter*>(ptr)->magic == 67890);
            vt->value_release(ctx.raw(), plain);
        }
        CHECK(vt->runtime_gc(rt.raw(), true) == GJS_OK);
        CHECK(fin_count.load() == 2);
    }

    /* 5. ES Modules, Synthetic Modules, import.meta.url & Dynamic import() */
    {
        ResolverState rs{vt};
        CHECK(vt->set_module_resolver(ctx.raw(), test_module_resolver, &rs) == GJS_OK);

        const char* mod_src = R"(
            import { factor, mul } from './math.mjs';
            import MockGLib, { VERSION_CODE } from 'gi://MockGLib';
            globalThis.__mod_result = mul(factor, 6) + MockGLib.VERSION_CODE + VERSION_CODE;
            globalThis.__meta_url = import.meta.url;
            globalThis.__dyn_done = false;
            import('./math.mjs').then(m => {
                globalThis.__dyn_done = (m.mul(3, 4) === 12);
            });
        )";
        GjsStatus st = vt->eval_module(ctx.raw(), mod_src, std::strlen(mod_src), "file:///virtual/main.mjs", nullptr);
        if (st != GJS_OK) {
            auto ex = gjs_engine::take_exception(vt, ctx.raw());
            std::cerr << "Module error: " << ex.message << "\n" << ex.stack << std::endl;
        }
        CHECK(st == GJS_OK);
        CHECK(vt->drain_microtasks(ctx.raw()) == GJS_OK);

        GjsValueHandle res = 0;
        const char* check_sc = "globalThis.__mod_result === (42 + 286 + 286) && globalThis.__meta_url === 'file:///virtual/main.mjs' && globalThis.__dyn_done === true;";
        CHECK(vt->eval_script(ctx.raw(), check_sc, std::strlen(check_sc), "check_mod.js", &res) == GJS_OK);
        bool ok = false;
        CHECK(vt->value_get_bool(ctx.raw(), res, &ok) == GJS_OK && ok);
        vt->value_release(ctx.raw(), res);

        /* 5b. Nested/cyclic/async top-level-await ESM + dynamic import() + re-entrant eval_script
           (regression test for blur-my-shell@aunetx V8 SIGTRAP & SpiderMonkey SIGSEGV) */
        AddCallbackData re_data{vt};
        GjsValueHandle re_fn = 0, glob = 0;
        CHECK(vt->value_make_function(ctx.raw(), "__reentrantHelper", cb_reentrant_eval_helper, &re_data, nullptr, &re_fn) == GJS_OK);
        CHECK(vt->context_global(ctx.raw(), &glob) == GJS_OK);
        CHECK(vt->object_set_property(ctx.raw(), glob, "__reentrantHelper", re_fn) == GJS_OK);

        const char* async_entry = R"(
            const parentMod = await import('./async_parent.mjs');
            const parentMod2 = await import('./async_parent.mjs');
            globalThis.__async_esm_total = parentMod.total;
            globalThis.__async_esm_same = (parentMod === parentMod2);
        )";
        GjsStatus ast = vt->eval_module(ctx.raw(), async_entry, std::strlen(async_entry),
                                        "file:///virtual/async_entry.mjs", nullptr);
        if (ast != GJS_OK) {
            auto ex = gjs_engine::take_exception(vt, ctx.raw());
            std::cerr << "Async ESM error: " << ex.message << "\n" << ex.stack << std::endl;
        }
        CHECK(ast == GJS_OK);
        CHECK(vt->drain_microtasks(ctx.raw()) == GJS_OK);

        GjsValueHandle ares = 0;
        const char* acheck = "globalThis.__async_esm_total === (43 + 44 + 42) && globalThis.__async_esm_same === true;";
        CHECK(vt->eval_script(ctx.raw(), acheck, std::strlen(acheck), "check_async_esm.js", &ares) == GJS_OK);
        bool aok = false;
        CHECK(vt->value_get_bool(ctx.raw(), ares, &aok) == GJS_OK && aok);

        vt->value_release(ctx.raw(), ares);
        vt->value_release(ctx.raw(), glob);
        vt->value_release(ctx.raw(), re_fn);
    }

    /* 6. Promises & Microtasks */
    {
        GjsValueHandle p = 0, res_fn = 0, rej_fn = 0, glob = 0;
        CHECK(vt->promise_new(ctx.raw(), &p, &res_fn, &rej_fn) == GJS_OK);
        CHECK(vt->value_typeof(ctx.raw(), p) == GJS_VAL_PROMISE);
        CHECK(vt->context_global(ctx.raw(), &glob) == GJS_OK);
        CHECK(vt->object_set_property(ctx.raw(), glob, "__p", p) == GJS_OK);

        const char* ps = "globalThis.__p_val = 0; __p.then(v => { globalThis.__p_val = v + 1; });";
        CHECK(vt->eval_script(ctx.raw(), ps, std::strlen(ps), "p.js", nullptr) == GJS_OK);

        GjsValueHandle v41 = 0;
        CHECK(vt->value_make_i32(ctx.raw(), 41, &v41) == GJS_OK);
        CHECK(vt->value_call(ctx.raw(), res_fn, 0, 1, &v41, nullptr) == GJS_OK);
        CHECK(vt->drain_microtasks(ctx.raw()) == GJS_OK);

        GjsValueHandle out = 0;
        CHECK(vt->eval_script(ctx.raw(), "globalThis.__p_val", 18, "p2.js", &out) == GJS_OK);
        int32_t pv = 0;
        CHECK(vt->value_get_i32(ctx.raw(), out, &pv) == GJS_OK && pv == 42);

        vt->value_release(ctx.raw(), out);
        vt->value_release(ctx.raw(), v41);
        vt->value_release(ctx.raw(), glob);
        vt->value_release(ctx.raw(), rej_fn);
        vt->value_release(ctx.raw(), res_fn);
        vt->value_release(ctx.raw(), p);
    }

    /* 7. Cross-Context Handle Rejection (GJS_ERR_CROSS_ENGINE) */
    {
        gjs_engine::Context ctx2(rt);
        CHECK(ctx2.raw() != nullptr);
        GjsValueHandle h2 = 0;
        CHECK(vt->value_make_i32(ctx2.raw(), 77, &h2) == GJS_OK);
        int32_t out = 0;
        CHECK(vt->value_get_i32(ctx.raw(), h2, &out) == GJS_ERR_CROSS_ENGINE);
        CHECK(vt->value_retain(ctx.raw(), h2) == GJS_ERR_CROSS_ENGINE);
        vt->value_release(ctx2.raw(), h2);
    }

    /* 8. ABI v2: Uint8Array */
    {
        const uint8_t payload[] = {0x00, 0x01, 0x7F, 0x80, 0xFE, 0xFF};
        GjsValueHandle u8 = 0, empty_u8 = 0, sub_u8 = 0, plain_arr = 0;
        CHECK(vt->value_make_uint8_array(ctx.raw(), payload, sizeof(payload), &u8) == GJS_OK);
        CHECK(vt->value_typeof(ctx.raw(), u8) == GJS_VAL_UINT8_ARRAY);

        GjsOwnedBytes ob{};
        CHECK(vt->value_get_uint8_array(ctx.raw(), u8, &ob) == GJS_OK);
        auto got = gjs_engine::take_owned_bytes(vt, ob);
        CHECK(got.size() == sizeof(payload));
        CHECK(std::memcmp(got.data(), payload, sizeof(payload)) == 0);

        /* Empty Uint8Array */
        CHECK(vt->value_make_uint8_array(ctx.raw(), nullptr, 0, &empty_u8) == GJS_OK);
        CHECK(vt->value_typeof(ctx.raw(), empty_u8) == GJS_VAL_UINT8_ARRAY);
        GjsOwnedBytes ob_empty{};
        CHECK(vt->value_get_uint8_array(ctx.raw(), empty_u8, &ob_empty) == GJS_OK);
        auto got_empty = gjs_engine::take_owned_bytes(vt, ob_empty);
        CHECK(got_empty.empty());

        /* Subarray with non-zero byteOffset */
        const char* sub_sc = "new Uint8Array([10, 20, 30, 40, 50]).subarray(1, 4)";
        CHECK(vt->eval_script(ctx.raw(), sub_sc, std::strlen(sub_sc), "u8_sub.js", &sub_u8) == GJS_OK);
        CHECK(vt->value_typeof(ctx.raw(), sub_u8) == GJS_VAL_UINT8_ARRAY);
        GjsOwnedBytes ob_sub{};
        CHECK(vt->value_get_uint8_array(ctx.raw(), sub_u8, &ob_sub) == GJS_OK);
        auto got_sub = gjs_engine::take_owned_bytes(vt, ob_sub);
        CHECK(got_sub.size() == 3 && got_sub[0] == 20 && got_sub[1] == 30 && got_sub[2] == 40);

        /* Non-Uint8Array must return GJS_ERR_TYPE */
        CHECK(vt->value_make_array(ctx.raw(), 2, &plain_arr) == GJS_OK);
        CHECK(vt->value_typeof(ctx.raw(), plain_arr) == GJS_VAL_ARRAY);
        GjsOwnedBytes ob_bad{};
        CHECK(vt->value_get_uint8_array(ctx.raw(), plain_arr, &ob_bad) == GJS_ERR_TYPE);

        vt->value_release(ctx.raw(), plain_arr);
        vt->value_release(ctx.raw(), sub_u8);
        vt->value_release(ctx.raw(), empty_u8);
        vt->value_release(ctx.raw(), u8);
    }

    /* 9. ABI v2: value_instanceof */
    {
        const char* cls_sc =
            "globalThis.__Base = class Base {};\n"
            "globalThis.__Sub = class Sub extends globalThis.__Base {};\n"
            "globalThis.__subInst = new globalThis.__Sub();\n"
            "globalThis.__plainInst = {};\n";
        CHECK(vt->eval_script(ctx.raw(), cls_sc, std::strlen(cls_sc), "inst.js", nullptr) == GJS_OK);

        GjsValueHandle glob = 0, base_c = 0, sub_c = 0, sub_i = 0, plain_i = 0, num_i = 0;
        CHECK(vt->context_global(ctx.raw(), &glob) == GJS_OK);
        CHECK(vt->object_get_property(ctx.raw(), glob, "__Base", &base_c) == GJS_OK);
        CHECK(vt->object_get_property(ctx.raw(), glob, "__Sub", &sub_c) == GJS_OK);
        CHECK(vt->object_get_property(ctx.raw(), glob, "__subInst", &sub_i) == GJS_OK);
        CHECK(vt->object_get_property(ctx.raw(), glob, "__plainInst", &plain_i) == GJS_OK);
        CHECK(vt->value_make_i32(ctx.raw(), 42, &num_i) == GJS_OK);

        bool res = false;
        CHECK(vt->value_instanceof(ctx.raw(), sub_i, sub_c, &res) == GJS_OK && res);
        CHECK(vt->value_instanceof(ctx.raw(), sub_i, base_c, &res) == GJS_OK && res);
        CHECK(vt->value_instanceof(ctx.raw(), plain_i, base_c, &res) == GJS_OK && !res);
        CHECK(vt->value_instanceof(ctx.raw(), num_i, base_c, &res) == GJS_OK && !res);
        CHECK(vt->value_instanceof(ctx.raw(), sub_i, num_i, &res) == GJS_ERR_TYPE);

        vt->value_release(ctx.raw(), num_i);
        vt->value_release(ctx.raw(), plain_i);
        vt->value_release(ctx.raw(), sub_i);
        vt->value_release(ctx.raw(), sub_c);
        vt->value_release(ctx.raw(), base_c);
        vt->value_release(ctx.raw(), glob);
    }

    /* 10. ABI v2: CPU Profiler */
    {
        CHECK(vt->profiler_start(rt.raw(), "abi-conformance-prof") == GJS_OK);
        const char* work =
            "function hotWork(n) { let acc = 0; for (let i = 0; i < n; ++i) acc = (acc + i) | 0; return acc; }\n"
            "hotWork(250000);\n";
        GjsValueHandle wres = 0;
        CHECK(vt->eval_script(ctx.raw(), work, std::strlen(work), "prof_work.js", &wres) == GJS_OK);
        vt->value_release(ctx.raw(), wres);

        GjsOwnedString prof_json_raw{};
        CHECK(vt->profiler_stop(rt.raw(), &prof_json_raw) == GJS_OK);
        std::string prof_json = gjs_engine::take_owned_string(vt, prof_json_raw);
        CHECK(prof_json.find("\"nodes\"") != std::string::npos);
        CHECK(prof_json.find("\"startTime\"") != std::string::npos);
        CHECK(prof_json.find("\"endTime\"") != std::string::npos);
        CHECK(prof_json.find("\"samples\"") != std::string::npos);
        CHECK(prof_json.find("\"timeDeltas\"") != std::string::npos);
        CHECK(prof_json.find("\"callFrame\"") != std::string::npos);
        CHECK(prof_json.find("\"functionName\"") != std::string::npos);
        CHECK(validate_json_in_js(vt, ctx.raw(), prof_json));
    }

    /* 11. ABI v2: Debugger eval_inspect & get_stack */
    {
        const char* expr = "({ answer: 42, greeting: 'hello' })";
        GjsOwnedString inspect_raw{};
        CHECK(vt->debugger_eval_inspect(ctx.raw(), expr, std::strlen(expr), &inspect_raw) == GJS_OK);
        std::string inspect_json = gjs_engine::take_owned_string(vt, inspect_raw);
        CHECK(inspect_json.find("\"type\":\"object\"") != std::string::npos);
        CHECK(inspect_json.find("\"answer\"") != std::string::npos);
        CHECK(inspect_json.find("\"greeting\"") != std::string::npos);
        CHECK(validate_json_in_js(vt, ctx.raw(), inspect_json));

        StackCaptureData scd{vt, {}};
        GjsValueHandle cap_fn = 0, glob = 0, res = 0;
        CHECK(vt->value_make_function(ctx.raw(), "captureStack", cb_capture_stack, &scd, nullptr, &cap_fn) == GJS_OK);
        CHECK(vt->context_global(ctx.raw(), &glob) == GJS_OK);
        CHECK(vt->object_set_property(ctx.raw(), glob, "captureStack", cap_fn) == GJS_OK);

        const char* stack_sc =
            "function innerFrame() { return captureStack(); }\n"
            "function outerFrame() { return innerFrame(); }\n"
            "outerFrame();\n";
        CHECK(vt->eval_script(ctx.raw(), stack_sc, std::strlen(stack_sc), "stack_test.js", &res) == GJS_OK);
        CHECK(!scd.captured_json.empty());
        CHECK(scd.captured_json.find("\"frames\"") != std::string::npos);
        CHECK(scd.captured_json.find("innerFrame") != std::string::npos);
        CHECK(scd.captured_json.find("outerFrame") != std::string::npos);
        CHECK(validate_json_in_js(vt, ctx.raw(), scd.captured_json));

        vt->value_release(ctx.raw(), res);
        vt->value_release(ctx.raw(), glob);
        vt->value_release(ctx.raw(), cap_fn);
    }

    /* 12. ABI v3: V8 Fast API 100k Hot Loop, Fast Primitive Accessors, Fast Void Method & CDP */
    {
        /* 12a. value_make_fast_i64_0 100k hot loop */
        g_fast_i64_counter.store(0, std::memory_order_relaxed);
        GjsValueHandle fast_fn = 0, glob = 0, res = 0;
        CHECK(vt->value_make_fast_i64_0(ctx.raw(), "fastCounter", fast_i64_counter_fn, &fast_fn) == GJS_OK);
        CHECK(vt->value_typeof(ctx.raw(), fast_fn) == GJS_VAL_FUNCTION);
        CHECK(vt->context_global(ctx.raw(), &glob) == GJS_OK);
        CHECK(vt->object_set_property(ctx.raw(), glob, "fastCounter", fast_fn) == GJS_OK);

        const char* hot_i64 =
            "function hotLoop100k() {\n"
            "  let last = 0;\n"
            "  for (let i = 0; i < 100000; i++) { last = fastCounter(); }\n"
            "  return last;\n"
            "}\n"
            "hotLoop100k();\n";
        CHECK(vt->eval_script(ctx.raw(), hot_i64, std::strlen(hot_i64), "hot_fast_i64.js", &res) == GJS_OK);
        double last_v = 0.0;
        CHECK(vt->value_get_f64(ctx.raw(), res, &last_v) == GJS_OK);
        CHECK(static_cast<int64_t>(last_v) == 100000);
        CHECK(g_fast_i64_counter.load(std::memory_order_relaxed) == 100000);

        vt->value_release(ctx.raw(), res);
        vt->value_release(ctx.raw(), fast_fn);

        /* 12b. Fast bool/i32/f64 accessors on prototype + fast void method (native + subclass receivers) */
        constexpr uint64_t kWidgetTag = 0x57494447ull;
        GjsValueHandle proto = 0, w1 = 0, w2 = 0, show_fn = 0;
        CHECK(vt->value_make_object(ctx.raw(), &proto) == GJS_OK);
        int32_t width_bias = 5;
        int32_t show_step = 2;
        CHECK(vt->object_define_fast_bool_accessor(
                  ctx.raw(), proto, "visible", kWidgetTag,
                  fast_widget_get_visible, fast_widget_set_visible, nullptr, nullptr) == GJS_OK);
        CHECK(vt->object_define_fast_i32_accessor(
                  ctx.raw(), proto, "width", kWidgetTag,
                  fast_widget_get_width, fast_widget_set_width, &width_bias, nullptr) == GJS_OK);
        CHECK(vt->object_define_fast_f64_accessor(
                  ctx.raw(), proto, "opacity", kWidgetTag,
                  fast_widget_get_opacity, fast_widget_set_opacity, nullptr, nullptr) == GJS_OK);
        CHECK(vt->value_make_fast_void_method(
                  ctx.raw(), "show", kWidgetTag,
                  fast_widget_show, &show_step, nullptr, &show_fn) == GJS_OK);
        CHECK(vt->object_set_property(ctx.raw(), proto, "show", show_fn) == GJS_OK);

        auto* nw1 = new FastNativeWidget{};
        CHECK(vt->value_make_native_object(ctx.raw(), kWidgetTag, nw1, fast_widget_finalizer, nullptr, &w1) == GJS_OK);
        CHECK(vt->object_set_prototype(ctx.raw(), w1, proto) == GJS_OK);

        /* Also test plain object with value_set_native_ptr (ES6 subclass path) */
        auto* nw2 = new FastNativeWidget{};
        CHECK(vt->value_make_object(ctx.raw(), &w2) == GJS_OK);
        CHECK(vt->value_set_native_ptr(ctx.raw(), w2, kWidgetTag, nw2, fast_widget_finalizer, nullptr) == GJS_OK);
        CHECK(vt->object_set_prototype(ctx.raw(), w2, proto) == GJS_OK);

        CHECK(vt->object_set_property(ctx.raw(), glob, "fastW1", w1) == GJS_OK);
        CHECK(vt->object_set_property(ctx.raw(), glob, "fastW2", w2) == GJS_OK);
        CHECK(vt->object_set_property(ctx.raw(), glob, "fastProto", proto) == GJS_OK);

        const char* fast_prop_sc =
            "function driveWidgets(a, b) {\n"
            "  a.visible = true;\n"
            "  a.width = 200;\n"
            "  a.opacity = 0.75;\n"
            "  for (let i = 0; i < 20000; i++) a.show();\n"
            "  b.visible = true;\n"
            "  b.width = 300;\n"
            "  b.opacity = 0.25;\n"
            "  for (let i = 0; i < 1000; i++) b.show();\n"
            "  return a.visible === true && a.width === 205 && Math.abs(a.opacity - 0.75) < 1e-9 &&\n"
            "         b.visible === true && b.width === 305 && Math.abs(b.opacity - 0.25) < 1e-9;\n"
            "}\n"
            "driveWidgets(fastW1, fastW2);\n";
        GjsValueHandle prop_res = 0;
        CHECK(vt->eval_script(ctx.raw(), fast_prop_sc, std::strlen(fast_prop_sc), "fast_props.js", &prop_res) == GJS_OK);
        bool prop_ok = false;
        CHECK(vt->value_get_bool(ctx.raw(), prop_res, &prop_ok) == GJS_OK && prop_ok);
        CHECK(nw1->show_calls == 40000);
        CHECK(nw2->show_calls == 2000);

        /* Mismatched receiver must throw TypeError */
        const char* bad_recv_sc =
            "let threw1 = false, threw2 = false;\n"
            "try { fastProto.show.call({}); } catch (e) { threw1 = (e instanceof TypeError); }\n"
            "try { Object.getOwnPropertyDescriptor(fastProto, 'width').get.call({}); } catch (e) { threw2 = (e instanceof TypeError); }\n"
            "threw1 && threw2;\n";
        GjsValueHandle bad_res = 0;
        CHECK(vt->eval_script(ctx.raw(), bad_recv_sc, std::strlen(bad_recv_sc), "fast_bad_recv.js", &bad_res) == GJS_OK);
        bool bad_ok = false;
        CHECK(vt->value_get_bool(ctx.raw(), bad_res, &bad_ok) == GJS_OK && bad_ok);

        vt->value_release(ctx.raw(), bad_res);
        vt->value_release(ctx.raw(), prop_res);
        vt->value_release(ctx.raw(), w2);
        vt->value_release(ctx.raw(), w1);
        vt->value_release(ctx.raw(), show_fn);
        vt->value_release(ctx.raw(), proto);
        vt->value_release(ctx.raw(), glob);

        /* 12c. Real CDP Inspector: Runtime.enable, Debugger.enable, Runtime.evaluate, HeapProfiler.collectGarbage */
        std::string cdp_resp;
        CHECK(gjs_engine::cdp_dispatch(vt, ctx.raw(), "{\"id\":1,\"method\":\"Runtime.enable\"}", &cdp_resp) == GJS_OK);
        CHECK(cdp_resp.find("\"id\":1") != std::string::npos);
        CHECK(validate_json_in_js(vt, ctx.raw(), cdp_resp));

        CHECK(gjs_engine::cdp_dispatch(vt, ctx.raw(), "{\"id\":2,\"method\":\"Debugger.enable\"}", &cdp_resp) == GJS_OK);
        CHECK(cdp_resp.find("\"id\":2") != std::string::npos);
        CHECK(cdp_resp.find("debuggerId") != std::string::npos);
        CHECK(validate_json_in_js(vt, ctx.raw(), cdp_resp));

        CHECK(gjs_engine::cdp_dispatch(
                  vt, ctx.raw(),
                  "{\"id\":3,\"method\":\"Runtime.evaluate\",\"params\":{\"expression\":\"21 * 2\"}}",
                  &cdp_resp) == GJS_OK);
        CHECK(cdp_resp.find("\"id\":3") != std::string::npos);
        CHECK(cdp_resp.find("42") != std::string::npos);
        CHECK(validate_json_in_js(vt, ctx.raw(), cdp_resp));

        CHECK(gjs_engine::cdp_dispatch(
                  vt, ctx.raw(),
                  "{\"id\":4,\"method\":\"HeapProfiler.collectGarbage\"}",
                  &cdp_resp) == GJS_OK);
        CHECK(cdp_resp.find("\"id\":4") != std::string::npos);
        CHECK(validate_json_in_js(vt, ctx.raw(), cdp_resp));
    }

    /* 13. M3 Hot-Path Slab Reuse, Stale Handle Rejection & Zero Live Handles */
    {
        GjsValueHandle h1 = 0;
        CHECK(vt->value_make_i32(ctx.raw(), 111, &h1) == GJS_OK);
        vt->value_release(ctx.raw(), h1);

        int32_t stale_val = 0;
        CHECK(vt->value_get_i32(ctx.raw(), h1, &stale_val) == GJS_ERR_INVALID_ARG);
        CHECK(vt->value_retain(ctx.raw(), h1) == GJS_ERR_INVALID_ARG);

        /* Reallocate into the freed slot — generation MUST change so h1 stays invalid! */
        GjsValueHandle h2 = 0;
        CHECK(vt->value_make_i32(ctx.raw(), 222, &h2) == GJS_OK);
        CHECK(h2 != h1);
        CHECK(vt->value_get_i32(ctx.raw(), h1, &stale_val) == GJS_ERR_INVALID_ARG);
        /* Stale release of h1 must NOT affect h2! */
        vt->value_release(ctx.raw(), h1);
        int32_t live_val = 0;
        CHECK(vt->value_get_i32(ctx.raw(), h2, &live_val) == GJS_OK && live_val == 222);
        vt->value_release(ctx.raw(), h2);

        /* Stress slab allocation & free-list reuse across 2000 handles */
        std::vector<GjsValueHandle> batch;
        batch.reserve(512);
        for (int round = 0; round < 4; ++round) {
            batch.clear();
            for (int k = 0; k < 512; ++k) {
                GjsValueHandle h = 0;
                CHECK(vt->value_make_i32(ctx.raw(), round * 1000 + k, &h) == GJS_OK);
                batch.push_back(h);
            }
            for (int k = 0; k < 512; ++k) {
                int32_t v = 0;
                CHECK(vt->value_get_i32(ctx.raw(), batch[k], &v) == GJS_OK);
                CHECK(v == round * 1000 + k);
            }
            for (GjsValueHandle h : batch) {
                vt->value_release(ctx.raw(), h);
            }
        }
    }

    /* 14. ABI v4: Unhandled Promise Rejection Callback */
    {
        UnhandledRejectionCollector col{};
        CHECK(vt->context_set_unhandled_rejection_callback(
                  ctx.raw(), cb_unhandled_rejection, &col) == GJS_OK);

        /* 14a. Handled rejections (immediate .catch and async try/catch) must NOT fire */
        const char* handled_sc =
            "const p1 = Promise.reject(new Error('handled-sync'));\n"
            "p1.catch(() => {});\n"
            "(async () => {\n"
            "  const p2 = new Promise((_, rej) => rej('handled-async'));\n"
            "  try { await p2; } catch (_e) {}\n"
            "})();\n";
        CHECK(vt->eval_script(ctx.raw(), handled_sc, std::strlen(handled_sc), "rej_handled.js", nullptr) == GJS_OK);
        CHECK(vt->drain_microtasks(ctx.raw()) == GJS_OK);
        CHECK(col.records.empty());

        /* 14b. Unhandled rejection must fire EXACTLY ONCE with reason & stack */
        const char* unhandled_sc =
            "function triggerRejection() {\n"
            "  Promise.resolve().then(() => Promise.reject(new Error('unhandled-abi-v4')));\n"
            "}\n"
            "triggerRejection();\n";
        CHECK(vt->eval_script(ctx.raw(), unhandled_sc, std::strlen(unhandled_sc), "rej_unhandled.js", nullptr) == GJS_OK);
        CHECK(vt->drain_microtasks(ctx.raw()) == GJS_OK);
        CHECK(col.records.size() == 1);
        CHECK(col.records[0].reason.find("unhandled-abi-v4") != std::string::npos);
        CHECK(!col.records[0].stack.empty());

        /* Subsequent drain must NOT re-emit the same rejection */
        CHECK(vt->drain_microtasks(ctx.raw()) == GJS_OK);
        CHECK(col.records.size() == 1);

        /* Clearing callback with NULL must succeed */
        CHECK(vt->context_set_unhandled_rejection_callback(ctx.raw(), nullptr, nullptr) == GJS_OK);
    }

    /* 14b. ABI v5: Live Bidirectional CDP Inspector (notifications, pause, step, resume) */
    if ((info.caps & GJS_CAP_LIVE_CDP_INSPECTOR) != 0) {
        struct LiveCdpTestState {
            std::vector<std::string> sent;
            std::vector<std::string> scripted_pause_cmds;
            size_t cmd_idx = 0;
            std::string current_buf;
            bool ran_if_waiting = false;
        };
        LiveCdpTestState lstate{};
        lstate.scripted_pause_cmds.push_back("{\"id\":101,\"method\":\"Debugger.stepOver\"}");
        lstate.scripted_pause_cmds.push_back("{\"id\":102,\"method\":\"Debugger.resume\"}");

        auto send_cb = [](const char* msg, size_t len, void* ud) {
            auto* st = static_cast<LiveCdpTestState*>(ud);
            st->sent.emplace_back(msg, len);
        };
        auto wait_cb = [](const char** out_msg, size_t* out_len, void* ud) -> bool {
            auto* st = static_cast<LiveCdpTestState*>(ud);
            if (st->cmd_idx >= st->scripted_pause_cmds.size()) {
                *out_msg = nullptr;
                *out_len = 0;
                return false;
            }
            st->current_buf = st->scripted_pause_cmds[st->cmd_idx++];
            *out_msg = st->current_buf.data();
            *out_len = st->current_buf.size();
            return true;
        };
        auto run_if_waiting_cb = [](void* ud) {
            static_cast<LiveCdpTestState*>(ud)->ran_if_waiting = true;
        };

        GjsInspectorCallbacks cbs{};
        cbs.send_message = send_cb;
        cbs.wait_for_message = wait_cb;
        cbs.run_if_waiting_for_debugger = run_if_waiting_cb;
        cbs.userdata = &lstate;

        CHECK(vt->inspector_attach(ctx.raw(), &cbs, /*wait_for_debugger=*/true) == GJS_OK);
        const char* m_rt = "{\"id\":10,\"method\":\"Runtime.enable\"}";
        const char* m_dbg = "{\"id\":11,\"method\":\"Debugger.enable\"}";
        const char* m_run = "{\"id\":12,\"method\":\"Runtime.runIfWaitingForDebugger\"}";
        CHECK(vt->inspector_dispatch_message(ctx.raw(), m_rt, std::strlen(m_rt)) == GJS_OK);
        CHECK(vt->inspector_dispatch_message(ctx.raw(), m_dbg, std::strlen(m_dbg)) == GJS_OK);
        CHECK(vt->inspector_dispatch_message(ctx.raw(), m_run, std::strlen(m_run)) == GJS_OK);
        CHECK(lstate.ran_if_waiting);

        const char* dbg_sc = "let a = 20;\nlet b = a + 22;\nb;\n";
        GjsValueHandle dbg_res = 0;
        CHECK(vt->eval_script(ctx.raw(), dbg_sc, std::strlen(dbg_sc), "live_cdp_abi_v5.js", &dbg_res) == GJS_OK);
        int32_t dbg_val = 0;
        CHECK(vt->value_get_i32(ctx.raw(), dbg_res, &dbg_val) == GJS_OK && dbg_val == 42);
        vt->value_release(ctx.raw(), dbg_res);

        bool saw_ctx_created = false;
        bool saw_script_parsed = false;
        int paused_count = 0;
        int resumed_count = 0;
        for (const auto& frame : lstate.sent) {
            if (frame.find("Runtime.executionContextCreated") != std::string::npos) saw_ctx_created = true;
            if (frame.find("Debugger.scriptParsed") != std::string::npos &&
                frame.find("live_cdp_abi_v5.js") != std::string::npos) saw_script_parsed = true;
            if (frame.find("Debugger.paused") != std::string::npos) paused_count++;
            if (frame.find("Debugger.resumed") != std::string::npos) resumed_count++;
        }
        CHECK(saw_ctx_created);
        CHECK(saw_script_parsed);
        CHECK(paused_count >= 2); /* initial break + post-stepOver pause */
        CHECK(resumed_count >= 2);
        CHECK(lstate.cmd_idx == 2);

        CHECK(vt->inspector_reset_session(ctx.raw(), false) == GJS_OK);
        vt->inspector_detach(ctx.raw());
    } else {
        GjsInspectorCallbacks dummy_cbs{};
        CHECK(vt->inspector_attach(ctx.raw(), &dummy_cbs, false) == GJS_ERR_UNSUPPORTED);
    }

    /* 15. Memory Stats & Stack Trace */
    {
        const char* err_sc = "function boom() { throw new TypeError('kaboom'); }\nboom();\n";
        CHECK(vt->eval_script(ctx.raw(), err_sc, std::strlen(err_sc), "boom.js", nullptr) == GJS_ERR_EXCEPTION);
        auto ex = gjs_engine::take_exception(vt, ctx.raw());
        CHECK(ex.message.find("kaboom") != std::string::npos);
        CHECK(ex.stack.find("boom") != std::string::npos);

        GjsMemoryStats stats{};
        CHECK(vt->runtime_memory_stats(rt.raw(), &stats) == GJS_OK);
        CHECK(stats.gc_count >= 1);
        CHECK(stats.live_handles == 0);
        std::cout << "  Heap used: " << stats.used_heap_bytes
                  << " B, total: " << stats.total_heap_bytes
                  << " B, live handles: " << stats.live_handles << std::endl;
    }

    std::cout << "ALL ABI TESTS PASSED: " << info.engine_name << " (" << info.engine_version << ")"
              << std::endl;
    return 0;
}
