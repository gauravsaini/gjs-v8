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
        gjs_engine::Context ctx(rt);
        CHECK(ctx.raw() != nullptr);
        const char* code = "const GLib = imports.gi.GLib; if (GLib.MAJOR_VERSION < 2) throw new Error('bad');";
        GjsStatus st = vt->eval_script(ctx.raw(), code, std::strlen(code), "legacy_smoke.js", nullptr);
        CHECK(st == GJS_OK);
        std::cout << "PASS (legacy mode): " << info.engine_name << std::endl;
        return 0;
    }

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

    /* 8. Memory Stats & Stack Trace */
    {
        const char* err_sc = "function boom() { throw new TypeError('kaboom'); }\nboom();\n";
        CHECK(vt->eval_script(ctx.raw(), err_sc, std::strlen(err_sc), "boom.js", nullptr) == GJS_ERR_EXCEPTION);
        auto ex = gjs_engine::take_exception(vt, ctx.raw());
        CHECK(ex.message.find("kaboom") != std::string::npos);
        CHECK(ex.stack.find("boom") != std::string::npos);

        GjsMemoryStats stats{};
        CHECK(vt->runtime_memory_stats(rt.raw(), &stats) == GJS_OK);
        CHECK(stats.gc_count >= 1);
        std::cout << "  Heap used: " << stats.used_heap_bytes
                  << " B, total: " << stats.total_heap_bytes
                  << " B, live handles: " << stats.live_handles << std::endl;
    }

    std::cout << "ALL ABI TESTS PASSED: " << info.engine_name << " (" << info.engine_version << ")"
              << std::endl;
    return 0;
}
