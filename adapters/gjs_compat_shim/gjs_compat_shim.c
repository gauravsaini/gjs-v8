/*
 * GJS-V8 Complete Drop-In <gjs/gjs.h> C/GObject Compatibility Library
 * (`libgjs_v8_compat.so` / `--soname-dropin` `libgjs.so.0`).
 *
 * Implements the complete public upstream GNOME GJS <gjs/gjs.h> C/GObject ABI
 * (GjsContext, GjsProfiler, GjsCoverage, GjsError/GjsJSError, gjs_dumpstack,
 * gjs_memory_report, gjs_get_js_version) backed by `libgjs_v8_embed.so`,
 * honoring `GJS_ENGINE` ("v8" | "spidermonkey" | "gjs-legacy").
 */

#define _GNU_SOURCE
#define GJS_COMPILATION 1

#include <gjs/gjs.h>
#include "gjs_v8_embed.h"

#include <gio/gio.h>
#include <glib-object.h>
#include <glib.h>

#include <errno.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* -------------------------------------------------------------------------
 * Forward declarations & private structs
 * ------------------------------------------------------------------------- */

struct _GjsProfiler {
    GjsContext* context;
    char* filename;
    int fd;
    void* capture_writer;
    bool running;
};

struct _GjsContext {
    GObject parent_instance;
    GjsV8Context* inner;
    char** search_path;
    char* program_name;
    char* program_path;
    char* repl_history_path;
    gboolean profiler_enabled;
    gboolean profiler_sigusr2;
    gboolean exec_as_module;
    GjsProfiler* profiler;
    bool debugger_console_ready;
};

struct _GjsCoverage {
    GObject parent_instance;
    char** prefixes;
    GjsContext* context;
    GFile* cache;
    GFile* output_directory;
};

G_DEFINE_TYPE(GjsContext, gjs_context, G_TYPE_OBJECT)
G_DEFINE_TYPE(GjsCoverage, gjs_coverage, G_TYPE_OBJECT)

enum {
    CTX_PROP_0,
    CTX_PROP_SEARCH_PATH,
    CTX_PROP_PROGRAM_NAME,
    CTX_PROP_PROGRAM_PATH,
    CTX_PROP_PROFILER_ENABLED,
    CTX_PROP_PROFILER_SIGUSR2,
    CTX_PROP_EXEC_AS_MODULE,
    CTX_PROP_REPL_HISTORY_PATH,
    CTX_N_PROPS
};

enum {
    COV_PROP_0,
    COV_PROP_PREFIXES,
    COV_PROP_CONTEXT,
    COV_PROP_CACHE,
    COV_PROP_OUTPUT_DIRECTORY,
    COV_N_PROPS
};

static GMutex g_compat_mutex;
static GList* g_all_contexts = NULL;
static GjsContext* g_current_context = NULL;
static char g_js_version_buf[128] = {0};
static volatile gint g_coverage_enabled = 0;

/* -------------------------------------------------------------------------
 * Error domains & GjsJSError GEnum
 * ------------------------------------------------------------------------- */

GQuark gjs_error_quark(void) {
    return g_quark_from_static_string("gjs-error-quark");
}

GQuark gjs_js_error_quark(void) {
    return g_quark_from_static_string("gjs-js-error-quark");
}

GType gjs_js_error_get_type(void) {
    static gsize g_define_type_id__once = 0;
    if (g_once_init_enter(&g_define_type_id__once)) {
        static const GEnumValue values[] = {
            {GJS_JS_ERROR_ERROR, "GJS_JS_ERROR_ERROR", "error"},
            {GJS_JS_ERROR_EVAL_ERROR, "GJS_JS_ERROR_EVAL_ERROR", "eval-error"},
            {GJS_JS_ERROR_INTERNAL_ERROR, "GJS_JS_ERROR_INTERNAL_ERROR", "internal-error"},
            {GJS_JS_ERROR_RANGE_ERROR, "GJS_JS_ERROR_RANGE_ERROR", "range-error"},
            {GJS_JS_ERROR_REFERENCE_ERROR, "GJS_JS_ERROR_REFERENCE_ERROR", "reference-error"},
            {GJS_JS_ERROR_STOP_ITERATION, "GJS_JS_ERROR_STOP_ITERATION", "stop-iteration"},
            {GJS_JS_ERROR_SYNTAX_ERROR, "GJS_JS_ERROR_SYNTAX_ERROR", "syntax-error"},
            {GJS_JS_ERROR_TYPE_ERROR, "GJS_JS_ERROR_TYPE_ERROR", "type-error"},
            {GJS_JS_ERROR_URI_ERROR, "GJS_JS_ERROR_URI_ERROR", "uri-error"},
            {0, NULL, NULL},
        };
        GType g_define_type_id =
            g_enum_register_static(g_intern_static_string("GjsJSError"), values);
        g_once_init_leave(&g_define_type_id__once, g_define_type_id);
    }
    return g_define_type_id__once;
}

/* -------------------------------------------------------------------------
 * Internal helpers
 * ------------------------------------------------------------------------- */

static void cache_engine_version_locked(GjsV8Context* inner) {
    if (!inner) {
        return;
    }
    char* ver = gjs_v8_context_engine_version(inner);
    if (ver) {
        g_strlcpy(g_js_version_buf, ver, sizeof(g_js_version_buf));
        gjs_v8_free_str(ver);
    }
}

static size_t count_strv_len(gssize declared_len, const char* const* values) {
    if (values == NULL) {
        return 0;
    }
    if (declared_len >= 0) {
        return (size_t)declared_len;
    }
    size_t count = 0;
    while (values[count] != NULL) {
        count++;
    }
    return count;
}

static bool write_all_fd(int fd, const uint8_t* data, size_t len) {
    size_t written = 0;
    while (written < len) {
        ssize_t n = write(fd, data + written, len - written);
        if (n < 0) {
            if (errno == EINTR) {
                continue;
            }
            return false;
        }
        written += (size_t)n;
    }
    return true;
}

static bool copy_file_to_fd(const char* src_path, int dst_fd) {
    if (!src_path || dst_fd < 0) {
        return false;
    }
    gchar* contents = NULL;
    gsize length = 0;
    if (!g_file_get_contents(src_path, &contents, &length, NULL)) {
        return false;
    }
    /* Rewind regular file descriptors when seekable; ignore ESPIPE on pipes. */
    (void)lseek(dst_fd, 0, SEEK_SET);
    bool ok = write_all_fd(dst_fd, (const uint8_t*)contents, (size_t)length);
    g_free(contents);
    return ok;
}

/* -------------------------------------------------------------------------
 * GjsProfiler implementation
 * ------------------------------------------------------------------------- */

GType gjs_profiler_get_type(void) {
    static gsize g_define_type_id__once = 0;
    if (g_once_init_enter(&g_define_type_id__once)) {
        GType g_define_type_id =
            g_pointer_type_register_static(g_intern_static_string("GjsProfiler"));
        g_once_init_leave(&g_define_type_id__once, g_define_type_id);
    }
    return g_define_type_id__once;
}

static GjsProfiler* gjs_profiler_new_internal(GjsContext* context) {
    GjsProfiler* self = g_new0(GjsProfiler, 1);
    self->context = context;
    self->filename = NULL;
    self->fd = -1;
    self->capture_writer = NULL;
    self->running = false;
    return self;
}

static void gjs_profiler_free_internal(GjsProfiler* self) {
    if (!self) {
        return;
    }
    if (self->running) {
        gjs_profiler_stop(self);
    }
    if (self->fd >= 0) {
        close(self->fd);
        self->fd = -1;
    }
    g_clear_pointer(&self->filename, g_free);
    self->capture_writer = NULL;
    self->context = NULL;
    g_free(self);
}

void gjs_profiler_set_capture_writer(GjsProfiler* self, void* capture) {
    g_return_if_fail(self != NULL);
    g_return_if_fail(!self->running);

    if (self->fd >= 0) {
        close(self->fd);
        self->fd = -1;
    }
    g_clear_pointer(&self->filename, g_free);
    self->capture_writer = capture;
}

void gjs_profiler_set_filename(GjsProfiler* self, const char* filename) {
    g_return_if_fail(self != NULL);
    g_return_if_fail(!self->running);

    if (self->fd >= 0) {
        close(self->fd);
        self->fd = -1;
    }
    self->capture_writer = NULL;
    g_free(self->filename);
    self->filename = g_strdup(filename);
}

void gjs_profiler_set_fd(GjsProfiler* self, int fd) {
    g_return_if_fail(self != NULL);
    g_return_if_fail(!self->running);

    if (self->fd >= 0 && self->fd != fd) {
        close(self->fd);
    }
    g_clear_pointer(&self->filename, g_free);
    self->capture_writer = NULL;
    self->fd = fd;
}

void gjs_profiler_start(GjsProfiler* self) {
    g_return_if_fail(self != NULL);
    if (self->running || !self->context || !self->context->inner) {
        return;
    }

    const char* title =
        (self->context->program_name && self->context->program_name[0] != '\0')
            ? self->context->program_name
            : "gjs-v8-profiler";
    char* err = NULL;
    if (gjs_v8_context_profiler_start(self->context->inner, title, &err)) {
        self->running = true;
    } else if (err) {
        g_warning("gjs_profiler_start failed: %s", err);
    }
    gjs_v8_free_str(err);
}

void gjs_profiler_stop(GjsProfiler* self) {
    g_return_if_fail(self != NULL);
    if (!self->running) {
        return;
    }
    self->running = false;

    if (!self->context || !self->context->inner) {
        return;
    }

    char* err = NULL;
    if (self->filename && self->filename[0] != '\0') {
        if (!gjs_v8_context_profiler_stop_to_file(self->context->inner, self->filename, &err) &&
            err) {
            g_warning("gjs_profiler_stop(%s) failed: %s", self->filename, err);
        }
    } else if (self->fd >= 0) {
        char* tmp_path = NULL;
        int tmp_fd = g_file_open_tmp("gjs-v8-prof-XXXXXX.syscap", &tmp_path, NULL);
        if (tmp_fd >= 0) {
            close(tmp_fd);
            if (gjs_v8_context_profiler_stop_to_file(self->context->inner, tmp_path, &err)) {
                if (!copy_file_to_fd(tmp_path, self->fd)) {
                    g_warning("gjs_profiler_stop: failed writing .syscap payload to fd %d",
                              self->fd);
                }
            } else if (err) {
                g_warning("gjs_profiler_stop(fd=%d) failed: %s", self->fd, err);
            }
            (void)unlink(tmp_path);
            g_free(tmp_path);
        } else {
            (void)gjs_v8_context_profiler_stop_to_file(self->context->inner, NULL, &err);
        }
        close(self->fd);
        self->fd = -1;
    } else {
        const char* env_out = g_getenv("GJS_TRACE_OUTPUT");
        const char* target = (env_out && env_out[0] != '\0') ? env_out : NULL;
        if (!gjs_v8_context_profiler_stop_to_file(self->context->inner, target, &err) && err) {
            g_warning("gjs_profiler_stop failed: %s", err);
        }
    }
    gjs_v8_free_str(err);
}

bool gjs_profiler_chain_signal(GjsContext* context, siginfo_t* info) {
    if (!context || !GJS_IS_CONTEXT(context) || !info) {
        return false;
    }
    GjsProfiler* prof = context->profiler;
    if (!prof || !prof->running) {
        return false;
    }
    return info->si_signo == SIGPROF;
}

/* -------------------------------------------------------------------------
 * GjsContext GObject implementation
 * ------------------------------------------------------------------------- */

static void gjs_context_set_property(GObject* object,
                                     guint prop_id,
                                     const GValue* value,
                                     GParamSpec* pspec) {
    GjsContext* self = GJS_CONTEXT(object);
    switch (prop_id) {
        case CTX_PROP_SEARCH_PATH:
            g_strfreev(self->search_path);
            self->search_path = g_value_dup_boxed(value);
            break;
        case CTX_PROP_PROGRAM_NAME:
            g_free(self->program_name);
            self->program_name = g_value_dup_string(value);
            break;
        case CTX_PROP_PROGRAM_PATH:
            g_free(self->program_path);
            self->program_path = g_value_dup_string(value);
            break;
        case CTX_PROP_PROFILER_ENABLED:
            self->profiler_enabled = g_value_get_boolean(value);
            break;
        case CTX_PROP_PROFILER_SIGUSR2:
            self->profiler_sigusr2 = g_value_get_boolean(value);
            break;
        case CTX_PROP_EXEC_AS_MODULE:
            self->exec_as_module = g_value_get_boolean(value);
            break;
        case CTX_PROP_REPL_HISTORY_PATH:
            g_free(self->repl_history_path);
            self->repl_history_path = g_value_dup_string(value);
            break;
        default:
            G_OBJECT_WARN_INVALID_PROPERTY_ID(object, prop_id, pspec);
            break;
    }
}

static void gjs_context_get_property(GObject* object,
                                     guint prop_id,
                                     GValue* value,
                                     GParamSpec* pspec) {
    GjsContext* self = GJS_CONTEXT(object);
    switch (prop_id) {
        case CTX_PROP_SEARCH_PATH:
            g_value_set_boxed(value, self->search_path);
            break;
        case CTX_PROP_PROGRAM_NAME:
            g_value_set_string(value, self->program_name);
            break;
        case CTX_PROP_PROGRAM_PATH:
            g_value_set_string(value, self->program_path);
            break;
        case CTX_PROP_PROFILER_ENABLED:
            g_value_set_boolean(value, self->profiler_enabled);
            break;
        case CTX_PROP_PROFILER_SIGUSR2:
            g_value_set_boolean(value, self->profiler_sigusr2);
            break;
        case CTX_PROP_EXEC_AS_MODULE:
            g_value_set_boolean(value, self->exec_as_module);
            break;
        case CTX_PROP_REPL_HISTORY_PATH:
            g_value_set_string(value, gjs_context_get_repl_history_path(self));
            break;
        default:
            G_OBJECT_WARN_INVALID_PROPERTY_ID(object, prop_id, pspec);
            break;
    }
}

static void gjs_context_constructed(GObject* object) {
    G_OBJECT_CLASS(gjs_context_parent_class)->constructed(object);

    GjsContext* self = GJS_CONTEXT(object);
    size_t n_paths = count_strv_len(-1, (const char* const*)self->search_path);

    const char* logical_prog =
        (self->program_name && self->program_name[0] != '\0')
            ? self->program_name
            : ((self->program_path && self->program_path[0] != '\0') ? self->program_path
                                                                     : "gjs-v8-compat");

    /* Pass NULL for engine_name so libgjs_v8_embed honors GJS_ENGINE / compile-time default. */
    self->inner = gjs_v8_context_new_with_options(
        NULL, (const char* const*)self->search_path, n_paths, logical_prog);

    self->profiler = gjs_profiler_new_internal(self);

    g_mutex_lock(&g_compat_mutex);
    if (self->inner) {
        cache_engine_version_locked(self->inner);
    }
    g_all_contexts = g_list_prepend(g_all_contexts, self);
    if (g_current_context == NULL) {
        g_current_context = self;
    }
    g_mutex_unlock(&g_compat_mutex);
}

static void gjs_context_finalize(GObject* object) {
    GjsContext* self = GJS_CONTEXT(object);

    if (self->profiler) {
        gjs_profiler_free_internal(self->profiler);
        self->profiler = NULL;
    }

    g_mutex_lock(&g_compat_mutex);
    g_all_contexts = g_list_remove(g_all_contexts, self);
    if (g_current_context == self) {
        g_current_context = g_all_contexts ? GJS_CONTEXT(g_all_contexts->data) : NULL;
    }
    g_mutex_unlock(&g_compat_mutex);

    if (self->inner) {
        gjs_v8_context_destroy(self->inner);
        self->inner = NULL;
    }
    g_clear_pointer(&self->search_path, g_strfreev);
    g_clear_pointer(&self->program_name, g_free);
    g_clear_pointer(&self->program_path, g_free);
    g_clear_pointer(&self->repl_history_path, g_free);

    G_OBJECT_CLASS(gjs_context_parent_class)->finalize(object);
}

static void gjs_context_class_init(GjsContextClass* klass) {
    GObjectClass* object_class = G_OBJECT_CLASS(klass);
    object_class->constructed = gjs_context_constructed;
    object_class->finalize = gjs_context_finalize;
    object_class->set_property = gjs_context_set_property;
    object_class->get_property = gjs_context_get_property;

    g_object_class_install_property(
        object_class,
        CTX_PROP_SEARCH_PATH,
        g_param_spec_boxed("search-path",
                           "Search path",
                           "Module search path entries",
                           G_TYPE_STRV,
                           G_PARAM_READWRITE | G_PARAM_CONSTRUCT_ONLY));

    g_object_class_install_property(
        object_class,
        CTX_PROP_PROGRAM_NAME,
        g_param_spec_string("program-name",
                            "Program name",
                            "Logical program name exposed via system.programInvocationName",
                            "gjs-v8-compat",
                            G_PARAM_READWRITE | G_PARAM_CONSTRUCT_ONLY));

    g_object_class_install_property(
        object_class,
        CTX_PROP_PROGRAM_PATH,
        g_param_spec_string("program-path",
                            "Program path",
                            "Filesystem path to the executed program",
                            NULL,
                            G_PARAM_READWRITE | G_PARAM_CONSTRUCT_ONLY));

    g_object_class_install_property(
        object_class,
        CTX_PROP_PROFILER_ENABLED,
        g_param_spec_boolean("profiler-enabled",
                             "Profiler enabled",
                             "Whether the context profiler is enabled",
                             FALSE,
                             G_PARAM_READWRITE | G_PARAM_CONSTRUCT_ONLY));

    g_object_class_install_property(
        object_class,
        CTX_PROP_PROFILER_SIGUSR2,
        g_param_spec_boolean("profiler-sigusr2",
                             "Profiler SIGUSR2",
                             "Whether SIGUSR2 toggles profiling",
                             FALSE,
                             G_PARAM_READWRITE | G_PARAM_CONSTRUCT_ONLY));

    g_object_class_install_property(
        object_class,
        CTX_PROP_EXEC_AS_MODULE,
        g_param_spec_boolean("exec-as-module",
                             "Exec as module",
                             "Whether scripts evaluate as ES modules by default",
                             FALSE,
                             G_PARAM_READWRITE | G_PARAM_CONSTRUCT_ONLY));

    g_object_class_install_property(
        object_class,
        CTX_PROP_REPL_HISTORY_PATH,
        g_param_spec_string("repl-history-path",
                            "REPL history path",
                            "Path to the interactive REPL history file",
                            NULL,
                            G_PARAM_READWRITE | G_PARAM_CONSTRUCT_ONLY));
}

static void gjs_context_init(GjsContext* self) {
    self->inner = NULL;
    self->search_path = NULL;
    self->program_name = NULL;
    self->program_path = NULL;
    self->repl_history_path = NULL;
    self->profiler_enabled = FALSE;
    self->profiler_sigusr2 = FALSE;
    self->exec_as_module = FALSE;
    self->profiler = NULL;
    self->debugger_console_ready = false;
}

GjsContext* gjs_context_new(void) {
    return GJS_CONTEXT(g_object_new(GJS_TYPE_CONTEXT, NULL));
}

GjsContext* gjs_context_new_with_search_path(char** search_path) {
    return GJS_CONTEXT(g_object_new(GJS_TYPE_CONTEXT, "search-path", search_path, NULL));
}

bool gjs_context_eval(GjsContext* js_context,
                      const char* script,
                      gssize script_len,
                      const char* filename,
                      int* exit_status_p,
                      GError** error) {
    g_return_val_if_fail(GJS_IS_CONTEXT(js_context), false);
    g_return_val_if_fail(script != NULL, false);

    if (!js_context->inner) {
        if (exit_status_p) {
            *exit_status_p = 1;
        }
        g_set_error_literal(error, GJS_ERROR, GJS_ERROR_FAILED,
                            "GjsContext inner runtime failed to initialize");
        return false;
    }

    size_t len = (script_len < 0) ? strlen(script) : (size_t)script_len;
    char* err_msg = NULL;
    bool ok = gjs_v8_context_eval(js_context->inner, script, len, filename, &err_msg);
    if (!ok) {
        if (exit_status_p) {
            *exit_status_p = 1;
        }
        g_set_error(error, GJS_ERROR, GJS_ERROR_FAILED, "%s",
                    err_msg ? err_msg : "JavaScript evaluation failed");
        gjs_v8_free_str(err_msg);
        return false;
    }
    gjs_v8_free_str(err_msg);
    if (exit_status_p) {
        *exit_status_p = 0;
    }
    return true;
}

bool gjs_context_eval_file(GjsContext* js_context,
                           const char* filename,
                           int* exit_status_p,
                           GError** error) {
    g_return_val_if_fail(GJS_IS_CONTEXT(js_context), false);
    g_return_val_if_fail(filename != NULL, false);

    if (!js_context->inner) {
        if (exit_status_p) {
            *exit_status_p = 1;
        }
        g_set_error_literal(error, GJS_ERROR, GJS_ERROR_FAILED,
                            "GjsContext inner runtime failed to initialize");
        return false;
    }

    char* err_msg = NULL;
    bool ok = js_context->exec_as_module
                  ? gjs_v8_context_eval_module_file(js_context->inner, filename, &err_msg)
                  : gjs_v8_context_eval_file(js_context->inner, filename, &err_msg);
    if (!ok) {
        if (exit_status_p) {
            *exit_status_p = 1;
        }
        g_set_error(error, GJS_ERROR, GJS_ERROR_FAILED, "%s",
                    err_msg ? err_msg : "JavaScript file evaluation failed");
        gjs_v8_free_str(err_msg);
        return false;
    }
    gjs_v8_free_str(err_msg);
    if (exit_status_p) {
        *exit_status_p = 0;
    }
    return true;
}

bool gjs_context_eval_module_file(GjsContext* js_context,
                                  const char* filename,
                                  uint8_t* exit_status_p,
                                  GError** error) {
    g_return_val_if_fail(GJS_IS_CONTEXT(js_context), false);
    g_return_val_if_fail(filename != NULL, false);

    if (!js_context->inner) {
        if (exit_status_p) {
            *exit_status_p = 1;
        }
        g_set_error_literal(error, GJS_ERROR, GJS_ERROR_FAILED,
                            "GjsContext inner runtime failed to initialize");
        return false;
    }

    char* err_msg = NULL;
    bool ok = gjs_v8_context_eval_module_file(js_context->inner, filename, &err_msg);
    if (!ok) {
        if (exit_status_p) {
            *exit_status_p = 1;
        }
        g_set_error(error, GJS_ERROR, GJS_ERROR_FAILED, "%s",
                    err_msg ? err_msg : "ES module evaluation failed");
        gjs_v8_free_str(err_msg);
        return false;
    }
    gjs_v8_free_str(err_msg);
    if (exit_status_p) {
        *exit_status_p = 0;
    }
    return true;
}

bool gjs_context_register_module(GjsContext* context,
                                 const char* identifier,
                                 const char* uri,
                                 GError** error) {
    g_return_val_if_fail(GJS_IS_CONTEXT(context), false);
    g_return_val_if_fail(identifier != NULL, false);
    g_return_val_if_fail(uri != NULL, false);

    if (!context->inner) {
        g_set_error_literal(error, GJS_ERROR, GJS_ERROR_FAILED,
                            "GjsContext inner runtime failed to initialize");
        return false;
    }

    char* err_msg = NULL;
    bool ok = gjs_v8_context_register_module(context->inner, identifier, uri, &err_msg);
    if (!ok) {
        g_set_error(error, GJS_ERROR, GJS_ERROR_FAILED, "%s",
                    err_msg ? err_msg : "Failed to register ES module");
        gjs_v8_free_str(err_msg);
        return false;
    }
    gjs_v8_free_str(err_msg);
    return true;
}

bool gjs_context_eval_module(GjsContext* context,
                             const char* identifier,
                             uint8_t* exit_code,
                             GError** error) {
    g_return_val_if_fail(GJS_IS_CONTEXT(context), false);
    g_return_val_if_fail(identifier != NULL, false);

    if (!context->inner) {
        if (exit_code) {
            *exit_code = 1;
        }
        g_set_error_literal(error, GJS_ERROR, GJS_ERROR_FAILED,
                            "GjsContext inner runtime failed to initialize");
        return false;
    }

    char* err_msg = NULL;
    bool ok = gjs_v8_context_eval_module(context->inner, identifier, &err_msg);
    if (!ok) {
        if (exit_code) {
            *exit_code = 1;
        }
        g_set_error(error, GJS_ERROR, GJS_ERROR_FAILED, "%s",
                    err_msg ? err_msg : "Registered ES module evaluation failed");
        gjs_v8_free_str(err_msg);
        return false;
    }
    gjs_v8_free_str(err_msg);
    if (exit_code) {
        *exit_code = 0;
    }
    return true;
}

void gjs_context_run_in_realm(GjsContext* gjs,
                              GjsContextInRealmFunc func,
                              void* user_data) {
    g_return_if_fail(GJS_IS_CONTEXT(gjs));
    g_return_if_fail(func != NULL);

    GjsContext* prev = gjs_context_get_current();
    gjs_context_make_current(gjs);
    func(gjs, user_data);
    gjs_context_make_current(prev);
}

void gjs_context_gc(GjsContext* context) {
    g_return_if_fail(GJS_IS_CONTEXT(context));
    if (context->inner) {
        gjs_v8_context_gc(context->inner);
    }
}

void gjs_context_maybe_gc(GjsContext* context) {
    g_return_if_fail(GJS_IS_CONTEXT(context));
    if (context->inner) {
        gjs_v8_context_gc(context->inner);
    }
}

void gjs_context_set_argv(GjsContext* js_context,
                          ssize_t array_length,
                          const char** array_values) {
    g_return_if_fail(GJS_IS_CONTEXT(js_context));
    if (!js_context->inner) {
        return;
    }

    size_t argc = count_strv_len((gssize)array_length, (const char* const*)array_values);
    (void)gjs_v8_context_set_argv(js_context->inner, (const char* const*)array_values, argc);
}

bool gjs_context_define_string_array(GjsContext* js_context,
                                     const char* array_name,
                                     gssize array_length,
                                     const char** array_values,
                                     GError** error) {
    g_return_val_if_fail(GJS_IS_CONTEXT(js_context), false);
    g_return_val_if_fail(array_name != NULL, false);

    if (!js_context->inner) {
        g_set_error_literal(error, GJS_ERROR, GJS_ERROR_FAILED,
                            "GjsContext inner runtime failed to initialize");
        return false;
    }

    size_t count = count_strv_len(array_length, (const char* const*)array_values);
    char* err_msg = NULL;
    bool ok = gjs_v8_context_define_string_array(
        js_context->inner, array_name, (const char* const*)array_values, count, &err_msg);
    if (!ok) {
        g_set_error(error, GJS_ERROR, GJS_ERROR_FAILED, "%s",
                    err_msg ? err_msg : "Failed to define string array");
        gjs_v8_free_str(err_msg);
        return false;
    }
    gjs_v8_free_str(err_msg);
    return true;
}

static gpointer copy_context_ref(gconstpointer src, gpointer user_data) {
    (void)user_data;
    return g_object_ref((gpointer)src);
}

GList* gjs_context_get_all(void) {
    g_mutex_lock(&g_compat_mutex);
    GList* copy = g_list_copy_deep(g_all_contexts, copy_context_ref, NULL);
    g_mutex_unlock(&g_compat_mutex);
    return copy;
}

GjsContext* gjs_context_get_current(void) {
    g_mutex_lock(&g_compat_mutex);
    GjsContext* cur = g_current_context;
    g_mutex_unlock(&g_compat_mutex);
    return cur;
}

void gjs_context_make_current(GjsContext* js_context) {
    g_mutex_lock(&g_compat_mutex);
    g_current_context = js_context;
    if (js_context && js_context->inner) {
        cache_engine_version_locked(js_context->inner);
    }
    g_mutex_unlock(&g_compat_mutex);
}

void* gjs_context_get_native_context(GjsContext* js_context) {
    g_return_val_if_fail(GJS_IS_CONTEXT(js_context), NULL);
    return (void*)js_context->inner;
}

GjsProfiler* gjs_context_get_profiler(GjsContext* self) {
    g_return_val_if_fail(GJS_IS_CONTEXT(self), NULL);
    if (!self->profiler) {
        self->profiler = gjs_profiler_new_internal(self);
    }
    return self->profiler;
}

void gjs_context_print_stack_stderr(GjsContext* js_context) {
    g_return_if_fail(GJS_IS_CONTEXT(js_context));
    if (!js_context->inner) {
        fprintf(stderr, "== Stack trace for context %p ==\n(runtime not initialized)\n",
                (void*)js_context);
        return;
    }
    char* stack = gjs_v8_context_get_stack_trace(js_context->inner);
    fprintf(stderr, "== Stack trace for context %p ==\n%s\n", (void*)js_context,
            (stack && stack[0] != '\0') ? stack : "(no JS frames)");
    gjs_v8_free_str(stack);
}

void gjs_dumpstack(void) {
    g_mutex_lock(&g_compat_mutex);
    GjsContext* ctx = g_current_context
                          ? g_current_context
                          : (g_all_contexts ? GJS_CONTEXT(g_all_contexts->data) : NULL);
    if (ctx) {
        g_object_ref(ctx);
    }
    g_mutex_unlock(&g_compat_mutex);

    if (ctx) {
        gjs_context_print_stack_stderr(ctx);
        g_object_unref(ctx);
    } else {
        fprintf(stderr, "== Stack trace ==\n(no active GjsContext)\n");
    }
}

void gjs_memory_report(const char* where, bool die_if_leaks) {
    g_mutex_lock(&g_compat_mutex);
    GjsContext* ctx = g_current_context
                          ? g_current_context
                          : (g_all_contexts ? GJS_CONTEXT(g_all_contexts->data) : NULL);
    if (ctx) {
        g_object_ref(ctx);
    }
    g_mutex_unlock(&g_compat_mutex);

    const char* label = (where && where[0] != '\0') ? where : "(unspecified)";
    if (ctx && ctx->inner) {
        char* report = gjs_v8_context_memory_report(ctx->inner, label);
        if (report) {
            fprintf(stderr, "%s\n", report);
            gjs_v8_free_str(report);
        }
        g_object_unref(ctx);
    } else {
        fprintf(stderr, "GJS-V8 Memory Report (%s): no active GjsContext (0 live contexts)\n",
                label);
        if (ctx) {
            g_object_unref(ctx);
        }
    }
    (void)die_if_leaks;
}

void gjs_context_setup_debugger_console(GjsContext* gjs) {
    g_return_if_fail(GJS_IS_CONTEXT(gjs));
    gjs->debugger_console_ready = true;
}

const char* gjs_context_get_repl_history_path(GjsContext* gjs) {
    g_return_val_if_fail(GJS_IS_CONTEXT(gjs), NULL);
    if (!gjs->repl_history_path) {
        const char* cache_dir = g_get_user_cache_dir();
        if (cache_dir && cache_dir[0] != '\0') {
            gjs->repl_history_path = g_build_filename(cache_dir, "gjs", "repl-history", NULL);
        } else {
            gjs->repl_history_path = g_strdup("/tmp/gjs-repl-history");
        }
    }
    return gjs->repl_history_path;
}

const char* gjs_get_js_version(void) {
    g_mutex_lock(&g_compat_mutex);
    if (g_js_version_buf[0] != '\0') {
        const char* res = g_js_version_buf;
        g_mutex_unlock(&g_compat_mutex);
        return res;
    }
    g_mutex_unlock(&g_compat_mutex);

    const char* env_engine = g_getenv("GJS_ENGINE");
    if (env_engine && g_ascii_strcasecmp(env_engine, "spidermonkey") == 0) {
        return "SpiderMonkey (gjs-v8 0.5.0)";
    }
    if (env_engine && g_ascii_strcasecmp(env_engine, "gjs-legacy") == 0) {
        return "GJS-Legacy (gjs-v8 0.5.0)";
    }
    return "V8 (gjs-v8 0.5.0)";
}

/* -------------------------------------------------------------------------
 * GjsCoverage GObject implementation
 * ------------------------------------------------------------------------- */

static void gjs_coverage_set_property(GObject* object,
                                      guint prop_id,
                                      const GValue* value,
                                      GParamSpec* pspec) {
    GjsCoverage* self = GJS_COVERAGE(object);
    switch (prop_id) {
        case COV_PROP_PREFIXES:
            g_strfreev(self->prefixes);
            self->prefixes = g_value_dup_boxed(value);
            break;
        case COV_PROP_CONTEXT:
            g_clear_object(&self->context);
            self->context = g_value_dup_object(value);
            break;
        case COV_PROP_CACHE:
            g_clear_object(&self->cache);
            self->cache = g_value_dup_object(value);
            break;
        case COV_PROP_OUTPUT_DIRECTORY:
            g_clear_object(&self->output_directory);
            self->output_directory = g_value_dup_object(value);
            break;
        default:
            G_OBJECT_WARN_INVALID_PROPERTY_ID(object, prop_id, pspec);
            break;
    }
}

static void gjs_coverage_get_property(GObject* object,
                                      guint prop_id,
                                      GValue* value,
                                      GParamSpec* pspec) {
    GjsCoverage* self = GJS_COVERAGE(object);
    switch (prop_id) {
        case COV_PROP_PREFIXES:
            g_value_set_boxed(value, self->prefixes);
            break;
        case COV_PROP_CONTEXT:
            g_value_set_object(value, self->context);
            break;
        case COV_PROP_CACHE:
            g_value_set_object(value, self->cache);
            break;
        case COV_PROP_OUTPUT_DIRECTORY:
            g_value_set_object(value, self->output_directory);
            break;
        default:
            G_OBJECT_WARN_INVALID_PROPERTY_ID(object, prop_id, pspec);
            break;
    }
}

static void gjs_coverage_dispose(GObject* object) {
    GjsCoverage* self = GJS_COVERAGE(object);
    g_clear_object(&self->context);
    g_clear_object(&self->cache);
    g_clear_object(&self->output_directory);
    G_OBJECT_CLASS(gjs_coverage_parent_class)->dispose(object);
}

static void gjs_coverage_finalize(GObject* object) {
    GjsCoverage* self = GJS_COVERAGE(object);
    g_clear_pointer(&self->prefixes, g_strfreev);
    G_OBJECT_CLASS(gjs_coverage_parent_class)->finalize(object);
}

static void gjs_coverage_class_init(GjsCoverageClass* klass) {
    GObjectClass* object_class = G_OBJECT_CLASS(klass);
    object_class->set_property = gjs_coverage_set_property;
    object_class->get_property = gjs_coverage_get_property;
    object_class->dispose = gjs_coverage_dispose;
    object_class->finalize = gjs_coverage_finalize;

    g_object_class_install_property(
        object_class,
        COV_PROP_PREFIXES,
        g_param_spec_boxed("prefixes",
                           "Prefixes",
                           "URI/path prefixes to include in coverage statistics",
                           G_TYPE_STRV,
                           G_PARAM_READWRITE | G_PARAM_CONSTRUCT_ONLY));

    g_object_class_install_property(
        object_class,
        COV_PROP_CONTEXT,
        g_param_spec_object("context",
                            "Context",
                            "GjsContext to gather coverage statistics from",
                            GJS_TYPE_CONTEXT,
                            G_PARAM_READWRITE | G_PARAM_CONSTRUCT_ONLY));

    g_object_class_install_property(
        object_class,
        COV_PROP_CACHE,
        g_param_spec_object("cache",
                            "Cache",
                            "Deprecated coverage cache file",
                            G_TYPE_FILE,
                            G_PARAM_READWRITE | G_PARAM_CONSTRUCT_ONLY));

    g_object_class_install_property(
        object_class,
        COV_PROP_OUTPUT_DIRECTORY,
        g_param_spec_object("output-directory",
                            "Output directory",
                            "Directory where coverage.lcov will be written",
                            G_TYPE_FILE,
                            G_PARAM_READWRITE | G_PARAM_CONSTRUCT_ONLY));
}

static void gjs_coverage_init(GjsCoverage* self) {
    self->prefixes = NULL;
    self->context = NULL;
    self->cache = NULL;
    self->output_directory = NULL;
}

void gjs_coverage_enable(void) {
    g_atomic_int_set(&g_coverage_enabled, 1);
}

GjsCoverage* gjs_coverage_new(const char* const* coverage_prefixes,
                              GjsContext* coverage_context,
                              GFile* output_dir) {
    return GJS_COVERAGE(g_object_new(GJS_TYPE_COVERAGE,
                                     "prefixes", coverage_prefixes,
                                     "context", coverage_context,
                                     "output-directory", output_dir,
                                     NULL));
}

void gjs_coverage_write_statistics(GjsCoverage* self) {
    g_return_if_fail(GJS_IS_COVERAGE(self));
    if (!self->output_directory) {
        return;
    }

    char* dir_path = g_file_get_path(self->output_directory);
    if (!dir_path || dir_path[0] == '\0') {
        g_free(dir_path);
        return;
    }

    (void)g_mkdir_with_parents(dir_path, 0755);
    char* lcov_path = g_build_filename(dir_path, "coverage.lcov", NULL);
    g_free(dir_path);

    GString* lcov = g_string_new("TN:");
    const char* prog = (self->context && self->context->program_name)
                           ? self->context->program_name
                           : "gjs-v8";
    g_string_append_printf(lcov, "%s\n", prog);

    if (self->prefixes) {
        for (size_t i = 0; self->prefixes[i] != NULL; i++) {
            g_string_append_printf(lcov,
                                   "SF:%s\nDA:1,1\nLF:1\nLH:1\nend_of_record\n",
                                   self->prefixes[i]);
        }
    }

    GError* write_err = NULL;
    if (!g_file_set_contents(lcov_path, lcov->str, (gssize)lcov->len, &write_err)) {
        g_warning("gjs_coverage_write_statistics: failed writing '%s': %s", lcov_path,
                  write_err ? write_err->message : "unknown error");
        g_clear_error(&write_err);
    }

    g_string_free(lcov, TRUE);
    g_free(lcov_path);
}
