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
 * Create a new GJS-V8 context with explicit module search paths and program name.
 *
 * @param engine_name    NULL for default engine (honors GJS_ENGINE env var), or explicit engine.
 * @param search_paths   Optional array of UTF-8 search path strings (may be NULL).
 * @param n_search_paths Number of entries in search_paths.
 * @param program_name   Optional logical program name (may be NULL).
 * @return               Newly allocated context handle, or NULL on failure.
 */
GjsV8Context* gjs_v8_context_new_with_options(const char* engine_name,
                                              const char* const* search_paths,
                                              size_t n_search_paths,
                                              const char* program_name);

/**
 * Load and evaluate a script or module file from disk (auto-detects `.mjs` as ES module).
 *
 * @param ctx      Valid context handle.
 * @param path     Filesystem path to the `.js` / `.mjs` file.
 * @param out_err  Optional out parameter receiving an error string on failure;
 *                 must be freed with gjs_v8_free_str().
 * @return         true on success, false on error.
 */
bool gjs_v8_context_eval_file(GjsV8Context* ctx,
                              const char* path,
                              char** out_err);

/**
 * Update `globalThis.ARGV` and `imports.system.programArgs` for an existing context.
 *
 * @param ctx   Valid context handle.
 * @param argv  Array of UTF-8 argument strings (may be NULL when argc == 0).
 * @param argc  Number of entries in argv.
 * @return      true on success, false on error.
 */
bool gjs_v8_context_set_argv(GjsV8Context* ctx,
                             const char* const* argv,
                             size_t argc);

/**
 * Return a newly allocated UTF-8 string identifying the active JS engine name and version.
 * Caller must release the returned pointer with gjs_v8_free_str().
 */
char* gjs_v8_context_engine_version(GjsV8Context* ctx);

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
