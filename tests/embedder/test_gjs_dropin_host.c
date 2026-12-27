/*
 * Drop-in GNOME Shell / C Embedder Host Verification Test.
 *
 * Includes the EXACT upstream GNOME GJS header <gjs/gjs.h>, links ONLY against
 * libgjs_v8_compat.so + libgjs_v8_embed.so + GLib/GObject (NOT system libgjs.so.0),
 * and exercises GjsContext, GjsProfiler, GjsCoverage, realm, module registration,
 * string array, stack trace, and memory report APIs + unmodified ES modules across
 * selectable backends via GJS_ENGINE.
 */

#include <gjs/gjs.h>

#include <glib-object.h>
#include <glib.h>

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

typedef struct {
    int called;
    GjsContext* seen_current;
} RealmCheckData;

static void realm_check_cb(GjsContext* ctx, void* user_data) {
    RealmCheckData* data = (RealmCheckData*)user_data;
    data->called++;
    data->seen_current = gjs_context_get_current();
    (void)ctx;
}

static bool verify_syscap_magic(const char* path) {
    FILE* fp = fopen(path, "rb");
    if (!fp) {
        fprintf(stderr, "FAIL: unable to open syscap file %s\n", path);
        return false;
    }
    uint8_t hdr[4] = {0, 0, 0, 0};
    size_t n = fread(hdr, 1, sizeof(hdr), fp);
    fclose(fp);
    if (n != sizeof(hdr)) {
        fprintf(stderr, "FAIL: short syscap read (%zu bytes)\n", n);
        return false;
    }
    uint32_t magic = (uint32_t)hdr[0] | ((uint32_t)hdr[1] << 8) |
                     ((uint32_t)hdr[2] << 16) | ((uint32_t)hdr[3] << 24);
    if (magic != 0xFDCA975EU) {
        fprintf(stderr, "FAIL: invalid syscap magic 0x%08X (expected 0xFDCA975E)\n", magic);
        return false;
    }
    return true;
}

int main(int argc, char** argv) {
    const char* module_path = (argc > 1) ? argv[1] : "tests/m1/m1_smoke.mjs";
    const char* engine_env = g_getenv("GJS_ENGINE");
    printf("=== Drop-in GjsContext host test (GJS_ENGINE=%s) ===\n",
           engine_env ? engine_env : "(default)");

    /* 1. Verify real GObject type registration and constructor with search_path */
    char* search_paths[] = { (char*)"tests/m1", NULL };
    GjsContext* ctx = gjs_context_new_with_search_path(search_paths);
    if (ctx == NULL) {
        fprintf(stderr, "FAIL: gjs_context_new_with_search_path returned NULL\n");
        return 1;
    }
    if (!GJS_IS_CONTEXT(ctx) || !G_IS_OBJECT(ctx)) {
        fprintf(stderr, "FAIL: returned pointer is not a valid GjsContext GObject\n");
        g_object_unref(ctx);
        return 1;
    }

    const char* js_ver = gjs_get_js_version();
    if (!js_ver || js_ver[0] == '\0') {
        fprintf(stderr, "FAIL: gjs_get_js_version() returned empty string\n");
        g_object_unref(ctx);
        return 1;
    }
    printf("gjs_get_js_version(): %s\n", js_ver);

    /* 2. Verify gjs_context_set_argv & gjs_context_define_string_array */
    const char* custom_argv[] = { "dropin-arg-1", "dropin-arg-2" };
    gjs_context_set_argv(ctx, 2, custom_argv);

    GError* error = NULL;
    const char* custom_list[] = { "one", "two \"quoted\"", NULL };
    if (!gjs_context_define_string_array(ctx, "DROPIN_CUSTOM", -1, custom_list, &error)) {
        fprintf(stderr, "FAIL: gjs_context_define_string_array failed: %s\n",
                error ? error->message : "(null)");
        g_clear_error(&error);
        g_object_unref(ctx);
        return 1;
    }

    int eval_status = -1;
    const char* script =
        "if (ARGV.length !== 2 || ARGV[0] !== 'dropin-arg-1' || ARGV[1] !== 'dropin-arg-2') {\n"
        "    throw new Error('Unexpected ARGV: ' + JSON.stringify(ARGV));\n"
        "}\n"
        "if (!Array.isArray(DROPIN_CUSTOM) || DROPIN_CUSTOM.length !== 2 || DROPIN_CUSTOM[1] !== 'two \"quoted\"') {\n"
        "    throw new Error('Unexpected DROPIN_CUSTOM: ' + JSON.stringify(DROPIN_CUSTOM));\n"
        "}\n"
        "if (globalThis.window !== globalThis) throw new Error('window !== globalThis');\n"
        "const Signals = imports.signals;\n"
        "class Emitter {}\n"
        "Signals.addSignalMethods(Emitter.prototype);\n"
        "const em = new Emitter();\n"
        "let got = '';\n"
        "const id = em.connect('ping', (self, msg) => { got = msg; });\n"
        "em.emit('ping', 'pong');\n"
        "em.disconnect(id);\n"
        "if (got !== 'pong') throw new Error('signal failed: ' + got);\n"
        "print('dropin_eval_ok:' + ARGV.join(','));\n";

    if (!gjs_context_eval(ctx, script, -1, "dropin_check.js", &eval_status, &error)) {
        fprintf(stderr, "FAIL: gjs_context_eval failed: %s\n",
                error ? error->message : "(null)");
        g_clear_error(&error);
        g_object_unref(ctx);
        return 1;
    }
    if (eval_status != 0) {
        fprintf(stderr, "FAIL: expected eval_status 0, got %d\n", eval_status);
        g_object_unref(ctx);
        return 1;
    }

    /* 3. Verify error propagation via GError + GjsJSError GType */
    if (gjs_js_error_get_type() == G_TYPE_INVALID) {
        fprintf(stderr, "FAIL: gjs_js_error_get_type() returned G_TYPE_INVALID\n");
        g_object_unref(ctx);
        return 1;
    }
    const char* bad_script = "throw new Error('dropin_expected_err');";
    if (gjs_context_eval(ctx, bad_script, -1, "bad.js", &eval_status, &error)) {
        fprintf(stderr, "FAIL: expected bad_script to fail\n");
        g_object_unref(ctx);
        return 1;
    }
    if (!error || strstr(error->message, "dropin_expected_err") == NULL) {
        fprintf(stderr, "FAIL: unexpected GError message: %s\n",
                error ? error->message : "(null)");
        g_clear_error(&error);
        g_object_unref(ctx);
        return 1;
    }
    g_clear_error(&error);

    /* 4. Exercise gjs_context_register_module + gjs_context_eval_module */
    uint8_t mod_exit = 255;
    if (!gjs_context_register_module(ctx, "dropin:entry", module_path, &error)) {
        fprintf(stderr, "FAIL: gjs_context_register_module failed: %s\n",
                error ? error->message : "(null)");
        g_clear_error(&error);
        g_object_unref(ctx);
        return 1;
    }
    if (!gjs_context_eval_module(ctx, "dropin:entry", &mod_exit, &error) || mod_exit != 0) {
        fprintf(stderr, "FAIL: gjs_context_eval_module failed (exit=%u): %s\n",
                (unsigned)mod_exit, error ? error->message : "(null)");
        g_clear_error(&error);
        g_object_unref(ctx);
        return 1;
    }

    /* 5. Execute unmodified module via gjs_context_eval_module_file */
    mod_exit = 255;
    if (!gjs_context_eval_module_file(ctx, module_path, &mod_exit, &error)) {
        fprintf(stderr, "FAIL: gjs_context_eval_module_file(%s) failed: %s\n",
                module_path, error ? error->message : "(null)");
        g_clear_error(&error);
        g_object_unref(ctx);
        return 1;
    }
    if (mod_exit != 0) {
        fprintf(stderr, "FAIL: expected module exit status 0, got %u\n", (unsigned)mod_exit);
        g_object_unref(ctx);
        return 1;
    }

    /* 6. Exercise gjs_context_run_in_realm */
    RealmCheckData realm_data = { 0, NULL };
    gjs_context_run_in_realm(ctx, realm_check_cb, &realm_data);
    if (realm_data.called != 1 || realm_data.seen_current != ctx) {
        fprintf(stderr, "FAIL: gjs_context_run_in_realm did not switch current context\n");
        g_object_unref(ctx);
        return 1;
    }

    /* 7. Exercise GjsProfiler writing real .syscap (0xFDCA975E) */
    GjsProfiler* profiler = gjs_context_get_profiler(ctx);
    if (!profiler) {
        fprintf(stderr, "FAIL: gjs_context_get_profiler returned NULL\n");
        g_object_unref(ctx);
        return 1;
    }
    char syscap_path[256];
    snprintf(syscap_path, sizeof(syscap_path), "/tmp/gjs_dropin_host_%ld.syscap", (long)getpid());
    (void)unlink(syscap_path);
    gjs_profiler_set_filename(profiler, syscap_path);
    gjs_profiler_start(profiler);
    const char* spin = "let s = 0; for (let i = 0; i < 4000; i++) s += i; s;";
    if (!gjs_context_eval(ctx, spin, -1, "dropin_prof.js", &eval_status, &error)) {
        fprintf(stderr, "FAIL: profiled eval failed: %s\n", error ? error->message : "(null)");
        g_clear_error(&error);
        g_object_unref(ctx);
        return 1;
    }
    gjs_profiler_stop(profiler);
    bool syscap_ok = verify_syscap_magic(syscap_path);
    (void)unlink(syscap_path);
    if (!syscap_ok) {
        g_object_unref(ctx);
        return 1;
    }

    /* 8. Exercise diagnostics, stack dump, memory report, coverage, and GC */
    gjs_dumpstack();
    gjs_memory_report("dropin-host", false);
    gjs_coverage_enable();
    const char* cov_prefixes[] = { "tests/", NULL };
    GjsCoverage* cov = gjs_coverage_new(cov_prefixes, ctx, NULL);
    if (!cov || !GJS_IS_COVERAGE(cov)) {
        fprintf(stderr, "FAIL: gjs_coverage_new failed\n");
        g_object_unref(ctx);
        return 1;
    }
    gjs_coverage_write_statistics(cov);
    g_object_unref(cov);

    gjs_context_maybe_gc(ctx);
    gjs_context_gc(ctx);
    g_object_unref(ctx);

    /* Also exercise gjs_context_new() default constructor + gjs_context_eval_file() */
    GjsContext* ctx2 = gjs_context_new();
    if (!ctx2 || !GJS_IS_CONTEXT(ctx2)) {
        fprintf(stderr, "FAIL: gjs_context_new() failed\n");
        return 1;
    }
    int file_exit = -1;
    if (!gjs_context_eval_file(ctx2, module_path, &file_exit, &error)) {
        fprintf(stderr, "FAIL: gjs_context_eval_file(%s) failed: %s\n",
                module_path, error ? error->message : "(null)");
        g_clear_error(&error);
        g_object_unref(ctx2);
        return 1;
    }
    g_object_unref(ctx2);

    printf("GJS_DROPIN_HOST_PASS\n");
    return 0;
}
