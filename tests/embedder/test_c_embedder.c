#include "gjs_v8_embed.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int test_engine(const char* engine_name, const char* module_path) {
    printf("=== Testing C embedder on engine: %s ===\n", engine_name);

    GjsV8Context* ctx = gjs_v8_context_new(engine_name);
    if (ctx == NULL) {
        fprintf(stderr, "FAIL: gjs_v8_context_new(%s) returned NULL\n", engine_name);
        return 1;
    }

    char* err = NULL;
    const char* inline_script =
        "const te = new TextEncoder();\n"
        "const td = new TextDecoder('utf-8');\n"
        "const encoded = te.encode('GJS-V8 C embedder café');\n"
        "const decoded = td.decode(encoded);\n"
        "if (decoded !== 'GJS-V8 C embedder café') throw new Error('TextDecoder mismatch: ' + decoded);\n"
        "const s = new imports.cairo.ImageSurface(imports.cairo.Format.ARGB32, 8, 8);\n"
        "const cr = new imports.cairo.Context(s);\n"
        "cr.setSourceRGBA(0, 1, 0, 1);\n"
        "cr.paint();\n"
        "s.flush();\n"
        "const px = s.getPixelRGBA(4, 4);\n"
        "if (px[0] !== 0 || px[1] !== 255 || px[2] !== 0 || px[3] !== 255) {\n"
        "    throw new Error('Unexpected Cairo pixel: ' + JSON.stringify(px));\n"
        "}\n"
        "print('embedder_inline_ok:' + decoded);\n";

    if (!gjs_v8_context_eval(ctx, inline_script, strlen(inline_script), "embed_inline.js", &err)) {
        fprintf(stderr, "FAIL: inline eval on %s failed: %s\n",
                engine_name, err ? err : "(null)");
        gjs_v8_free_str(err);
        gjs_v8_context_destroy(ctx);
        return 1;
    }
    gjs_v8_free_str(err);
    err = NULL;

    /* Verify exception reporting path */
    const char* bad_script = "throw new Error('expected_embed_error');";
    if (gjs_v8_context_eval(ctx, bad_script, strlen(bad_script), "bad.js", &err)) {
        fprintf(stderr, "FAIL: expected bad_script to fail on %s\n", engine_name);
        gjs_v8_context_destroy(ctx);
        return 1;
    }
    if (err == NULL || strstr(err, "expected_embed_error") == NULL) {
        fprintf(stderr, "FAIL: unexpected error message on %s: %s\n",
                engine_name, err ? err : "(null)");
        gjs_v8_free_str(err);
        gjs_v8_context_destroy(ctx);
        return 1;
    }
    gjs_v8_free_str(err);
    err = NULL;

    /* Run unmodified GJS ESM module (tests/m1/m1_smoke.mjs) */
    if (!gjs_v8_context_eval_module_file(ctx, module_path, &err)) {
        fprintf(stderr, "FAIL: eval_module_file(%s) on %s failed: %s\n",
                module_path, engine_name, err ? err : "(null)");
        gjs_v8_free_str(err);
        gjs_v8_context_destroy(ctx);
        return 1;
    }
    gjs_v8_free_str(err);
    err = NULL;

    /* GC and diagnostics */
    gjs_v8_context_gc(ctx);
    char* diag = gjs_v8_context_diagnostics(ctx);
    if (diag == NULL || strstr(diag, engine_name) == NULL) {
        fprintf(stderr, "FAIL: diagnostics missing engine '%s': %s\n",
                engine_name, diag ? diag : "(null)");
        gjs_v8_free_str(diag);
        gjs_v8_context_destroy(ctx);
        return 1;
    }
    printf("Diagnostics (%s):\n%s\n", engine_name, diag);
    gjs_v8_free_str(diag);

    gjs_v8_context_destroy(ctx);
    return 0;
}

int main(int argc, char** argv) {
    const char* module_path = (argc > 1) ? argv[1] : "tests/m1/m1_smoke.mjs";

    /* Invalid engine name must return NULL */
    GjsV8Context* invalid = gjs_v8_context_new("nonexistent-engine");
    if (invalid != NULL) {
        fprintf(stderr, "FAIL: invalid engine name should return NULL\n");
        gjs_v8_context_destroy(invalid);
        return 1;
    }

    if (test_engine("v8", module_path) != 0) {
        return 1;
    }
    if (test_engine("spidermonkey", module_path) != 0) {
        return 1;
    }

    printf("C_EMBEDDER_ALL_PASS\n");
    return 0;
}
