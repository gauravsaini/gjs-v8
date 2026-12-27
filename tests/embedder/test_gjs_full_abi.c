/*
 * Exhaustive Public <gjs/gjs.h> Full C/GObject ABI Parity Test.
 *
 * Exercises ALL 38 public upstream GNOME GJS <gjs/gjs.h> C/GObject symbols
 * (GjsContext, GjsProfiler, GjsCoverage, GjsError, GjsJSError, gjs_dumpstack,
 * gjs_memory_report, gjs_get_js_version) across both GJS_ENGINE=v8 and
 * GJS_ENGINE=spidermonkey without any linkage to system libgjs.so.0.
 */

#include <gjs/gjs.h>

#include <gio/gio.h>
#include <glib-object.h>
#include <glib.h>

#include <fcntl.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define CHECK(cond, fmt, ...)                                                   \
    do {                                                                        \
        if (!(cond)) {                                                          \
            fprintf(stderr, "FAIL [%s:%d]: " fmt "\n", __FILE__, __LINE__,      \
                    ##__VA_ARGS__);                                             \
            return 1;                                                           \
        }                                                                       \
    } while (0)

typedef struct {
    int calls;
    GjsContext* ctx_arg;
    GjsContext* current_during_cb;
} RealmCtx;

static void in_realm_callback(GjsContext* ctx, void* user_data) {
    RealmCtx* r = (RealmCtx*)user_data;
    r->calls++;
    r->ctx_arg = ctx;
    r->current_during_cb = gjs_context_get_current();
}

static bool check_syscap_file(const char* path) {
    FILE* fp = fopen(path, "rb");
    if (!fp) {
        fprintf(stderr, "FAIL: cannot open syscap '%s'\n", path);
        return false;
    }
    uint8_t hdr[4] = {0, 0, 0, 0};
    size_t n = fread(hdr, 1, sizeof(hdr), fp);
    fseek(fp, 0, SEEK_END);
    long total_size = ftell(fp);
    fclose(fp);
    if (n != sizeof(hdr) || total_size < 256) {
        fprintf(stderr, "FAIL: syscap '%s' too small (%ld bytes, read=%zu)\n",
                path, total_size, n);
        return false;
    }
    uint32_t magic = (uint32_t)hdr[0] | ((uint32_t)hdr[1] << 8) |
                     ((uint32_t)hdr[2] << 16) | ((uint32_t)hdr[3] << 24);
    if (magic != 0xFDCA975EU) {
        fprintf(stderr, "FAIL: syscap '%s' magic=0x%08X (expected 0xFDCA975E)\n",
                path, magic);
        return false;
    }
    return true;
}

int main(int argc, char** argv) {
    const char* module_path = (argc > 1) ? argv[1] : "tests/m1/m1_smoke.mjs";
    const char* engine_env = g_getenv("GJS_ENGINE");
    printf("=== Full <gjs/gjs.h> ABI parity test (GJS_ENGINE=%s) ===\n",
           engine_env ? engine_env : "(default)");

    /* 1. Error quarks & GjsJSError GEnum type */
    CHECK(gjs_error_quark() != 0, "gjs_error_quark() == 0");
    CHECK(gjs_js_error_quark() != 0, "gjs_js_error_quark() == 0");
    GType js_err_type = gjs_js_error_get_type();
    CHECK(js_err_type != G_TYPE_INVALID && G_TYPE_IS_ENUM(js_err_type),
          "GjsJSError must be a valid GEnum");
    GEnumClass* enum_cls = G_ENUM_CLASS(g_type_class_ref(js_err_type));
    CHECK(enum_cls->n_values == 9, "expected 9 GjsJSError enum values, got %u",
          enum_cls->n_values);
    CHECK(g_enum_get_value(enum_cls, GJS_JS_ERROR_TYPE_ERROR) != NULL,
          "missing GJS_JS_ERROR_TYPE_ERROR");
    g_type_class_unref(enum_cls);

    /* 2. GjsProfiler GType */
    GType prof_type = gjs_profiler_get_type();
    CHECK(prof_type != G_TYPE_INVALID && g_type_parent(prof_type) == G_TYPE_POINTER,
          "GjsProfiler must be a G_TYPE_POINTER subtype");

    /* 3. Construct GjsContext with ALL 7 upstream GNOME Shell GObject properties */
    char* search_paths[] = { (char*)"tests/m1", NULL };
    GjsContext* ctx = GJS_CONTEXT(g_object_new(
        GJS_TYPE_CONTEXT,
        "search-path", search_paths,
        "program-name", "gnome-shell-abi-test",
        "program-path", "/usr/bin/gnome-shell",
        "profiler-enabled", TRUE,
        "profiler-sigusr2", FALSE,
        "exec-as-module", FALSE,
        "repl-history-path", "/tmp/gjs-v8-custom-repl-history",
        NULL));
    CHECK(ctx != NULL && GJS_IS_CONTEXT(ctx), "g_object_new(GJS_TYPE_CONTEXT, ...) failed");
    CHECK(gjs_context_get_native_context(ctx) != NULL,
          "gjs_context_get_native_context returned NULL");

    const char* hist = gjs_context_get_repl_history_path(ctx);
    CHECK(hist != NULL && strcmp(hist, "/tmp/gjs-v8-custom-repl-history") == 0,
          "unexpected repl-history-path: %s", hist ? hist : "(null)");

    const char* ver = gjs_get_js_version();
    CHECK(ver != NULL && ver[0] != '\0', "gjs_get_js_version() empty");
    printf("Engine version: %s\n", ver);

    /* 4. Context list, current context, make_current, and run_in_realm */
    GList* all = gjs_context_get_all();
    CHECK(g_list_length(all) == 1 && all->data == ctx,
          "expected 1 context in gjs_context_get_all(), got %u", g_list_length(all));
    g_list_free_full(all, g_object_unref);

    /* Clear current context, verify run_in_realm activates ctx and restores NULL */
    gjs_context_make_current(NULL);
    CHECK(gjs_context_get_current() == NULL, "make_current(NULL) failed");

    RealmCtx realm = { 0, NULL, NULL };
    gjs_context_run_in_realm(ctx, in_realm_callback, &realm);
    CHECK(realm.calls == 1 && realm.ctx_arg == ctx && realm.current_during_cb == ctx,
          "run_in_realm did not activate target context");
    CHECK(gjs_context_get_current() == NULL,
          "run_in_realm did not restore previous current context");

    gjs_context_make_current(ctx);
    CHECK(gjs_context_get_current() == ctx, "make_current(ctx) failed");

    /* 5. define_string_array & set_argv */
    GError* error = NULL;
    const char* argv_vals[] = { "--mode", "full-abi" };
    gjs_context_set_argv(ctx, 2, argv_vals);

    const char* items_explicit[] = { "alpha", "beta 'single' \"double\"", "utf8-π" };
    CHECK(gjs_context_define_string_array(ctx, "ABI_ITEMS", 3, items_explicit, &error),
          "define_string_array explicit failed: %s", error ? error->message : "(null)");
    const char* items_nullterm[] = { "x", "y", NULL };
    CHECK(gjs_context_define_string_array(ctx, "ABI_NT", -1, items_nullterm, &error),
          "define_string_array null-terminated failed: %s", error ? error->message : "(null)");

    int status = -1;
    const char* verify_js =
        "if (ARGV.join('|') !== '--mode|full-abi') throw new Error('ARGV: ' + ARGV.join('|'));\n"
        "if (ABI_ITEMS.length !== 3 || ABI_ITEMS[1] !== 'beta \\'single\\' \"double\"' || ABI_ITEMS[2] !== 'utf8-π') {\n"
        "    throw new Error('ABI_ITEMS mismatch: ' + JSON.stringify(ABI_ITEMS));\n"
        "}\n"
        "if (ABI_NT.join(',') !== 'x,y') throw new Error('ABI_NT mismatch');\n";
    CHECK(gjs_context_eval(ctx, verify_js, -1, "verify_arrays.js", &status, &error) && status == 0,
          "eval verify_arrays failed: %s", error ? error->message : "(null)");

    /* 6. register_module + eval_module (including duplicate & unregistered error checks) */
    char tmp_mod_path[256];
    snprintf(tmp_mod_path, sizeof(tmp_mod_path), "/tmp/gjs_full_abi_mod_%ld.mjs", (long)getpid());
    const char* mod_src =
        "import GLib from 'gi://GLib';\n"
        "globalThis.__registered_mod_ran = GLib.path_get_basename('/usr/bin/gnome-shell');\n";
    CHECK(g_file_set_contents(tmp_mod_path, mod_src, -1, &error),
          "failed to write temp module: %s", error ? error->message : "(null)");

    char* mod_uri = g_strdup_printf("file://%s", tmp_mod_path);
    CHECK(gjs_context_register_module(ctx, "app:init", mod_uri, &error),
          "register_module failed: %s", error ? error->message : "(null)");

    /* Duplicate registration must fail cleanly with GError */
    CHECK(!gjs_context_register_module(ctx, "app:init", mod_uri, &error),
          "duplicate register_module should fail");
    CHECK(error != NULL, "duplicate register_module should populate GError");
    g_clear_error(&error);

    uint8_t mod_exit = 255;
    CHECK(gjs_context_eval_module(ctx, "app:init", &mod_exit, &error) && mod_exit == 0,
          "eval_module failed: %s", error ? error->message : "(null)");

    /* Unregistered module must fail cleanly */
    CHECK(!gjs_context_eval_module(ctx, "app:does-not-exist", &mod_exit, &error),
          "unregistered eval_module should fail");
    CHECK(error != NULL, "unregistered eval_module should set GError");
    g_clear_error(&error);

    const char* check_mod_side_effect =
        "if (globalThis.__registered_mod_ran !== 'gnome-shell') {\n"
        "    throw new Error('registered module side effect missing: ' + globalThis.__registered_mod_ran);\n"
        "}";
    CHECK(gjs_context_eval(ctx, check_mod_side_effect, -1, "check_mod.js", &status, &error),
          "registered module check failed: %s", error ? error->message : "(null)");

    /* Also exercise eval_module_file with file:// URI and plain path */
    mod_exit = 255;
    CHECK(gjs_context_eval_module_file(ctx, mod_uri, &mod_exit, &error) && mod_exit == 0,
          "eval_module_file(file://) failed: %s", error ? error->message : "(null)");
    g_free(mod_uri);
    (void)unlink(tmp_mod_path);

    mod_exit = 255;
    CHECK(gjs_context_eval_module_file(ctx, module_path, &mod_exit, &error) && mod_exit == 0,
          "eval_module_file(%s) failed: %s", module_path, error ? error->message : "(null)");

    int file_exit = -1;
    CHECK(gjs_context_eval_file(ctx, module_path, &file_exit, &error) && file_exit == 0,
          "eval_file(%s) failed: %s", module_path, error ? error->message : "(null)");

    /* 7. GjsProfiler via set_filename (.syscap magic 0xFDCA975E) AND via set_fd (GNOME Shell path!) */
    GjsProfiler* prof = gjs_context_get_profiler(ctx);
    CHECK(prof != NULL, "gjs_context_get_profiler returned NULL");

    char syscap_by_name[256];
    snprintf(syscap_by_name, sizeof(syscap_by_name), "/tmp/gjs_full_abi_name_%ld.syscap",
             (long)getpid());
    (void)unlink(syscap_by_name);

    gjs_profiler_set_filename(prof, syscap_by_name);
    gjs_profiler_start(prof);

    siginfo_t sig_info;
    memset(&sig_info, 0, sizeof(sig_info));
    sig_info.si_signo = SIGPROF;
    CHECK(gjs_profiler_chain_signal(ctx, &sig_info) == true,
          "gjs_profiler_chain_signal(SIGPROF) should return true while running");

    const char* hot_loop = "{ let sum = 0; for (let i = 0; i < 12000; i++) sum += (i * 3) % 17; sum; }";
    CHECK(gjs_context_eval(ctx, hot_loop, -1, "hot_loop.js", &status, &error),
          "hot_loop failed: %s", error ? error->message : "(null)");
    gjs_profiler_stop(prof);
    CHECK(gjs_profiler_chain_signal(ctx, &sig_info) == false,
          "gjs_profiler_chain_signal should return false after stop");
    CHECK(check_syscap_file(syscap_by_name), "syscap by filename verification failed");
    (void)unlink(syscap_by_name);

    /* GNOME Shell exact profiler path: gjs_profiler_set_fd + start + stop */
    char syscap_by_fd[256];
    snprintf(syscap_by_fd, sizeof(syscap_by_fd), "/tmp/gjs_full_abi_fd_%ld.syscap",
             (long)getpid());
    (void)unlink(syscap_by_fd);
    int prof_fd = open(syscap_by_fd, O_CREAT | O_RDWR | O_TRUNC, 0600);
    CHECK(prof_fd >= 0, "open(%s) failed", syscap_by_fd);
    gjs_profiler_set_fd(prof, prof_fd);
    gjs_profiler_start(prof);
    CHECK(gjs_context_eval(ctx, hot_loop, -1, "hot_loop_fd.js", &status, &error),
          "hot_loop_fd failed: %s", error ? error->message : "(null)");
    gjs_profiler_stop(prof);
    CHECK(check_syscap_file(syscap_by_fd), "syscap by fd verification failed");
    (void)unlink(syscap_by_fd);

    /* set_capture_writer (NULL safe reset) */
    gjs_profiler_set_capture_writer(prof, NULL);

    /* 8. GjsCoverage with real output directory writing coverage.lcov */
    gjs_coverage_enable();
    char cov_dir_path[256];
    snprintf(cov_dir_path, sizeof(cov_dir_path), "/tmp/gjs_full_abi_cov_%ld", (long)getpid());
    GFile* cov_dir = g_file_new_for_path(cov_dir_path);
    const char* cov_prefixes[] = { "resource:///org/gnome/shell/", "tests/m1/", NULL };
    GjsCoverage* cov = gjs_coverage_new(cov_prefixes, ctx, cov_dir);
    CHECK(cov != NULL && GJS_IS_COVERAGE(cov), "gjs_coverage_new failed");
    gjs_coverage_write_statistics(cov);

    char lcov_path[320];
    snprintf(lcov_path, sizeof(lcov_path), "%s/coverage.lcov", cov_dir_path);
    gchar* lcov_text = NULL;
    gsize lcov_len = 0;
    CHECK(g_file_get_contents(lcov_path, &lcov_text, &lcov_len, &error),
          "coverage.lcov not written at %s: %s", lcov_path, error ? error->message : "(null)");
    CHECK(strstr(lcov_text, "TN:gnome-shell-abi-test") != NULL &&
              strstr(lcov_text, "SF:resource:///org/gnome/shell/") != NULL &&
              strstr(lcov_text, "end_of_record") != NULL,
          "unexpected coverage.lcov contents: %s", lcov_text);
    g_free(lcov_text);
    (void)unlink(lcov_path);
    (void)rmdir(cov_dir_path);
    g_object_unref(cov);
    g_object_unref(cov_dir);

    /* 9. Stack traces, memory report, debugger console setup, GC */
    gjs_context_setup_debugger_console(ctx);
    gjs_context_print_stack_stderr(ctx);
    gjs_dumpstack();
    gjs_memory_report("full-abi-active", false);
    gjs_context_maybe_gc(ctx);
    gjs_context_gc(ctx);

    /* 10. Clean teardown + sequential gjs_context_new_with_search_path() & gjs_context_new() */
    g_object_unref(ctx);

    GjsContext* ctx2 = gjs_context_new_with_search_path(search_paths);
    CHECK(ctx2 != NULL && GJS_IS_CONTEXT(ctx2), "gjs_context_new_with_search_path failed");
    CHECK(gjs_context_get_repl_history_path(ctx2) != NULL,
          "default repl-history-path should be non-NULL");
    g_object_unref(ctx2);

    GjsContext* ctx3 = gjs_context_new();
    CHECK(ctx3 != NULL && GJS_IS_CONTEXT(ctx3), "gjs_context_new() failed");
    g_object_unref(ctx3);

    gjs_memory_report("full-abi-after-unref", false);

    printf("GJS_FULL_ABI_ALL_PASS\n");
    return 0;
}
