/*
 * GJS-V8 C++ Adapter retaining existing GNOME GJS 1.86 (libgjs.so.0) C++ integration.
 *
 * Wraps GjsContext behind GjsEngineVTable so existing GNOME applications and
 * GJS scripts remain runnable unchanged as a fallback & oracle during migration.
 */

#include "gjs_engine_abi.h"

#include <gjs/gjs.h>
#include <glib.h>
#include <glib/gstdio.h>

#include <cstdlib>
#include <cstring>
#include <string>

namespace {

GjsOwnedString make_owned_string(const std::string& s) {
    char* buf = static_cast<char*>(std::malloc(s.size() + 1));
    if (!buf) return GjsOwnedString{nullptr, 0};
    if (!s.empty()) std::memcpy(buf, s.data(), s.size());
    buf[s.size()] = '\0';
    return GjsOwnedString{buf, s.size()};
}

struct LegacyRuntime {
    uint64_t gc_count = 0;
    bool diagnostics = false;
};

struct LegacyContext {
    LegacyRuntime* rt = nullptr;
    GjsContext* gjs = nullptr;
    bool has_exc = false;
    std::string exc_message;
};

LegacyRuntime* lrt(GjsEngineRuntime* r) { return reinterpret_cast<LegacyRuntime*>(r); }
LegacyContext* lctx(GjsEngineContext* c) { return reinterpret_cast<LegacyContext*>(c); }

void legacy_get_engine_info(GjsEngineInfo* out_info) {
    if (!out_info) return;
    out_info->abi_version = GJS_ENGINE_ABI_VERSION;
    out_info->kind = GJS_ENGINE_GJS_LEGACY;
    out_info->caps = GJS_CAP_ESM | GJS_CAP_PROMISES | GJS_CAP_NATIVE_GJS_BUILTINS;
    out_info->engine_name = "GJS Legacy (libgjs + SpiderMonkey)";
    out_info->engine_version = gjs_get_js_version();
}

void legacy_free_string(GjsOwnedString str) {
    if (str.data) std::free(str.data);
}

void legacy_free_bytes(GjsOwnedBytes bytes) {
    if (bytes.data) std::free(bytes.data);
}

GjsStatus legacy_runtime_create(const GjsRuntimeConfig* config, GjsEngineRuntime** out_rt) {
    if (!out_rt) return GJS_ERR_INVALID_ARG;
    auto* rt = new LegacyRuntime();
    rt->diagnostics = config ? config->enable_diagnostics : false;
    *out_rt = reinterpret_cast<GjsEngineRuntime*>(rt);
    return GJS_OK;
}

void legacy_runtime_destroy(GjsEngineRuntime* r) {
    delete lrt(r);
}

GjsStatus legacy_runtime_gc(GjsEngineRuntime* r, bool /*full*/) {
    auto* rt = lrt(r);
    if (!rt) return GJS_ERR_INVALID_ARG;
    GjsContext* cur = gjs_context_get_current();
    if (cur) {
        gjs_context_gc(cur);
    }
    rt->gc_count++;
    return GJS_OK;
}

GjsStatus legacy_runtime_memory_stats(GjsEngineRuntime* r, GjsMemoryStats* out_stats) {
    auto* rt = lrt(r);
    if (!rt || !out_stats) return GJS_ERR_INVALID_ARG;
    std::memset(out_stats, 0, sizeof(*out_stats));
    out_stats->gc_count = rt->gc_count;
    return GJS_OK;
}

GjsStatus legacy_context_create(GjsEngineRuntime* r, GjsEngineContext** out_ctx) {
    auto* rt = lrt(r);
    if (!rt || !out_ctx) return GJS_ERR_INVALID_ARG;
    auto* ctx = new LegacyContext();
    ctx->rt = rt;
    ctx->gjs = gjs_context_new();
    if (!ctx->gjs) {
        delete ctx;
        return GJS_ERR_INTERNAL;
    }
    *out_ctx = reinterpret_cast<GjsEngineContext*>(ctx);
    return GJS_OK;
}

void legacy_context_destroy(GjsEngineContext* c) {
    auto* ctx = lctx(c);
    if (!ctx) return;
    if (ctx->gjs) {
        g_object_unref(ctx->gjs);
        ctx->gjs = nullptr;
    }
    delete ctx;
}

GjsStatus legacy_eval_script(GjsEngineContext* c, const char* source, size_t len,
                             const char* filename, GjsValueHandle* /*out_result*/) {
    auto* ctx = lctx(c);
    if (!ctx || !ctx->gjs || !source) return GJS_ERR_INVALID_ARG;
    ctx->has_exc = false;
    ctx->exc_message.clear();

    GError* error = nullptr;
    int exit_status = 0;
    bool ok = gjs_context_eval(ctx->gjs, source, static_cast<gssize>(len),
                               filename ? filename : "<eval>", &exit_status, &error);
    if (!ok) {
        ctx->has_exc = true;
        ctx->exc_message = error && error->message ? error->message : "GJS eval error";
        if (error) g_error_free(error);
        return GJS_ERR_EXCEPTION;
    }
    return GJS_OK;
}

GjsStatus legacy_eval_module(GjsEngineContext* c, const char* source, size_t len,
                             const char* specifier, GjsValueHandle* /*out_result*/) {
    auto* ctx = lctx(c);
    if (!ctx || !ctx->gjs || !source || !specifier) return GJS_ERR_INVALID_ARG;
    ctx->has_exc = false;
    ctx->exc_message.clear();

    /* If specifier is a file:// URI or existing file path, execute via gjs_context_eval_module_file.
       Otherwise write a temporary module file in /mnt/sdc2/gjs-v8 or /tmp and evaluate. */
    std::string path;
    bool temp_created = false;
    if (std::strncmp(specifier, "file://", 7) == 0) {
        path = specifier + 7;
    } else if (g_file_test(specifier, G_FILE_TEST_EXISTS)) {
        path = specifier;
    } else {
        char tmpl[] = "/tmp/gjs_legacy_mod_XXXXXX.mjs";
        int fd = g_mkstemp(tmpl);
        if (fd < 0) return GJS_ERR_INTERNAL;
        GError* werr = nullptr;
        g_close(fd, nullptr);
        if (!g_file_set_contents(tmpl, source, static_cast<gssize>(len), &werr)) {
            if (werr) g_error_free(werr);
            return GJS_ERR_INTERNAL;
        }
        path = tmpl;
        temp_created = true;
    }

    GError* error = nullptr;
    uint8_t exit_code = 0;
    bool ok = gjs_context_eval_module_file(ctx->gjs, path.c_str(), &exit_code, &error);
    if (temp_created) {
        g_unlink(path.c_str());
    }
    if (!ok) {
        ctx->has_exc = true;
        ctx->exc_message = error && error->message ? error->message : "GJS module eval error";
        if (error) g_error_free(error);
        return GJS_ERR_EXCEPTION;
    }
    return GJS_OK;
}

bool legacy_has_exception(GjsEngineContext* c) {
    auto* ctx = lctx(c);
    return ctx && ctx->has_exc;
}

GjsStatus legacy_take_exception(GjsEngineContext* c, GjsExceptionInfo* out_exc) {
    auto* ctx = lctx(c);
    if (!ctx || !out_exc || !ctx->has_exc) return GJS_ERR_INVALID_ARG;
    out_exc->message = make_owned_string(ctx->exc_message);
    out_exc->stack = make_owned_string("");
    out_exc->filename = make_owned_string("");
    out_exc->line = 0;
    out_exc->column = 0;
    ctx->has_exc = false;
    ctx->exc_message.clear();
    return GJS_OK;
}

void legacy_throw_error(GjsEngineContext* c, GjsErrorKind /*kind*/, const char* message) {
    auto* ctx = lctx(c);
    if (!ctx) return;
    ctx->has_exc = true;
    ctx->exc_message = message ? message : "";
}

GjsStatus legacy_drain_microtasks(GjsEngineContext* /*c*/) {
    return GJS_OK;
}

/* Unsupported low-level handle ops return GJS_ERR_UNSUPPORTED (caps lacks GJS_CAP_VALUE_API). */
GjsStatus unsup_h(GjsEngineContext*, GjsValueHandle*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_retain(GjsEngineContext*, GjsValueHandle) { return GJS_ERR_UNSUPPORTED; }
void unsup_release(GjsEngineContext*, GjsValueHandle) {}
GjsValueKind unsup_typeof(GjsEngineContext*, GjsValueHandle) { return GJS_VAL_INVALID; }
GjsStatus unsup_bool(GjsEngineContext*, bool, GjsValueHandle*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_i32(GjsEngineContext*, int32_t, GjsValueHandle*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_f64(GjsEngineContext*, double, GjsValueHandle*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_str(GjsEngineContext*, const char*, size_t, GjsValueHandle*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_gbool(GjsEngineContext*, GjsValueHandle, bool*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_gi32(GjsEngineContext*, GjsValueHandle, int32_t*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_gf64(GjsEngineContext*, GjsValueHandle, double*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_gstr(GjsEngineContext*, GjsValueHandle, GjsOwnedString*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_make_nat(GjsEngineContext*, uint64_t, void*, GjsFinalizerCallback, void*, GjsValueHandle*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_get_nat(GjsEngineContext*, GjsValueHandle, uint64_t, void**) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_set_nat(GjsEngineContext*, GjsValueHandle, uint64_t, void*, GjsFinalizerCallback, void*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_make_arr(GjsEngineContext*, size_t, GjsValueHandle*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_arr_len(GjsEngineContext*, GjsValueHandle, size_t*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_arr_get(GjsEngineContext*, GjsValueHandle, size_t, GjsValueHandle*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_arr_set(GjsEngineContext*, GjsValueHandle, size_t, GjsValueHandle) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_get_prop(GjsEngineContext*, GjsValueHandle, const char*, GjsValueHandle*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_set_prop(GjsEngineContext*, GjsValueHandle, const char*, GjsValueHandle) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_has_prop(GjsEngineContext*, GjsValueHandle, const char*, bool*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_def_acc(GjsEngineContext*, GjsValueHandle, const char*, GjsNativeCallback, GjsNativeCallback, void*, GjsFinalizerCallback) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_keys(GjsEngineContext*, GjsValueHandle, GjsValueHandle*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_set_proto(GjsEngineContext*, GjsValueHandle, GjsValueHandle) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_make_fn(GjsEngineContext*, const char*, GjsNativeCallback, void*, GjsFinalizerCallback, GjsValueHandle*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_call(GjsEngineContext*, GjsValueHandle, GjsValueHandle, size_t, const GjsValueHandle*, GjsValueHandle*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_ctor(GjsEngineContext*, GjsValueHandle, size_t, const GjsValueHandle*, GjsValueHandle*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_res(GjsEngineContext*, GjsModuleResolveCallback, void*) { return GJS_OK; }
GjsStatus unsup_prom(GjsEngineContext*, GjsValueHandle*, GjsValueHandle*, GjsValueHandle*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_rej(GjsEngineContext*, GjsUnhandledRejectionCallback, void*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_make_u8(GjsEngineContext*, const uint8_t*, size_t, GjsValueHandle*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_get_u8(GjsEngineContext*, GjsValueHandle, GjsOwnedBytes*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_instanceof(GjsEngineContext*, GjsValueHandle, GjsValueHandle, bool*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_prof_start(GjsEngineRuntime*, const char*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_prof_stop(GjsEngineRuntime*, GjsOwnedString*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_dbg_eval(GjsEngineContext*, const char*, size_t, GjsOwnedString*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_dbg_stack(GjsEngineContext*, GjsOwnedString*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_fast_i64_0(GjsEngineContext*, const char*, GjsFastI64Fn0, GjsValueHandle*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_fast_bool_acc(GjsEngineContext*, GjsValueHandle, const char*, uint64_t, GjsFastBoolGetter, GjsFastBoolSetter, void*, GjsFinalizerCallback) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_fast_i32_acc(GjsEngineContext*, GjsValueHandle, const char*, uint64_t, GjsFastI32Getter, GjsFastI32Setter, void*, GjsFinalizerCallback) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_fast_f64_acc(GjsEngineContext*, GjsValueHandle, const char*, uint64_t, GjsFastF64Getter, GjsFastF64Setter, void*, GjsFinalizerCallback) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_fast_void_method(GjsEngineContext*, const char*, uint64_t, GjsFastVoidMethod, void*, GjsFinalizerCallback, GjsValueHandle*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_cdp_dispatch(GjsEngineContext*, const char*, size_t, GjsOwnedString*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_insp_attach(GjsEngineContext*, const GjsInspectorCallbacks*, bool) { return GJS_ERR_UNSUPPORTED; }
void unsup_insp_detach(GjsEngineContext*) {}
GjsStatus unsup_insp_dispatch(GjsEngineContext*, const char*, size_t) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_insp_reset(GjsEngineContext*, bool) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_insp_sched_pause(GjsEngineContext*, const char*) { return GJS_ERR_UNSUPPORTED; }
GjsStatus unsup_insp_req_int(GjsEngineContext*, GjsInspectorInterruptCallback, void*) { return GJS_ERR_UNSUPPORTED; }

const GjsEngineVTable kLegacyVTable = {
    GJS_ENGINE_ABI_VERSION,
    legacy_get_engine_info,
    legacy_free_string,
    legacy_runtime_create,
    legacy_runtime_destroy,
    legacy_runtime_gc,
    legacy_runtime_memory_stats,
    legacy_context_create,
    legacy_context_destroy,
    unsup_h,
    unsup_retain,
    unsup_release,
    unsup_typeof,
    unsup_h,
    unsup_h,
    unsup_bool,
    unsup_i32,
    unsup_f64,
    unsup_str,
    unsup_gbool,
    unsup_gi32,
    unsup_gf64,
    unsup_gstr,
    unsup_gstr,
    unsup_h,
    unsup_make_nat,
    unsup_get_nat,
    unsup_set_nat,
    unsup_make_arr,
    unsup_arr_len,
    unsup_arr_get,
    unsup_arr_set,
    unsup_get_prop,
    unsup_set_prop,
    unsup_has_prop,
    unsup_def_acc,
    unsup_keys,
    unsup_set_proto,
    unsup_keys,
    unsup_make_fn,
    unsup_call,
    unsup_ctor,
    legacy_eval_script,
    unsup_res,
    legacy_eval_module,
    legacy_has_exception,
    legacy_take_exception,
    legacy_throw_error,
    unsup_prom,
    legacy_drain_microtasks,
    legacy_free_bytes,
    unsup_make_u8,
    unsup_get_u8,
    unsup_instanceof,
    unsup_prof_start,
    unsup_prof_stop,
    unsup_dbg_eval,
    unsup_dbg_stack,
    unsup_fast_i64_0,
    unsup_fast_bool_acc,
    unsup_fast_i32_acc,
    unsup_fast_f64_acc,
    unsup_fast_void_method,
    unsup_cdp_dispatch,
    unsup_rej,
    unsup_insp_attach,
    unsup_insp_detach,
    unsup_insp_dispatch,
    unsup_insp_reset,
    unsup_insp_sched_pause,
    unsup_insp_req_int,
};

}  // namespace

extern "C" __attribute__((visibility("default"))) const GjsEngineVTable*
gjs_engine_adapter_vtable(void) {
    return &kLegacyVTable;
}
