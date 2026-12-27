#include "gjs_v8_embed.h"

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static int check_syscap_magic(const char* path) {
    FILE* fp = fopen(path, "rb");
    if (!fp) {
        fprintf(stderr, "FAIL: cannot open syscap file %s\n", path);
        return 1;
    }
    uint8_t hdr[4] = {0, 0, 0, 0};
    size_t n = fread(hdr, 1, sizeof(hdr), fp);
    fclose(fp);
    if (n != sizeof(hdr)) {
        fprintf(stderr, "FAIL: short read (%zu bytes) from %s\n", n, path);
        return 1;
    }
    uint32_t magic = (uint32_t)hdr[0] | ((uint32_t)hdr[1] << 8) |
                     ((uint32_t)hdr[2] << 16) | ((uint32_t)hdr[3] << 24);
    if (magic != 0xFDCA975EU) {
        fprintf(stderr, "FAIL: unexpected .syscap magic 0x%08X (expected 0xFDCA975E) in %s\n",
                magic, path);
        return 1;
    }
    return 0;
}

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

    /* Exercise define_string_array */
    const char* tags[] = { "alpha", "beta \"quoted\"", "gamma café" };
    if (!gjs_v8_context_define_string_array(ctx, "EMBED_TAGS", tags, 3, &err)) {
        fprintf(stderr, "FAIL: define_string_array on %s failed: %s\n",
                engine_name, err ? err : "(null)");
        gjs_v8_free_str(err);
        gjs_v8_context_destroy(ctx);
        return 1;
    }
    gjs_v8_free_str(err);
    err = NULL;

    const char* check_tags =
        "if (!Array.isArray(globalThis.EMBED_TAGS) || EMBED_TAGS.length !== 3 || "
        "EMBED_TAGS[1] !== 'beta \"quoted\"' || EMBED_TAGS[2] !== 'gamma café') "
        "throw new Error('EMBED_TAGS mismatch: ' + JSON.stringify(globalThis.EMBED_TAGS));";
    if (!gjs_v8_context_eval(ctx, check_tags, strlen(check_tags), "tags_check.js", &err)) {
        fprintf(stderr, "FAIL: tags check on %s failed: %s\n",
                engine_name, err ? err : "(null)");
        gjs_v8_free_str(err);
        gjs_v8_context_destroy(ctx);
        return 1;
    }
    gjs_v8_free_str(err);
    err = NULL;

    /* Exercise register_module + eval_module */
    if (!gjs_v8_context_register_module(ctx, "embed:smoke", module_path, &err)) {
        fprintf(stderr, "FAIL: register_module on %s failed: %s\n",
                engine_name, err ? err : "(null)");
        gjs_v8_free_str(err);
        gjs_v8_context_destroy(ctx);
        return 1;
    }
    gjs_v8_free_str(err);
    err = NULL;

    if (!gjs_v8_context_eval_module(ctx, "embed:smoke", &err)) {
        fprintf(stderr, "FAIL: eval_module on %s failed: %s\n",
                engine_name, err ? err : "(null)");
        gjs_v8_free_str(err);
        gjs_v8_context_destroy(ctx);
        return 1;
    }
    gjs_v8_free_str(err);
    err = NULL;

    /* Run unmodified GJS ESM module via eval_module_file */
    if (!gjs_v8_context_eval_module_file(ctx, module_path, &err)) {
        fprintf(stderr, "FAIL: eval_module_file(%s) on %s failed: %s\n",
                module_path, engine_name, err ? err : "(null)");
        gjs_v8_free_str(err);
        gjs_v8_context_destroy(ctx);
        return 1;
    }
    gjs_v8_free_str(err);
    err = NULL;

    /* Exercise profiler -> real .syscap + .json */
    char syscap_path[256];
    snprintf(syscap_path, sizeof(syscap_path), "/tmp/gjs_embed_test_%ld_%s.syscap",
             (long)getpid(), engine_name);
    (void)unlink(syscap_path);

    if (!gjs_v8_context_profiler_start(ctx, "c-embedder-test", &err)) {
        fprintf(stderr, "FAIL: profiler_start on %s failed: %s\n",
                engine_name, err ? err : "(null)");
        gjs_v8_free_str(err);
        gjs_v8_context_destroy(ctx);
        return 1;
    }
    gjs_v8_free_str(err);
    err = NULL;

    const char* work_js = "let acc = 0; for (let i = 0; i < 10000; i++) acc += i; acc;";
    if (!gjs_v8_context_eval(ctx, work_js, strlen(work_js), "prof_work.js", &err)) {
        fprintf(stderr, "FAIL: prof_work on %s failed: %s\n",
                engine_name, err ? err : "(null)");
        gjs_v8_free_str(err);
        gjs_v8_context_destroy(ctx);
        return 1;
    }
    gjs_v8_free_str(err);
    err = NULL;

    if (!gjs_v8_context_profiler_stop_to_file(ctx, syscap_path, &err)) {
        fprintf(stderr, "FAIL: profiler_stop_to_file on %s failed: %s\n",
                engine_name, err ? err : "(null)");
        gjs_v8_free_str(err);
        gjs_v8_context_destroy(ctx);
        return 1;
    }
    gjs_v8_free_str(err);
    err = NULL;

    if (check_syscap_magic(syscap_path) != 0) {
        (void)unlink(syscap_path);
        gjs_v8_context_destroy(ctx);
        return 1;
    }
    (void)unlink(syscap_path);

    /* Stack trace & memory report */
    char* stack = gjs_v8_context_get_stack_trace(ctx);
    if (stack == NULL) {
        fprintf(stderr, "FAIL: get_stack_trace returned NULL on %s\n", engine_name);
        gjs_v8_context_destroy(ctx);
        return 1;
    }
    gjs_v8_free_str(stack);

    char* mem_rep = gjs_v8_context_memory_report(ctx, "embed-check");
    if (mem_rep == NULL || strstr(mem_rep, "embed-check") == NULL) {
        fprintf(stderr, "FAIL: memory_report invalid on %s: %s\n",
                engine_name, mem_rep ? mem_rep : "(null)");
        gjs_v8_free_str(mem_rep);
        gjs_v8_context_destroy(ctx);
        return 1;
    }
    gjs_v8_free_str(mem_rep);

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
