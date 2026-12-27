/*
 * Drop-in GNOME Shell / C Embedder Host Verification Test.
 *
 * Includes the EXACT upstream GNOME GJS header <gjs/gjs.h>, links ONLY against
 * libgjs_v8_compat.so + libgjs_v8_embed.so + GLib/GObject (NOT system libgjs.so.0),
 * and exercises GjsContext GObject APIs + unmodified tests/m1/m1_smoke.mjs across
 * selectable backends via GJS_ENGINE.
 */

#include <gjs/gjs.h>

#include <glib-object.h>
#include <glib.h>

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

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

    /* 2. Verify gjs_context_set_argv updates global ARGV */
    const char* custom_argv[] = { "dropin-arg-1", "dropin-arg-2" };
    gjs_context_set_argv(ctx, 2, custom_argv);

    GError* error = NULL;
    int eval_status = -1;
    const char* script =
        "if (ARGV.length !== 2 || ARGV[0] !== 'dropin-arg-1' || ARGV[1] !== 'dropin-arg-2') {\n"
        "    throw new Error('Unexpected ARGV: ' + JSON.stringify(ARGV));\n"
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

    /* 3. Verify error propagation via GError */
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

    /* 4. Execute unmodified tests/m1/m1_smoke.mjs via gjs_context_eval_module_file */
    uint8_t mod_exit = 255;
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

    /* 5. Exercise GC hooks and GObject unref cleanup */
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
