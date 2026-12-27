/*
 * GJS-V8 Drop-In GjsContext C/GObject Compatibility Library (libgjs_v8_compat.so).
 *
 * Implements the upstream GNOME GJS <gjs/gjs.h> GObject GjsContext C API backed
 * by libgjs_v8_embed.so, honoring GJS_ENGINE ("v8" | "spidermonkey" | "gjs-legacy").
 */

#define GJS_COMPILATION 1

#include <gjs/gjs.h>
#include "gjs_v8_embed.h"

#include <glib-object.h>
#include <glib.h>

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

struct _GjsContext {
    GObject parent_instance;
    GjsV8Context* inner;
    char** search_path;
    char* program_name;
};

G_DEFINE_TYPE(GjsContext, gjs_context, G_TYPE_OBJECT)

enum {
    PROP_0,
    PROP_SEARCH_PATH,
    PROP_PROGRAM_NAME,
    N_PROPS
};

static GMutex g_compat_mutex;
static GList* g_all_contexts = NULL;
static GjsContext* g_current_context = NULL;
static char g_js_version_buf[128] = {0};

GQuark gjs_error_quark(void) {
    return g_quark_from_static_string("gjs-error-quark");
}

GQuark gjs_js_error_quark(void) {
    return g_quark_from_static_string("gjs-js-error-quark");
}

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

static void gjs_context_set_property(GObject* object,
                                     guint prop_id,
                                     const GValue* value,
                                     GParamSpec* pspec) {
    GjsContext* self = GJS_CONTEXT(object);
    switch (prop_id) {
        case PROP_SEARCH_PATH:
            g_strfreev(self->search_path);
            self->search_path = g_value_dup_boxed(value);
            break;
        case PROP_PROGRAM_NAME:
            g_free(self->program_name);
            self->program_name = g_value_dup_string(value);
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
        case PROP_SEARCH_PATH:
            g_value_set_boxed(value, self->search_path);
            break;
        case PROP_PROGRAM_NAME:
            g_value_set_string(value, self->program_name);
            break;
        default:
            G_OBJECT_WARN_INVALID_PROPERTY_ID(object, prop_id, pspec);
            break;
    }
}

static void gjs_context_constructed(GObject* object) {
    G_OBJECT_CLASS(gjs_context_parent_class)->constructed(object);

    GjsContext* self = GJS_CONTEXT(object);
    size_t n_paths = 0;
    if (self->search_path) {
        while (self->search_path[n_paths] != NULL) {
            n_paths++;
        }
    }

    /* Pass NULL for engine_name so libgjs_v8_embed honors GJS_ENGINE / compile-time default. */
    self->inner = gjs_v8_context_new_with_options(
        NULL,
        (const char* const*)self->search_path,
        n_paths,
        self->program_name ? self->program_name : "gjs-v8-compat");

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
        PROP_SEARCH_PATH,
        g_param_spec_boxed("search-path",
                           "Search path",
                           "Module search path entries",
                           G_TYPE_STRV,
                           G_PARAM_READWRITE | G_PARAM_CONSTRUCT_ONLY));

    g_object_class_install_property(
        object_class,
        PROP_PROGRAM_NAME,
        g_param_spec_string("program-name",
                            "Program name",
                            "Logical program name exposed via system.programInvocationName",
                            "gjs-v8-compat",
                            G_PARAM_READWRITE | G_PARAM_CONSTRUCT_ONLY));
}

static void gjs_context_init(GjsContext* self) {
    self->inner = NULL;
    self->search_path = NULL;
    self->program_name = NULL;
}

GjsContext* gjs_context_new(void) {
    return GJS_CONTEXT(g_object_new(GJS_TYPE_CONTEXT, NULL));
}

GjsContext* gjs_context_new_with_search_path(char** search_path) {
    return GJS_CONTEXT(g_object_new(GJS_TYPE_CONTEXT,
                                    "search-path", search_path,
                                    NULL));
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
        g_set_error(error, GJS_ERROR, GJS_ERROR_FAILED,
                    "%s", err_msg ? err_msg : "JavaScript evaluation failed");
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
    bool ok = gjs_v8_context_eval_file(js_context->inner, filename, &err_msg);
    if (!ok) {
        if (exit_status_p) {
            *exit_status_p = 1;
        }
        g_set_error(error, GJS_ERROR, GJS_ERROR_FAILED,
                    "%s", err_msg ? err_msg : "JavaScript file evaluation failed");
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
        g_set_error(error, GJS_ERROR, GJS_ERROR_FAILED,
                    "%s", err_msg ? err_msg : "ES module evaluation failed");
        gjs_v8_free_str(err_msg);
        return false;
    }
    gjs_v8_free_str(err_msg);
    if (exit_status_p) {
        *exit_status_p = 0;
    }
    return true;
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

    size_t argc = 0;
    if (array_values != NULL) {
        if (array_length < 0) {
            while (array_values[argc] != NULL) {
                argc++;
            }
        } else {
            argc = (size_t)array_length;
        }
    }
    (void)gjs_v8_context_set_argv(js_context->inner,
                                  (const char* const*)array_values,
                                  argc);
}

bool gjs_context_define_string_array(GjsContext* js_context,
                                     const char* array_name,
                                     gssize array_length,
                                     const char** array_values,
                                     GError** error) {
    g_return_val_if_fail(GJS_IS_CONTEXT(js_context), false);
    g_return_val_if_fail(array_name != NULL, false);

    if (strcmp(array_name, "ARGV") == 0) {
        gjs_context_set_argv(js_context, (ssize_t)array_length, array_values);
        return true;
    }

    GString* js = g_string_new("globalThis[");
    char* escaped_name = g_strescape(array_name, NULL);
    g_string_append_printf(js, "\"%s\"] = [", escaped_name);
    g_free(escaped_name);

    size_t count = 0;
    if (array_values != NULL) {
        if (array_length < 0) {
            while (array_values[count] != NULL) {
                count++;
            }
        } else {
            count = (size_t)array_length;
        }
    }
    for (size_t i = 0; i < count; i++) {
        if (i > 0) {
            g_string_append(js, ", ");
        }
        char* esc = g_strescape(array_values[i] ? array_values[i] : "", NULL);
        g_string_append_printf(js, "\"%s\"", esc);
        g_free(esc);
    }
    g_string_append(js, "];");

    int status = 0;
    bool ok = gjs_context_eval(js_context, js->str, (gssize)js->len,
                               "<define_string_array>", &status, error);
    g_string_free(js, TRUE);
    return ok;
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
        return "SpiderMonkey (gjs-v8 0.3.0)";
    }
    if (env_engine && g_ascii_strcasecmp(env_engine, "gjs-legacy") == 0) {
        return "GJS-Legacy (gjs-v8 0.3.0)";
    }
    return "V8 (gjs-v8 0.3.0)";
}
