#ifndef GJS_V8_EMBED_H
#define GJS_V8_EMBED_H

#include <stdbool.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

/**
 * Opaque GJS-V8 runtime context handle.
 */
typedef struct GjsV8Context GjsV8Context;

/**
 * Create a new GJS-V8 context backed by the requested JS engine.
 *
 * @param engine_name  NULL for default engine, or one of "v8", "spidermonkey", "gjs-legacy".
 * @return             Newly allocated context handle, or NULL on failure.
 */
GjsV8Context* gjs_v8_context_new(const char* engine_name);

/**
 * Evaluate a UTF-8 JavaScript script string in the given context.
 *
 * @param ctx       Valid context handle.
 * @param script    UTF-8 script buffer.
 * @param len       Byte length of script buffer.
 * @param filename  Logical filename for stack traces (may be NULL).
 * @param out_err   Optional out parameter receiving an error string on failure;
 *                  must be freed with gjs_v8_free_str().
 * @return          true on success, false on exception or invalid arguments.
 */
bool gjs_v8_context_eval(GjsV8Context* ctx,
                         const char* script,
                         size_t len,
                         const char* filename,
                         char** out_err);

/**
 * Load and evaluate an ES module file from disk.
 *
 * @param ctx      Valid context handle.
 * @param path     Filesystem path to the `.mjs` / `.js` module file.
 * @param out_err  Optional out parameter receiving an error string on failure;
 *                 must be freed with gjs_v8_free_str().
 * @return         true on success, false on error.
 */
bool gjs_v8_context_eval_module_file(GjsV8Context* ctx,
                                     const char* path,
                                     char** out_err);

/**
 * Trigger a full garbage collection cycle in the context's JS runtime.
 */
void gjs_v8_context_gc(GjsV8Context* ctx);

/**
 * Return a newly allocated UTF-8 diagnostics report string for the context.
 * Caller must release the returned pointer with gjs_v8_free_str().
 */
char* gjs_v8_context_diagnostics(GjsV8Context* ctx);

/**
 * Free a string returned by gjs_v8_context_diagnostics() or out_err parameters.
 * Safe to call with NULL.
 */
void gjs_v8_free_str(char* s);

/**
 * Destroy a context created by gjs_v8_context_new() and release its resources.
 * Safe to call with NULL.
 */
void gjs_v8_context_destroy(GjsV8Context* ctx);

#ifdef __cplusplus
}
#endif

#endif /* GJS_V8_EMBED_H */
