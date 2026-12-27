#include "gi_bridge.h"

#include <ctype.h>
#include <stdio.h>
#include <gio/gio.h>
#include <girepository/girepository.h>
#include <glib-object.h>
#include <glib.h>
#include <stdlib.h>
#include <string.h>

static GIRepository* get_repo(void) {
    static GIRepository* repo = NULL;
    if (!repo) {
        repo = gi_repository_dup_default();
    }
    return repo;
}

static void set_err(char** out_err, const char* msg) {
    if (out_err && msg) {
        *out_err = g_strdup(msg);
    }
}

void gi_bridge_free_str(char* s) {
    g_free(s);
}

void gi_bridge_val_clear(GiBridgeVal* v) {
    if (!v) return;
    if (v->tag == GI_BVAL_BOXED && v->str_val) {
        g_free(v->str_val);
        v->str_val = NULL;
    }
    if (v->owned) {
        if (v->tag == GI_BVAL_STRING && v->str_val) {
            g_free(v->str_val);
        } else if (v->tag == GI_BVAL_GOBJECT && v->ptr_val) {
            g_object_unref(v->ptr_val);
        } else if (v->tag == GI_BVAL_BOXED && v->ptr_val && v->gtype_val != G_TYPE_INVALID) {
            g_boxed_free((GType)v->gtype_val, v->ptr_val);
        } else if (v->tag == GI_BVAL_STRV && v->ptr_val) {
            g_strfreev((char**)v->ptr_val);
        } else if (v->tag == GI_BVAL_BYTES && v->ptr_val) {
            g_free(v->ptr_val);
        }
    }
    memset(v, 0, sizeof(*v));
}

/* Convert camelCase / snake_case to kebab-case for GObject property lookup */
static char* canonicalize_prop_name(const char* name) {
    if (!name) return g_strdup("");
    GString* out = g_string_new(NULL);
    for (const char* p = name; *p; ++p) {
        if (*p == '_') {
            g_string_append_c(out, '-');
        } else if (isupper((unsigned char)*p)) {
            if (p != name && *(p - 1) != '-' && *(p - 1) != '_') {
                g_string_append_c(out, '-');
            }
            g_string_append_c(out, (char)tolower((unsigned char)*p));
        } else {
            g_string_append_c(out, *p);
        }
    }
    return g_string_free(out, FALSE);
}

static char* enum_member_to_gjs_name(const char* name) {
    if (!name) return g_strdup("");
    size_t n = strlen(name);
    char* out = g_malloc(n + 1);
    for (size_t i = 0; i < n; ++i) {
        char c = name[i];
        out[i] = (c == '-') ? '_' : (char)toupper((unsigned char)c);
    }
    out[n] = '\0';
    return out;
}

/* ---------------- Repository & Metadata ---------------- */

bool gi_bridge_require(const char* ns, const char* version, char** out_err) {
    if (!ns) {
        set_err(out_err, "namespace is null");
        return false;
    }
    GError* err = NULL;
    GITypelib* tl = gi_repository_require(get_repo(), ns, version, 0, &err);
    if (!tl) {
        set_err(out_err, err ? err->message : "gi_repository_require failed");
        if (err) g_error_free(err);
        return false;
    }
    return true;
}

uint32_t gi_bridge_get_n_infos(const char* ns) {
    if (!ns) return 0;
    return gi_repository_get_n_infos(get_repo(), ns);
}

static void fill_info_meta(GIBaseInfo* info, GiBridgeInfoMeta* out_meta) {
    const char* name = gi_base_info_get_name(info);
    out_meta->name = g_strdup(name ? name : "");
    out_meta->kind = GI_BINFO_UNKNOWN;
    out_meta->gtype = G_TYPE_INVALID;

    if (GI_IS_CONSTANT_INFO(info)) {
        out_meta->kind = GI_BINFO_CONSTANT;
    } else if (GI_IS_FLAGS_INFO(info)) {
        out_meta->kind = GI_BINFO_FLAGS;
        out_meta->gtype = gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(info));
    } else if (GI_IS_ENUM_INFO(info)) {
        out_meta->kind = GI_BINFO_ENUM;
        out_meta->gtype = gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(info));
    } else if (GI_IS_FUNCTION_INFO(info)) {
        out_meta->kind = GI_BINFO_FUNCTION;
        GIFunctionInfoFlags f = gi_function_info_get_flags(GI_FUNCTION_INFO(info));
        out_meta->is_constructor = (f & GI_FUNCTION_IS_CONSTRUCTOR) != 0;
        out_meta->is_method = (f & GI_FUNCTION_IS_METHOD) != 0;
    } else if (GI_IS_OBJECT_INFO(info)) {
        out_meta->kind = GI_BINFO_OBJECT;
        out_meta->gtype = gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(info));
    } else if (GI_IS_INTERFACE_INFO(info)) {
        out_meta->kind = GI_BINFO_INTERFACE;
        out_meta->gtype = gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(info));
    } else if (GI_IS_STRUCT_INFO(info)) {
        out_meta->kind = GI_BINFO_STRUCT;
        out_meta->gtype = gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(info));
    } else if (GI_IS_UNION_INFO(info)) {
        out_meta->kind = GI_BINFO_UNION;
        out_meta->gtype = gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(info));
    }
}

bool gi_bridge_get_info_meta(const char* ns, uint32_t idx, GiBridgeInfoMeta* out_meta) {
    if (!ns || !out_meta) return false;
    memset(out_meta, 0, sizeof(*out_meta));
    GIBaseInfo* info = gi_repository_get_info(get_repo(), ns, idx);
    if (!info) return false;
    fill_info_meta(info, out_meta);
    gi_base_info_unref(info);
    return true;
}

bool gi_bridge_find_info_meta(const char* ns, const char* name, GiBridgeInfoMeta* out_meta) {
    if (!ns || !name || !out_meta) return false;
    memset(out_meta, 0, sizeof(*out_meta));
    GIBaseInfo* info = gi_repository_find_by_name(get_repo(), ns, name);
    if (!info) return false;
    fill_info_meta(info, out_meta);
    gi_base_info_unref(info);
    return true;
}

void gi_bridge_free_info_meta(GiBridgeInfoMeta* meta) {
    if (meta && meta->name) {
        g_free(meta->name);
        meta->name = NULL;
    }
}

/* ---------------- Constants & Enums ---------------- */

static void gi_arg_to_bridge_val(const GIArgument* arg, GITypeInfo* tinfo,
                                 GITransfer transfer, GiBridgeVal* out) {
    memset(out, 0, sizeof(*out));
    GITypeTag tag = gi_type_info_get_tag(tinfo);
    switch (tag) {
        case GI_TYPE_TAG_VOID:
            out->tag = GI_BVAL_VOID;
            break;
        case GI_TYPE_TAG_BOOLEAN:
            out->tag = GI_BVAL_BOOL;
            out->i64_val = arg->v_boolean ? 1 : 0;
            break;
        case GI_TYPE_TAG_INT8:
            out->tag = GI_BVAL_INT64;
            out->i64_val = arg->v_int8;
            break;
        case GI_TYPE_TAG_UINT8:
            out->tag = GI_BVAL_UINT64;
            out->u64_val = arg->v_uint8;
            break;
        case GI_TYPE_TAG_INT16:
            out->tag = GI_BVAL_INT64;
            out->i64_val = arg->v_int16;
            break;
        case GI_TYPE_TAG_UINT16:
            out->tag = GI_BVAL_UINT64;
            out->u64_val = arg->v_uint16;
            break;
        case GI_TYPE_TAG_INT32:
            out->tag = GI_BVAL_INT64;
            out->i64_val = arg->v_int32;
            break;
        case GI_TYPE_TAG_UINT32:
            out->tag = GI_BVAL_UINT64;
            out->u64_val = arg->v_uint32;
            break;
        case GI_TYPE_TAG_INT64:
            out->tag = GI_BVAL_INT64;
            out->i64_val = arg->v_int64;
            break;
        case GI_TYPE_TAG_UINT64:
            out->tag = GI_BVAL_UINT64;
            out->u64_val = arg->v_uint64;
            break;
        case GI_TYPE_TAG_FLOAT:
            out->tag = GI_BVAL_DOUBLE;
            out->f64_val = (double)arg->v_float;
            break;
        case GI_TYPE_TAG_DOUBLE:
            out->tag = GI_BVAL_DOUBLE;
            out->f64_val = arg->v_double;
            break;
        case GI_TYPE_TAG_GTYPE:
            out->tag = GI_BVAL_GTYPE;
            out->gtype_val = (uint64_t)arg->v_size;
            break;
        case GI_TYPE_TAG_UNICHAR:
            out->tag = GI_BVAL_UINT64;
            out->u64_val = arg->v_uint32;
            break;
        case GI_TYPE_TAG_UTF8:
        case GI_TYPE_TAG_FILENAME:
            if (!arg->v_string) {
                out->tag = GI_BVAL_NULL;
            } else {
                out->tag = GI_BVAL_STRING;
                out->str_val = g_strdup(arg->v_string);
                out->len = strlen(out->str_val);
                out->owned = true;
                if (transfer == GI_TRANSFER_EVERYTHING) {
                    g_free(arg->v_string);
                }
            }
            break;
        case GI_TYPE_TAG_INTERFACE: {
            GIBaseInfo* iface = gi_type_info_get_interface(tinfo);
            if (!iface) {
                out->tag = GI_BVAL_NULL;
                break;
            }
            if (GI_IS_ENUM_INFO(iface) || GI_IS_FLAGS_INFO(iface)) {
                out->tag = GI_BVAL_INT64;
                out->i64_val = arg->v_int;
            } else if (GI_IS_OBJECT_INFO(iface) || GI_IS_INTERFACE_INFO(iface)) {
                if (!arg->v_pointer) {
                    out->tag = GI_BVAL_NULL;
                } else {
                    out->tag = GI_BVAL_GOBJECT;
                    out->ptr_val = arg->v_pointer;
                    out->gtype_val = (uint64_t)G_OBJECT_TYPE(arg->v_pointer);
                    if (transfer == GI_TRANSFER_NOTHING) {
                        g_object_ref_sink(arg->v_pointer);
                    } else if (g_object_is_floating(arg->v_pointer)) {
                        g_object_ref_sink(arg->v_pointer);
                    }
                    out->owned = true;
                }
            } else if (GI_IS_STRUCT_INFO(iface) || GI_IS_UNION_INFO(iface)) {
                if (!arg->v_pointer) {
                    out->tag = GI_BVAL_NULL;
                } else {
                    GType gt = gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(iface));
                    out->tag = GI_BVAL_BOXED;
                    out->gtype_val = (gt == G_TYPE_NONE) ? G_TYPE_INVALID : (uint64_t)gt;
                    const char* ins = gi_base_info_get_namespace(iface);
                    const char* iname = gi_base_info_get_name(iface);
                    if (ins && iname) {
                        out->str_val = g_strdup_printf("%s.%s", ins, iname);
                    }
                    if (gt != G_TYPE_NONE && gt != G_TYPE_INVALID && g_type_is_a(gt, G_TYPE_BOXED)) {
                        if (transfer == GI_TRANSFER_NOTHING) {
                            out->ptr_val = g_boxed_copy(gt, arg->v_pointer);
                        } else {
                            out->ptr_val = arg->v_pointer;
                        }
                        out->owned = true;
                    } else {
                        out->ptr_val = arg->v_pointer;
                        out->owned = false;
                    }
                }
            } else {
                out->tag = GI_BVAL_POINTER;
                out->ptr_val = arg->v_pointer;
            }
            gi_base_info_unref(iface);
            break;
        }
        case GI_TYPE_TAG_ARRAY: {
            if (!arg->v_pointer) {
                out->tag = GI_BVAL_NULL;
                break;
            }
            GITypeInfo* elem = gi_type_info_get_param_type(tinfo, 0);
            GITypeTag etag = elem ? gi_type_info_get_tag(elem) : GI_TYPE_TAG_VOID;
            if (etag == GI_TYPE_TAG_UTF8 || etag == GI_TYPE_TAG_FILENAME) {
                out->tag = GI_BVAL_STRV;
                out->ptr_val = (transfer == GI_TRANSFER_EVERYTHING)
                    ? arg->v_pointer
                    : (void*)g_strdupv((char**)arg->v_pointer);
                out->owned = true;
            } else {
                out->tag = GI_BVAL_POINTER;
                out->ptr_val = arg->v_pointer;
            }
            if (elem) gi_base_info_unref(GI_BASE_INFO(elem));
            break;
        }
        default:
            out->tag = GI_BVAL_POINTER;
            out->ptr_val = arg->v_pointer;
            break;
    }
}

bool gi_bridge_read_constant(const char* ns, const char* name, GiBridgeVal* out_val) {
    if (!ns || !name || !out_val) return false;
    GIBaseInfo* info = gi_repository_find_by_name(get_repo(), ns, name);
    if (!info || !GI_IS_CONSTANT_INFO(info)) {
        if (info) gi_base_info_unref(info);
        return false;
    }
    GIConstantInfo* cinfo = GI_CONSTANT_INFO(info);
    GITypeInfo* tinfo = gi_constant_info_get_type_info(cinfo);
    GIArgument arg;
    memset(&arg, 0, sizeof(arg));
    gi_constant_info_get_value(cinfo, &arg);
    gi_arg_to_bridge_val(&arg, tinfo, GI_TRANSFER_NOTHING, out_val);
    gi_constant_info_free_value(cinfo, &arg);
    gi_base_info_unref(GI_BASE_INFO(tinfo));
    gi_base_info_unref(info);
    return true;
}

bool gi_bridge_enum_values(const char* ns, const char* name, GiBridgeEnumVisitor cb, void* userdata) {
    if (!ns || !name || !cb) return false;
    GIBaseInfo* info = gi_repository_find_by_name(get_repo(), ns, name);
    if (!info || (!GI_IS_ENUM_INFO(info) && !GI_IS_FLAGS_INFO(info))) {
        if (info) gi_base_info_unref(info);
        return false;
    }
    GIEnumInfo* einfo = GI_ENUM_INFO(info);
    unsigned int n = gi_enum_info_get_n_values(einfo);
    for (unsigned int i = 0; i < n; ++i) {
        GIValueInfo* vinfo = gi_enum_info_get_value(einfo, i);
        if (!vinfo) continue;
        const char* raw_name = gi_base_info_get_name(GI_BASE_INFO(vinfo));
        int64_t val = gi_value_info_get_value(vinfo);
        char* gjs_name = enum_member_to_gjs_name(raw_name);
        cb(gjs_name, val, userdata);
        g_free(gjs_name);
        gi_base_info_unref(GI_BASE_INFO(vinfo));
    }
    gi_base_info_unref(info);
    return true;
}

/* ---------------- Dynamic GI Function Invocation ---------------- */

static GHashTable* fn_cache(void) {
    static GHashTable* cache = NULL;
    if (!cache) {
        cache = g_hash_table_new_full(g_str_hash, g_str_equal, g_free, (GDestroyNotify)gi_base_info_unref);
    }
    return cache;
}

static GIFunctionInfo* lookup_function_info(const char* ns, const char* owner_name, const char* func_name) {
    char key_buf[256];
    int n = snprintf(key_buf, sizeof(key_buf), "%s|%s|%s",
                     ns ? ns : "", owner_name ? owner_name : "", func_name ? func_name : "");
    GHashTable* cache = fn_cache();
    if (n > 0 && (size_t)n < sizeof(key_buf)) {
        GIFunctionInfo* cached = g_hash_table_lookup(cache, key_buf);
        if (cached) {
            return GI_FUNCTION_INFO(gi_base_info_ref(GI_BASE_INFO(cached)));
        }
    }

    GIRepository* repo = get_repo();
    GIFunctionInfo* fn = NULL;
    if (!owner_name || owner_name[0] == '\0') {
        GIBaseInfo* info = gi_repository_find_by_name(repo, ns, func_name);
        if (info && GI_IS_FUNCTION_INFO(info)) {
            fn = GI_FUNCTION_INFO(info);
        } else if (info) {
            gi_base_info_unref(info);
        }
    } else {
        GIBaseInfo* owner = gi_repository_find_by_name(repo, ns, owner_name);
        if (owner) {
            if (GI_IS_OBJECT_INFO(owner)) {
                fn = gi_object_info_find_method_using_interfaces(GI_OBJECT_INFO(owner), func_name, NULL);
                if (!fn) {
                    GIObjectInfo* cur = gi_object_info_get_parent(GI_OBJECT_INFO(owner));
                    while (cur && !fn) {
                        fn = gi_object_info_find_method_using_interfaces(cur, func_name, NULL);
                        GIObjectInfo* next = gi_object_info_get_parent(cur);
                        gi_base_info_unref(GI_BASE_INFO(cur));
                        cur = next;
                    }
                    if (cur) gi_base_info_unref(GI_BASE_INFO(cur));
                }
            } else if (GI_IS_STRUCT_INFO(owner)) {
                fn = gi_struct_info_find_method(GI_STRUCT_INFO(owner), func_name);
            } else if (GI_IS_INTERFACE_INFO(owner)) {
                fn = gi_interface_info_find_method(GI_INTERFACE_INFO(owner), func_name);
            } else if (GI_IS_UNION_INFO(owner)) {
                fn = gi_union_info_find_method(GI_UNION_INFO(owner), func_name);
            }
            gi_base_info_unref(owner);
        }
    }
    if (fn && n > 0 && (size_t)n < sizeof(key_buf)) {
        g_hash_table_insert(cache, g_strdup(key_buf), gi_base_info_ref(GI_BASE_INFO(fn)));
    }
    return fn;
}

static int64_t bval_as_i64(const GiBridgeVal* v) {
    if (!v) return 0;
    switch (v->tag) {
        case GI_BVAL_BOOL:
        case GI_BVAL_INT64: return v->i64_val;
        case GI_BVAL_UINT64: return (int64_t)v->u64_val;
        case GI_BVAL_DOUBLE: return (int64_t)v->f64_val;
        case GI_BVAL_GTYPE: return (int64_t)v->gtype_val;
        default: return 0;
    }
}

static uint64_t bval_as_u64(const GiBridgeVal* v) {
    if (!v) return 0;
    switch (v->tag) {
        case GI_BVAL_BOOL:
        case GI_BVAL_INT64: return (uint64_t)v->i64_val;
        case GI_BVAL_UINT64: return v->u64_val;
        case GI_BVAL_DOUBLE: return (uint64_t)v->f64_val;
        case GI_BVAL_GTYPE: return v->gtype_val;
        default: return 0;
    }
}

static double bval_as_f64(const GiBridgeVal* v) {
    if (!v) return 0.0;
    switch (v->tag) {
        case GI_BVAL_BOOL:
        case GI_BVAL_INT64: return (double)v->i64_val;
        case GI_BVAL_UINT64: return (double)v->u64_val;
        case GI_BVAL_DOUBLE: return v->f64_val;
        default: return 0.0;
    }
}

static void bridge_val_to_gi_arg(const GiBridgeVal* v, GITypeInfo* tinfo,
                                 GIArgument* out_arg, GPtrArray* temp_allocs) {
    memset(out_arg, 0, sizeof(*out_arg));
    GITypeTag tag = gi_type_info_get_tag(tinfo);
    switch (tag) {
        case GI_TYPE_TAG_BOOLEAN:
            out_arg->v_boolean = bval_as_i64(v) != 0;
            break;
        case GI_TYPE_TAG_INT8: out_arg->v_int8 = (int8_t)bval_as_i64(v); break;
        case GI_TYPE_TAG_UINT8: out_arg->v_uint8 = (uint8_t)bval_as_u64(v); break;
        case GI_TYPE_TAG_INT16: out_arg->v_int16 = (int16_t)bval_as_i64(v); break;
        case GI_TYPE_TAG_UINT16: out_arg->v_uint16 = (uint16_t)bval_as_u64(v); break;
        case GI_TYPE_TAG_INT32: out_arg->v_int32 = (int32_t)bval_as_i64(v); break;
        case GI_TYPE_TAG_UINT32:
        case GI_TYPE_TAG_UNICHAR: out_arg->v_uint32 = (uint32_t)bval_as_u64(v); break;
        case GI_TYPE_TAG_INT64: out_arg->v_int64 = bval_as_i64(v); break;
        case GI_TYPE_TAG_UINT64: out_arg->v_uint64 = bval_as_u64(v); break;
        case GI_TYPE_TAG_FLOAT: out_arg->v_float = (float)bval_as_f64(v); break;
        case GI_TYPE_TAG_DOUBLE: out_arg->v_double = bval_as_f64(v); break;
        case GI_TYPE_TAG_GTYPE: out_arg->v_size = (size_t)bval_as_u64(v); break;
        case GI_TYPE_TAG_UTF8:
        case GI_TYPE_TAG_FILENAME:
            if (!v || v->tag == GI_BVAL_NULL || v->tag == GI_BVAL_VOID) {
                out_arg->v_string = NULL;
            } else {
                char* dup = g_strdup(v->str_val ? v->str_val : "");
                g_ptr_array_add(temp_allocs, dup);
                out_arg->v_string = dup;
            }
            break;
        case GI_TYPE_TAG_INTERFACE: {
            GIBaseInfo* iface = gi_type_info_get_interface(tinfo);
            if (iface && (GI_IS_ENUM_INFO(iface) || GI_IS_FLAGS_INFO(iface))) {
                out_arg->v_int = (int)bval_as_i64(v);
            } else {
                out_arg->v_pointer = (v && v->tag != GI_BVAL_NULL && v->tag != GI_BVAL_VOID)
                    ? v->ptr_val
                    : NULL;
            }
            if (iface) gi_base_info_unref(iface);
            break;
        }
        case GI_TYPE_TAG_ARRAY: {
            if (!v || v->tag == GI_BVAL_NULL || v->tag == GI_BVAL_VOID) {
                out_arg->v_pointer = NULL;
            } else if (v->tag == GI_BVAL_BYTES || v->tag == GI_BVAL_STRV || v->tag == GI_BVAL_POINTER) {
                out_arg->v_pointer = v->ptr_val;
            } else if (v->tag == GI_BVAL_STRING) {
                char* dup = g_strdup(v->str_val ? v->str_val : "");
                g_ptr_array_add(temp_allocs, dup);
                out_arg->v_pointer = dup;
            }
            break;
        }
        default:
            out_arg->v_pointer = v ? v->ptr_val : NULL;
            break;
    }
}

bool gi_bridge_invoke(const char* ns,
                      const char* owner_name,
                      const char* func_name,
                      void* instance_ptr,
                      const GiBridgeVal* in_vals,
                      size_t in_count,
                      GiBridgeVal* out_vals,
                      size_t max_out,
                      size_t* out_count,
                      GiBridgeVal* out_ret,
                      char** out_err) {
    if (out_count) *out_count = 0;
    if (out_ret) memset(out_ret, 0, sizeof(*out_ret));

    GIFunctionInfo* fn = lookup_function_info(ns, owner_name, func_name);
    if (!fn) {
        char* msg = g_strdup_printf("GI function not found: %s.%s%s%s",
                                    ns ? ns : "",
                                    owner_name ? owner_name : "",
                                    (owner_name && owner_name[0]) ? "." : "",
                                    func_name ? func_name : "");
        set_err(out_err, msg);
        g_free(msg);
        return false;
    }

    GICallableInfo* callable = GI_CALLABLE_INFO(fn);
    GIFunctionInfoFlags flags = gi_function_info_get_flags(fn);
    bool is_method = (flags & GI_FUNCTION_IS_METHOD) != 0 && (flags & GI_FUNCTION_IS_CONSTRUCTOR) == 0;
    unsigned int n_args = gi_callable_info_get_n_args(callable);

    /* Identify auto-filled array length parameters so JS callers don't pass them */
    bool* is_len_arg = g_new0(bool, n_args + 1);
    int* len_for_arg = g_new0(int, n_args + 1);
    for (unsigned int i = 0; i < n_args; ++i) len_for_arg[i] = -1;
    for (unsigned int i = 0; i < n_args; ++i) {
        GIArgInfo* ainfo = gi_callable_info_get_arg(callable, i);
        GITypeInfo* tinfo = gi_arg_info_get_type_info(ainfo);
        if (gi_type_info_get_tag(tinfo) == GI_TYPE_TAG_ARRAY) {
            unsigned int len_idx = 0;
            if (gi_type_info_get_array_length_index(tinfo, &len_idx) && len_idx < n_args) {
                is_len_arg[len_idx] = true;
                len_for_arg[i] = (int)len_idx;
            }
        }
        gi_base_info_unref(GI_BASE_INFO(tinfo));
        gi_base_info_unref(GI_BASE_INFO(ainfo));
    }

    GIArgument in_gi[32];
    GIArgument out_gi[32];
    GIArgument out_storage[32];
    memset(in_gi, 0, sizeof(in_gi));
    memset(out_gi, 0, sizeof(out_gi));
    memset(out_storage, 0, sizeof(out_storage));

    size_t n_in_gi = 0;
    size_t n_out_gi = 0;
    if (is_method) {
        in_gi[n_in_gi++].v_pointer = instance_ptr;
    }

    GPtrArray* temp_allocs = g_ptr_array_new_with_free_func(g_free);

    /* Map JS input args to GI in_args, handling auto-length args */
    size_t js_idx = 0;
    size_t arg_to_in_slot[32];
    size_t arg_to_out_slot[32];
    memset(arg_to_in_slot, 0, sizeof(arg_to_in_slot));
    memset(arg_to_out_slot, 0, sizeof(arg_to_out_slot));

    for (unsigned int i = 0; i < n_args && i < 30; ++i) {
        GIArgInfo* ainfo = gi_callable_info_get_arg(callable, i);
        GIDirection dir = gi_arg_info_get_direction(ainfo);
        GITypeInfo* tinfo = gi_arg_info_get_type_info(ainfo);

        if (dir == GI_DIRECTION_IN || dir == GI_DIRECTION_INOUT) {
            arg_to_in_slot[i] = n_in_gi;
            if (is_len_arg[i]) {
                in_gi[n_in_gi].v_size = 0;
                n_in_gi++;
            } else {
                const GiBridgeVal* jv = (js_idx < in_count) ? &in_vals[js_idx++] : NULL;
                bridge_val_to_gi_arg(jv, tinfo, &in_gi[n_in_gi], temp_allocs);
                n_in_gi++;
            }
        }
        if (dir == GI_DIRECTION_OUT || dir == GI_DIRECTION_INOUT) {
            arg_to_out_slot[i] = n_out_gi;
            if (dir == GI_DIRECTION_INOUT) {
                out_storage[n_out_gi] = in_gi[arg_to_in_slot[i]];
                in_gi[arg_to_in_slot[i]].v_pointer = &out_storage[n_out_gi];
            }
            out_gi[n_out_gi].v_pointer = &out_storage[n_out_gi];
            n_out_gi++;
        }

        gi_base_info_unref(GI_BASE_INFO(tinfo));
        gi_base_info_unref(GI_BASE_INFO(ainfo));
    }

    /* Second pass: populate array length slots from corresponding JS input values */
    js_idx = 0;
    for (unsigned int i = 0; i < n_args && i < 30; ++i) {
        GIArgInfo* ainfo = gi_callable_info_get_arg(callable, i);
        GIDirection dir = gi_arg_info_get_direction(ainfo);
        if ((dir == GI_DIRECTION_IN || dir == GI_DIRECTION_INOUT) && !is_len_arg[i]) {
            const GiBridgeVal* jv = (js_idx < in_count) ? &in_vals[js_idx++] : NULL;
            if (len_for_arg[i] >= 0 && jv) {
                size_t lslot = arg_to_in_slot[len_for_arg[i]];
                if (jv->tag == GI_BVAL_BYTES || jv->tag == GI_BVAL_STRING) {
                    in_gi[lslot].v_size = jv->len;
                }
            }
        }
        gi_base_info_unref(GI_BASE_INFO(ainfo));
    }

    GIArgument ret_arg;
    memset(&ret_arg, 0, sizeof(ret_arg));
    GError* gerr = NULL;

    gboolean ok = gi_function_info_invoke(
        fn,
        n_in_gi > 0 ? in_gi : NULL, (int)n_in_gi,
        n_out_gi > 0 ? out_gi : NULL, (int)n_out_gi,
        &ret_arg,
        &gerr);

    if (!ok) {
        set_err(out_err, gerr ? gerr->message : "gi_function_info_invoke failed");
        if (gerr) g_error_free(gerr);
        g_ptr_array_free(temp_allocs, TRUE);
        g_free(is_len_arg);
        g_free(len_for_arg);
        gi_base_info_unref(GI_BASE_INFO(fn));
        return false;
    }

    if (out_ret) {
        GITypeInfo* rtype = gi_callable_info_get_return_type(callable);
        GITransfer rtrans = gi_callable_info_get_caller_owns(callable);
        gi_arg_to_bridge_val(&ret_arg, rtype, rtrans, out_ret);
        gi_base_info_unref(GI_BASE_INFO(rtype));
    }

    /* Extract non-length out parameters */
    size_t written_out = 0;
    for (unsigned int i = 0; i < n_args && i < 30; ++i) {
        if (is_len_arg[i]) continue;
        GIArgInfo* ainfo = gi_callable_info_get_arg(callable, i);
        GIDirection dir = gi_arg_info_get_direction(ainfo);
        if ((dir == GI_DIRECTION_OUT || dir == GI_DIRECTION_INOUT) && out_vals && written_out < max_out) {
            GITypeInfo* tinfo = gi_arg_info_get_type_info(ainfo);
            GITransfer tr = gi_arg_info_get_ownership_transfer(ainfo);
            gi_arg_to_bridge_val(&out_storage[arg_to_out_slot[i]], tinfo, tr, &out_vals[written_out++]);
            gi_base_info_unref(GI_BASE_INFO(tinfo));
        }
        gi_base_info_unref(GI_BASE_INFO(ainfo));
    }
    if (out_count) *out_count = written_out;

    g_ptr_array_free(temp_allocs, TRUE);
    g_free(is_len_arg);
    g_free(len_for_arg);
    gi_base_info_unref(GI_BASE_INFO(fn));
    return true;
}

/* ---------------- Struct / Boxed ---------------- */

uint64_t gi_bridge_struct_get_gtype(const char* ns, const char* struct_name) {
    GIBaseInfo* info = gi_repository_find_by_name(get_repo(), ns, struct_name);
    if (!info || !GI_IS_STRUCT_INFO(info)) {
        if (info) gi_base_info_unref(info);
        return G_TYPE_INVALID;
    }
    GType gt = gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(info));
    gi_base_info_unref(info);
    return (uint64_t)gt;
}

void gi_bridge_struct_list_methods(const char* ns, const char* struct_name,
                                   GiBridgeMemberVisitor cb, void* userdata) {
    if (!ns || !struct_name || !cb) return;
    GIBaseInfo* info = gi_repository_find_by_name(get_repo(), ns, struct_name);
    if (!info || !GI_IS_STRUCT_INFO(info)) {
        if (info) gi_base_info_unref(info);
        return;
    }
    GIStructInfo* sinfo = GI_STRUCT_INFO(info);
    unsigned int n = gi_struct_info_get_n_methods(sinfo);
    for (unsigned int i = 0; i < n; ++i) {
        GIFunctionInfo* m = gi_struct_info_get_method(sinfo, i);
        if (!m) continue;
        const char* name = gi_base_info_get_name(GI_BASE_INFO(m));
        GIFunctionInfoFlags f = gi_function_info_get_flags(m);
        cb(name, (f & GI_FUNCTION_IS_METHOD) != 0, (f & GI_FUNCTION_IS_CONSTRUCTOR) != 0, userdata);
        gi_base_info_unref(GI_BASE_INFO(m));
    }
    gi_base_info_unref(info);
}

void* gi_bridge_boxed_copy(uint64_t gtype, void* ptr) {
    if (!ptr || gtype == G_TYPE_INVALID || gtype == G_TYPE_NONE) return ptr;
    if (g_type_is_a((GType)gtype, G_TYPE_BOXED)) {
        return g_boxed_copy((GType)gtype, ptr);
    }
    return ptr;
}

void gi_bridge_boxed_free(uint64_t gtype, void* ptr) {
    if (!ptr || gtype == G_TYPE_INVALID || gtype == G_TYPE_NONE) return;
    if (g_type_is_a((GType)gtype, G_TYPE_BOXED)) {
        g_boxed_free((GType)gtype, ptr);
    }
}

/* ---------------- GObject Helpers ---------------- */

uint64_t gi_bridge_object_get_gtype(const char* ns, const char* obj_name) {
    GIBaseInfo* info = gi_repository_find_by_name(get_repo(), ns, obj_name);
    if (!info) return G_TYPE_INVALID;
    GType gt = G_TYPE_INVALID;
    if (GI_IS_REGISTERED_TYPE_INFO(info)) {
        gt = gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(info));
    }
    gi_base_info_unref(info);
    return (uint64_t)gt;
}

static void visit_object_methods_recursive(GIObjectInfo* oinfo, GHashTable* seen,
                                           GiBridgeMemberVisitor cb, void* userdata) {
    if (!oinfo) return;
    unsigned int n = gi_object_info_get_n_methods(oinfo);
    for (unsigned int i = 0; i < n; ++i) {
        GIFunctionInfo* m = gi_object_info_get_method(oinfo, i);
        if (!m) continue;
        const char* name = gi_base_info_get_name(GI_BASE_INFO(m));
        if (name && !g_hash_table_contains(seen, name)) {
            g_hash_table_add(seen, g_strdup(name));
            GIFunctionInfoFlags f = gi_function_info_get_flags(m);
            cb(name, (f & GI_FUNCTION_IS_METHOD) != 0, (f & GI_FUNCTION_IS_CONSTRUCTOR) != 0, userdata);
        }
        gi_base_info_unref(GI_BASE_INFO(m));
    }
    unsigned int n_ifaces = gi_object_info_get_n_interfaces(oinfo);
    for (unsigned int i = 0; i < n_ifaces; ++i) {
        GIInterfaceInfo* iface = gi_object_info_get_interface(oinfo, i);
        if (!iface) continue;
        unsigned int nm = gi_interface_info_get_n_methods(iface);
        for (unsigned int j = 0; j < nm; ++j) {
            GIFunctionInfo* m = gi_interface_info_get_method(iface, j);
            if (!m) continue;
            const char* name = gi_base_info_get_name(GI_BASE_INFO(m));
            if (name && !g_hash_table_contains(seen, name)) {
                g_hash_table_add(seen, g_strdup(name));
                GIFunctionInfoFlags f = gi_function_info_get_flags(m);
                cb(name, (f & GI_FUNCTION_IS_METHOD) != 0, (f & GI_FUNCTION_IS_CONSTRUCTOR) != 0, userdata);
            }
            gi_base_info_unref(GI_BASE_INFO(m));
        }
        gi_base_info_unref(GI_BASE_INFO(iface));
    }
    GIObjectInfo* parent = gi_object_info_get_parent(oinfo);
    if (parent) {
        visit_object_methods_recursive(parent, seen, cb, userdata);
        gi_base_info_unref(GI_BASE_INFO(parent));
    }
}

void gi_bridge_object_list_methods(const char* ns, const char* obj_name,
                                   GiBridgeMemberVisitor cb, void* userdata) {
    if (!ns || !obj_name || !cb) return;
    GIBaseInfo* info = gi_repository_find_by_name(get_repo(), ns, obj_name);
    if (!info) return;
    if (GI_IS_OBJECT_INFO(info)) {
        GHashTable* seen = g_hash_table_new_full(g_str_hash, g_str_equal, g_free, NULL);
        visit_object_methods_recursive(GI_OBJECT_INFO(info), seen, cb, userdata);
        g_hash_table_destroy(seen);
    } else if (GI_IS_INTERFACE_INFO(info)) {
        GIInterfaceInfo* iface = GI_INTERFACE_INFO(info);
        unsigned int nm = gi_interface_info_get_n_methods(iface);
        for (unsigned int j = 0; j < nm; ++j) {
            GIFunctionInfo* m = gi_interface_info_get_method(iface, j);
            if (!m) continue;
            const char* name = gi_base_info_get_name(GI_BASE_INFO(m));
            GIFunctionInfoFlags f = gi_function_info_get_flags(m);
            cb(name, (f & GI_FUNCTION_IS_METHOD) != 0, (f & GI_FUNCTION_IS_CONSTRUCTOR) != 0, userdata);
            gi_base_info_unref(GI_BASE_INFO(m));
        }
    }
    gi_base_info_unref(info);
}

void gi_bridge_object_list_properties(uint64_t gtype, GiBridgePropVisitor cb, void* userdata) {
    if (!cb || gtype == G_TYPE_INVALID || gtype == G_TYPE_NONE) return;
    if (!G_TYPE_IS_CLASSED((GType)gtype) || !g_type_is_a((GType)gtype, G_TYPE_OBJECT)) return;
    GObjectClass* klass = g_type_class_ref((GType)gtype);
    if (!klass) return;
    guint n_props = 0;
    GParamSpec** specs = g_object_class_list_properties(klass, &n_props);
    for (guint i = 0; i < n_props; ++i) {
        cb(specs[i]->name,
           (specs[i]->flags & G_PARAM_READABLE) != 0,
           (specs[i]->flags & G_PARAM_WRITABLE) != 0,
           userdata);
    }
    g_free(specs);
    g_type_class_unref(klass);
}

bool gi_bridge_find_gtype_info(uint64_t gtype, char** out_ns, char** out_name) {
    GType cur = (GType)gtype;
    while (cur != G_TYPE_INVALID && cur != 0) {
        GIBaseInfo* info = gi_repository_find_by_gtype(get_repo(), cur);
        if (info) {
            if (out_ns) *out_ns = g_strdup(gi_base_info_get_namespace(info));
            if (out_name) *out_name = g_strdup(gi_base_info_get_name(info));
            gi_base_info_unref(info);
            return true;
        }
        /* For non-introspected concrete implementations (e.g., GLocalFile implementing GFile),
           check implemented GInterfaces before climbing up to GObject. */
        guint n_ifaces = 0;
        GType* ifaces = g_type_interfaces(cur, &n_ifaces);
        for (guint i = 0; i < n_ifaces; ++i) {
            GIBaseInfo* iinfo = gi_repository_find_by_gtype(get_repo(), ifaces[i]);
            if (iinfo) {
                if (out_ns) *out_ns = g_strdup(gi_base_info_get_namespace(iinfo));
                if (out_name) *out_name = g_strdup(gi_base_info_get_name(iinfo));
                gi_base_info_unref(iinfo);
                g_free(ifaces);
                return true;
            }
        }
        g_free(ifaces);
        cur = g_type_parent(cur);
    }
    return false;
}

static bool bval_to_gvalue(const GiBridgeVal* v, GType target_type, GValue* out_gv) {
    memset(out_gv, 0, sizeof(*out_gv));
    g_value_init(out_gv, target_type);
    if (target_type == G_TYPE_BOOLEAN) {
        g_value_set_boolean(out_gv, bval_as_i64(v) != 0);
    } else if (target_type == G_TYPE_INT) {
        g_value_set_int(out_gv, (gint)bval_as_i64(v));
    } else if (target_type == G_TYPE_UINT) {
        g_value_set_uint(out_gv, (guint)bval_as_u64(v));
    } else if (target_type == G_TYPE_LONG) {
        g_value_set_long(out_gv, (glong)bval_as_i64(v));
    } else if (target_type == G_TYPE_ULONG) {
        g_value_set_ulong(out_gv, (gulong)bval_as_u64(v));
    } else if (target_type == G_TYPE_INT64) {
        g_value_set_int64(out_gv, bval_as_i64(v));
    } else if (target_type == G_TYPE_UINT64) {
        g_value_set_uint64(out_gv, bval_as_u64(v));
    } else if (target_type == G_TYPE_FLOAT) {
        g_value_set_float(out_gv, (gfloat)bval_as_f64(v));
    } else if (target_type == G_TYPE_DOUBLE) {
        g_value_set_double(out_gv, bval_as_f64(v));
    } else if (target_type == G_TYPE_STRING) {
        g_value_set_string(out_gv, (v && v->tag == GI_BVAL_STRING) ? v->str_val : NULL);
    } else if (g_type_is_a(target_type, G_TYPE_ENUM)) {
        g_value_set_enum(out_gv, (gint)bval_as_i64(v));
    } else if (g_type_is_a(target_type, G_TYPE_FLAGS)) {
        g_value_set_flags(out_gv, (guint)bval_as_u64(v));
    } else if (g_type_is_a(target_type, G_TYPE_OBJECT)) {
        g_value_set_object(out_gv, (v && v->tag == GI_BVAL_GOBJECT) ? v->ptr_val : NULL);
    } else if (target_type == G_TYPE_VARIANT) {
        g_value_set_variant(out_gv, (v && v->ptr_val) ? (GVariant*)v->ptr_val : NULL);
    } else if (g_type_is_a(target_type, G_TYPE_BOXED)) {
        g_value_set_boxed(out_gv, (v && v->ptr_val) ? v->ptr_val : NULL);
    } else if (target_type == G_TYPE_GTYPE) {
        g_value_set_gtype(out_gv, (GType)bval_as_u64(v));
    } else {
        g_value_unset(out_gv);
        return false;
    }
    return true;
}

static void gvalue_to_bval(const GValue* gv, GiBridgeVal* out) {
    memset(out, 0, sizeof(*out));
    if (!gv || !G_IS_VALUE(gv)) {
        out->tag = GI_BVAL_VOID;
        return;
    }
    GType t = G_VALUE_TYPE(gv);
    if (t == G_TYPE_BOOLEAN) {
        out->tag = GI_BVAL_BOOL;
        out->i64_val = g_value_get_boolean(gv) ? 1 : 0;
    } else if (t == G_TYPE_INT) {
        out->tag = GI_BVAL_INT64;
        out->i64_val = g_value_get_int(gv);
    } else if (t == G_TYPE_UINT) {
        out->tag = GI_BVAL_UINT64;
        out->u64_val = g_value_get_uint(gv);
    } else if (t == G_TYPE_LONG) {
        out->tag = GI_BVAL_INT64;
        out->i64_val = g_value_get_long(gv);
    } else if (t == G_TYPE_ULONG) {
        out->tag = GI_BVAL_UINT64;
        out->u64_val = g_value_get_ulong(gv);
    } else if (t == G_TYPE_INT64) {
        out->tag = GI_BVAL_INT64;
        out->i64_val = g_value_get_int64(gv);
    } else if (t == G_TYPE_UINT64) {
        out->tag = GI_BVAL_UINT64;
        out->u64_val = g_value_get_uint64(gv);
    } else if (t == G_TYPE_FLOAT) {
        out->tag = GI_BVAL_DOUBLE;
        out->f64_val = (double)g_value_get_float(gv);
    } else if (t == G_TYPE_DOUBLE) {
        out->tag = GI_BVAL_DOUBLE;
        out->f64_val = g_value_get_double(gv);
    } else if (t == G_TYPE_STRING) {
        const char* s = g_value_get_string(gv);
        if (!s) {
            out->tag = GI_BVAL_NULL;
        } else {
            out->tag = GI_BVAL_STRING;
            out->str_val = g_strdup(s);
            out->len = strlen(out->str_val);
            out->owned = true;
        }
    } else if (g_type_is_a(t, G_TYPE_ENUM)) {
        out->tag = GI_BVAL_INT64;
        out->i64_val = g_value_get_enum(gv);
    } else if (g_type_is_a(t, G_TYPE_FLAGS)) {
        out->tag = GI_BVAL_UINT64;
        out->u64_val = g_value_get_flags(gv);
    } else if (g_type_is_a(t, G_TYPE_OBJECT)) {
        GObject* o = g_value_get_object(gv);
        if (!o) {
            out->tag = GI_BVAL_NULL;
        } else {
            out->tag = GI_BVAL_GOBJECT;
            out->ptr_val = g_object_ref(o);
            out->gtype_val = (uint64_t)G_OBJECT_TYPE(o);
            out->owned = true;
        }
    } else if (t == G_TYPE_VARIANT) {
        GVariant* var = g_value_get_variant(gv);
        if (!var) {
            out->tag = GI_BVAL_NULL;
        } else {
            out->tag = GI_BVAL_BOXED;
            out->ptr_val = g_variant_ref_sink(var);
            out->gtype_val = (uint64_t)G_TYPE_VARIANT;
            out->owned = true;
        }
    } else if (g_type_is_a(t, G_TYPE_BOXED)) {
        void* p = g_value_dup_boxed(gv);
        if (!p) {
            out->tag = GI_BVAL_NULL;
        } else {
            out->tag = GI_BVAL_BOXED;
            out->ptr_val = p;
            out->gtype_val = (uint64_t)t;
            out->owned = true;
        }
    } else if (t == G_TYPE_GTYPE) {
        out->tag = GI_BVAL_GTYPE;
        out->gtype_val = (uint64_t)g_value_get_gtype(gv);
    } else {
        out->tag = GI_BVAL_POINTER;
        out->ptr_val = g_value_peek_pointer(gv);
    }
}

void* gi_bridge_gobject_new(uint64_t gtype,
                            const char* const* prop_names,
                            const GiBridgeVal* prop_vals,
                            size_t n_props,
                            char** out_err) {
    GType gt = (GType)gtype;
    if (!g_type_is_a(gt, G_TYPE_OBJECT)) {
        set_err(out_err, "gtype is not a GObject subtype");
        return NULL;
    }
    GObjectClass* klass = g_type_class_ref(gt);
    if (!klass) {
        set_err(out_err, "failed to ref GObjectClass");
        return NULL;
    }

    const char** canon_names = g_new0(const char*, n_props + 1);
    char** owned_names = g_new0(char*, n_props + 1);
    GValue* gvals = g_new0(GValue, n_props + 1);
    guint valid_count = 0;

    for (size_t i = 0; i < n_props; ++i) {
        char* cname = canonicalize_prop_name(prop_names[i]);
        GParamSpec* pspec = g_object_class_find_property(klass, cname);
        if (!pspec) {
            g_free(cname);
            continue;
        }
        if (bval_to_gvalue(&prop_vals[i], pspec->value_type, &gvals[valid_count])) {
            owned_names[valid_count] = cname;
            canon_names[valid_count] = cname;
            valid_count++;
        } else {
            g_free(cname);
        }
    }

    GObject* obj = g_object_new_with_properties(gt, valid_count, canon_names, gvals);
    for (guint i = 0; i < valid_count; ++i) {
        g_value_unset(&gvals[i]);
        g_free(owned_names[i]);
    }
    g_free(gvals);
    g_free(owned_names);
    g_free(canon_names);
    g_type_class_unref(klass);

    if (!obj) {
        set_err(out_err, "g_object_new_with_properties returned NULL");
        return NULL;
    }
    if (g_object_is_floating(obj)) {
        g_object_ref_sink(obj);
    }
    return obj;
}

void gi_bridge_gobject_ref(void* obj) {
    if (obj) g_object_ref(obj);
}

void gi_bridge_gobject_ref_sink(void* obj) {
    if (obj) g_object_ref_sink(obj);
}

void gi_bridge_gobject_unref(void* obj) {
    if (obj) g_object_unref(obj);
}

uint32_t gi_bridge_gobject_ref_count(void* obj) {
    if (!obj || !G_IS_OBJECT(obj)) return 0;
    return g_atomic_int_get(&((GObject*)obj)->ref_count);
}

uint64_t gi_bridge_gobject_get_type(void* obj) {
    if (!obj || !G_IS_OBJECT(obj)) return G_TYPE_INVALID;
    return (uint64_t)G_OBJECT_TYPE(obj);
}

const char* gi_bridge_gtype_name(uint64_t gtype) {
    return g_type_name((GType)gtype);
}

bool gi_bridge_gtype_is_a(uint64_t gtype, uint64_t is_a) {
    return g_type_is_a((GType)gtype, (GType)is_a);
}

uint64_t gi_bridge_gtype_none(void) { return (uint64_t)G_TYPE_NONE; }
uint64_t gi_bridge_gtype_boolean(void) { return (uint64_t)G_TYPE_BOOLEAN; }
uint64_t gi_bridge_gtype_int(void) { return (uint64_t)G_TYPE_INT; }
uint64_t gi_bridge_gtype_uint(void) { return (uint64_t)G_TYPE_UINT; }
uint64_t gi_bridge_gtype_int64(void) { return (uint64_t)G_TYPE_INT64; }
uint64_t gi_bridge_gtype_double(void) { return (uint64_t)G_TYPE_DOUBLE; }
uint64_t gi_bridge_gtype_string(void) { return (uint64_t)G_TYPE_STRING; }
uint64_t gi_bridge_gtype_object(void) { return (uint64_t)G_TYPE_OBJECT; }
uint64_t gi_bridge_gtype_variant(void) { return (uint64_t)G_TYPE_VARIANT; }

bool gi_bridge_gobject_get_property(void* obj, const char* prop_name,
                                    GiBridgeVal* out_val, char** out_err) {
    if (!obj || !G_IS_OBJECT(obj) || !prop_name || !out_val) {
        set_err(out_err, "invalid GObject or property name");
        return false;
    }
    char* cname = canonicalize_prop_name(prop_name);
    GParamSpec* pspec = g_object_class_find_property(G_OBJECT_GET_CLASS(obj), cname);
    if (!pspec) {
        char* msg = g_strdup_printf("GObject property not found: %s", cname);
        set_err(out_err, msg);
        g_free(msg);
        g_free(cname);
        return false;
    }
    GValue gv = G_VALUE_INIT;
    g_value_init(&gv, pspec->value_type);
    g_object_get_property(G_OBJECT(obj), pspec->name, &gv);
    gvalue_to_bval(&gv, out_val);
    g_value_unset(&gv);
    g_free(cname);
    return true;
}

bool gi_bridge_gobject_set_property(void* obj, const char* prop_name,
                                    const GiBridgeVal* val, char** out_err) {
    if (!obj || !G_IS_OBJECT(obj) || !prop_name || !val) {
        set_err(out_err, "invalid GObject or property value");
        return false;
    }
    char* cname = canonicalize_prop_name(prop_name);
    GParamSpec* pspec = g_object_class_find_property(G_OBJECT_GET_CLASS(obj), cname);
    if (!pspec) {
        char* msg = g_strdup_printf("GObject property not found: %s", cname);
        set_err(out_err, msg);
        g_free(msg);
        g_free(cname);
        return false;
    }
    GValue gv = G_VALUE_INIT;
    if (!bval_to_gvalue(val, pspec->value_type, &gv)) {
        char* msg = g_strdup_printf("Cannot convert JS value to GType %s for property %s",
                                    g_type_name(pspec->value_type), pspec->name);
        set_err(out_err, msg);
        g_free(msg);
        g_free(cname);
        return false;
    }
    g_object_set_property(G_OBJECT(obj), pspec->name, &gv);
    g_value_unset(&gv);
    g_free(cname);
    return true;
}

void gi_bridge_gobject_notify(void* obj, const char* prop_name) {
    if (!obj || !G_IS_OBJECT(obj) || !prop_name) return;
    char* cname = canonicalize_prop_name(prop_name);
    g_object_notify(G_OBJECT(obj), cname);
    g_free(cname);
}

/* ---------------- Signals ---------------- */

typedef struct {
    GClosure base;
    GiBridgeSignalFn cb;
    void* userdata;
    GiBridgeDestroyFn destroy_cb;
} BridgeSignalClosure;

static void bridge_signal_marshal(GClosure* closure,
                                  GValue* return_value,
                                  guint n_param_values,
                                  const GValue* param_values,
                                  gpointer invocation_hint,
                                  gpointer marshal_data) {
    BridgeSignalClosure* bc = (BridgeSignalClosure*)closure;
    if (!bc->cb) return;

    GiBridgeVal params[16];
    guint n = n_param_values < 16 ? n_param_values : 16;
    for (guint i = 0; i < n; ++i) {
        gvalue_to_bval(&param_values[i], &params[i]);
    }

    GiBridgeVal ret;
    memset(&ret, 0, sizeof(ret));
    bc->cb(bc->userdata, params, n, &ret);

    if (return_value && G_IS_VALUE(return_value) && ret.tag != GI_BVAL_VOID) {
        GValue tmp = G_VALUE_INIT;
        if (bval_to_gvalue(&ret, G_VALUE_TYPE(return_value), &tmp)) {
            g_value_copy(&tmp, return_value);
            g_value_unset(&tmp);
        }
    }

    gi_bridge_val_clear(&ret);
    for (guint i = 0; i < n; ++i) {
        gi_bridge_val_clear(&params[i]);
    }
}

static void bridge_signal_invalidate(gpointer data, GClosure* closure) {
    BridgeSignalClosure* bc = (BridgeSignalClosure*)closure;
    if (bc->destroy_cb && bc->userdata) {
        bc->destroy_cb(bc->userdata);
        bc->userdata = NULL;
    }
    bc->cb = NULL;
}

uint64_t gi_bridge_signal_connect(void* obj, const char* detailed_signal,
                                  bool after, GiBridgeSignalFn cb,
                                  void* userdata, GiBridgeDestroyFn destroy_cb,
                                  char** out_err) {
    if (!obj || !G_IS_OBJECT(obj) || !detailed_signal || !cb) {
        set_err(out_err, "invalid arguments to signal_connect");
        return 0;
    }
    guint sig_id = 0;
    GQuark detail = 0;
    if (!g_signal_parse_name(detailed_signal, G_OBJECT_TYPE(obj), &sig_id, &detail, TRUE)) {
        char* msg = g_strdup_printf("Invalid signal name '%s' for type %s",
                                    detailed_signal, G_OBJECT_TYPE_NAME(obj));
        set_err(out_err, msg);
        g_free(msg);
        return 0;
    }

    GClosure* closure = g_closure_new_simple(sizeof(BridgeSignalClosure), NULL);
    BridgeSignalClosure* bc = (BridgeSignalClosure*)closure;
    bc->cb = cb;
    bc->userdata = userdata;
    bc->destroy_cb = destroy_cb;
    g_closure_set_marshal(closure, bridge_signal_marshal);
    g_closure_add_invalidate_notifier(closure, NULL, bridge_signal_invalidate);

    gulong id = g_signal_connect_closure_by_id(obj, sig_id, detail, closure, after ? TRUE : FALSE);
    return (uint64_t)id;
}

void gi_bridge_signal_disconnect(void* obj, uint64_t handler_id) {
    if (obj && G_IS_OBJECT(obj) && handler_id != 0) {
        if (g_signal_handler_is_connected(obj, (gulong)handler_id)) {
            g_signal_handler_disconnect(obj, (gulong)handler_id);
        }
    }
}

void gi_bridge_signal_block(void* obj, uint64_t handler_id) {
    if (obj && G_IS_OBJECT(obj) && handler_id != 0) {
        g_signal_handler_block(obj, (gulong)handler_id);
    }
}

void gi_bridge_signal_unblock(void* obj, uint64_t handler_id) {
    if (obj && G_IS_OBJECT(obj) && handler_id != 0) {
        g_signal_handler_unblock(obj, (gulong)handler_id);
    }
}

bool gi_bridge_signal_emit(void* obj, const char* detailed_signal,
                           const GiBridgeVal* args, size_t n_args,
                           GiBridgeVal* out_ret, char** out_err) {
    if (out_ret) memset(out_ret, 0, sizeof(*out_ret));
    if (!obj || !G_IS_OBJECT(obj) || !detailed_signal) {
        set_err(out_err, "invalid arguments to signal_emit");
        return false;
    }
    guint sig_id = 0;
    GQuark detail = 0;
    if (!g_signal_parse_name(detailed_signal, G_OBJECT_TYPE(obj), &sig_id, &detail, TRUE)) {
        char* msg = g_strdup_printf("Signal not found: %s on %s",
                                    detailed_signal, G_OBJECT_TYPE_NAME(obj));
        set_err(out_err, msg);
        g_free(msg);
        return false;
    }
    GSignalQuery query;
    g_signal_query(sig_id, &query);

    GValue params[17];
    memset(params, 0, sizeof(params));
    g_value_init(&params[0], G_OBJECT_TYPE(obj));
    g_value_set_object(&params[0], obj);

    guint n_expected = query.n_params < 16 ? query.n_params : 16;
    for (guint i = 0; i < n_expected; ++i) {
        GType ptype = query.param_types[i] & ~G_SIGNAL_TYPE_STATIC_SCOPE;
        if (i < n_args) {
            if (!bval_to_gvalue(&args[i], ptype, &params[i + 1])) {
                g_value_init(&params[i + 1], ptype);
            }
        } else {
            g_value_init(&params[i + 1], ptype);
        }
    }

    GValue ret_gv = G_VALUE_INIT;
    GType rtype = query.return_type & ~G_SIGNAL_TYPE_STATIC_SCOPE;
    bool has_ret = (rtype != G_TYPE_NONE && rtype != G_TYPE_INVALID);
    if (has_ret) {
        g_value_init(&ret_gv, rtype);
    }

    g_signal_emitv(params, sig_id, detail, has_ret ? &ret_gv : NULL);

    if (has_ret && out_ret) {
        gvalue_to_bval(&ret_gv, out_ret);
    }
    if (has_ret) g_value_unset(&ret_gv);
    for (guint i = 0; i <= n_expected; ++i) {
        g_value_unset(&params[i]);
    }
    return true;
}

/* ---------------- Dynamic GObject Subclassing (GObject.registerClass) ---------------- */

typedef struct {
    char* name;
    char* nick;
    char* blurb;
    GType value_gtype;
    GParamFlags flags;
    int64_t min_i64, max_i64, default_i64;
    double min_f64, max_f64, default_f64;
    bool default_bool;
    char* default_str;
} StoredPropSpec;

typedef struct {
    char* name;
    GType return_gtype;
    GType* param_gtypes;
    guint n_params;
} StoredSignalSpec;

typedef struct {
    StoredPropSpec* props;
    size_t n_props;
    StoredSignalSpec* signals;
    size_t n_signals;
} DynamicTypeData;

static GQuark dyn_props_quark(void) {
    static GQuark q = 0;
    if (!q) q = g_quark_from_static_string("gjs-v8-dyn-props");
    return q;
}

static void free_gvalue_boxed(gpointer ptr) {
    GValue* v = (GValue*)ptr;
    if (v) {
        g_value_unset(v);
        g_free(v);
    }
}

static GHashTable* get_or_create_prop_table(GObject* obj) {
    GHashTable* tbl = g_object_get_qdata(obj, dyn_props_quark());
    if (!tbl) {
        tbl = g_hash_table_new_full(g_direct_hash, g_direct_equal, NULL, free_gvalue_boxed);
        g_object_set_qdata_full(obj, dyn_props_quark(), tbl, (GDestroyNotify)g_hash_table_destroy);
    }
    return tbl;
}

static void dyn_get_property(GObject* obj, guint prop_id, GValue* value, GParamSpec* pspec) {
    GHashTable* tbl = get_or_create_prop_table(obj);
    GValue* stored = g_hash_table_lookup(tbl, GUINT_TO_POINTER(prop_id));
    if (stored) {
        g_value_copy(stored, value);
    } else {
        g_param_value_set_default(pspec, value);
    }
}

static void dyn_set_property(GObject* obj, guint prop_id, const GValue* value, GParamSpec* pspec) {
    GHashTable* tbl = get_or_create_prop_table(obj);
    GValue* copy = g_new0(GValue, 1);
    g_value_init(copy, pspec->value_type);
    g_value_copy(value, copy);
    g_hash_table_replace(tbl, GUINT_TO_POINTER(prop_id), copy);
}

static void dyn_class_init(gpointer g_class, gpointer class_data) {
    GObjectClass* obj_class = G_OBJECT_CLASS(g_class);
    DynamicTypeData* data = (DynamicTypeData*)class_data;
    obj_class->get_property = dyn_get_property;
    obj_class->set_property = dyn_set_property;

    for (size_t i = 0; i < data->n_props; ++i) {
        StoredPropSpec* sp = &data->props[i];
        GParamSpec* ps = NULL;
        if (sp->value_gtype == G_TYPE_INT) {
            ps = g_param_spec_int(sp->name, sp->nick, sp->blurb,
                                  (gint)sp->min_i64, (gint)sp->max_i64, (gint)sp->default_i64,
                                  sp->flags);
        } else if (sp->value_gtype == G_TYPE_UINT) {
            ps = g_param_spec_uint(sp->name, sp->nick, sp->blurb,
                                   (guint)sp->min_i64, (guint)sp->max_i64, (guint)sp->default_i64,
                                   sp->flags);
        } else if (sp->value_gtype == G_TYPE_BOOLEAN) {
            ps = g_param_spec_boolean(sp->name, sp->nick, sp->blurb,
                                      sp->default_bool ? TRUE : FALSE, sp->flags);
        } else if (sp->value_gtype == G_TYPE_DOUBLE) {
            ps = g_param_spec_double(sp->name, sp->nick, sp->blurb,
                                     sp->min_f64, sp->max_f64, sp->default_f64, sp->flags);
        } else if (sp->value_gtype == G_TYPE_STRING) {
            ps = g_param_spec_string(sp->name, sp->nick, sp->blurb,
                                     sp->default_str, sp->flags);
        } else if (g_type_is_a(sp->value_gtype, G_TYPE_OBJECT)) {
            ps = g_param_spec_object(sp->name, sp->nick, sp->blurb,
                                     sp->value_gtype, sp->flags);
        }
        if (ps) {
            g_object_class_install_property(obj_class, (guint)(i + 1), ps);
        }
    }

    GType this_type = G_TYPE_FROM_CLASS(g_class);
    for (size_t i = 0; i < data->n_signals; ++i) {
        StoredSignalSpec* ss = &data->signals[i];
        g_signal_newv(ss->name,
                      this_type,
                      G_SIGNAL_RUN_FIRST,
                      NULL, NULL, NULL, NULL,
                      ss->return_gtype,
                      ss->n_params,
                      ss->n_params > 0 ? ss->param_gtypes : NULL);
    }
}

uint64_t gi_bridge_register_gtype(const char* type_name,
                                  uint64_t parent_gtype,
                                  const GiBridgePropDef* props,
                                  size_t n_props,
                                  const GiBridgeSignalDef* signals,
                                  size_t n_signals,
                                  char** out_err) {
    if (!type_name || !type_name[0]) {
        set_err(out_err, "GTypeName cannot be empty");
        return G_TYPE_INVALID;
    }
    GType existing = g_type_from_name(type_name);
    if (existing != G_TYPE_INVALID) {
        return (uint64_t)existing;
    }

    GType parent = (parent_gtype != 0 && parent_gtype != G_TYPE_INVALID)
        ? (GType)parent_gtype
        : G_TYPE_OBJECT;

    GTypeQuery q;
    g_type_query(parent, &q);
    if (q.type == 0) {
        set_err(out_err, "invalid parent GType");
        return G_TYPE_INVALID;
    }

    DynamicTypeData* data = g_new0(DynamicTypeData, 1);
    data->n_props = n_props;
    if (n_props > 0) {
        data->props = g_new0(StoredPropSpec, n_props);
        for (size_t i = 0; i < n_props; ++i) {
            data->props[i].name = canonicalize_prop_name(props[i].name);
            data->props[i].nick = g_strdup(props[i].nick ? props[i].nick : data->props[i].name);
            data->props[i].blurb = g_strdup(props[i].blurb ? props[i].blurb : "");
            data->props[i].value_gtype = (GType)props[i].value_gtype;
            data->props[i].flags = (GParamFlags)props[i].flags;
            data->props[i].min_i64 = props[i].min_i64;
            data->props[i].max_i64 = props[i].max_i64;
            data->props[i].default_i64 = props[i].default_i64;
            data->props[i].min_f64 = props[i].min_f64;
            data->props[i].max_f64 = props[i].max_f64;
            data->props[i].default_f64 = props[i].default_f64;
            data->props[i].default_bool = props[i].default_bool;
            data->props[i].default_str = props[i].default_str ? g_strdup(props[i].default_str) : NULL;
        }
    }
    data->n_signals = n_signals;
    if (n_signals > 0) {
        data->signals = g_new0(StoredSignalSpec, n_signals);
        for (size_t i = 0; i < n_signals; ++i) {
            data->signals[i].name = canonicalize_prop_name(signals[i].name);
            data->signals[i].return_gtype = (signals[i].return_gtype != 0)
                ? (GType)signals[i].return_gtype
                : G_TYPE_NONE;
            data->signals[i].n_params = signals[i].n_params;
            if (signals[i].n_params > 0) {
                data->signals[i].param_gtypes = g_new0(GType, signals[i].n_params);
                for (uint32_t j = 0; j < signals[i].n_params; ++j) {
                    data->signals[i].param_gtypes[j] = (GType)signals[i].param_gtypes[j];
                }
            }
        }
    }

    GTypeInfo tinfo;
    memset(&tinfo, 0, sizeof(tinfo));
    tinfo.class_size = (guint16)q.class_size;
    tinfo.class_init = dyn_class_init;
    tinfo.class_data = data;
    tinfo.instance_size = (guint16)q.instance_size;

    GType registered = g_type_register_static(parent, type_name, &tinfo, 0);
    if (registered == G_TYPE_INVALID) {
        set_err(out_err, "g_type_register_static failed");
        return G_TYPE_INVALID;
    }
    return (uint64_t)registered;
}

/* ---------------- GLib Timers / Idle ---------------- */

typedef struct {
    GiBridgeSourceFn cb;
    void* userdata;
    GiBridgeDestroyFn destroy_cb;
} BridgeSourceData;

static gboolean bridge_source_trampoline(gpointer data) {
    BridgeSourceData* sd = (BridgeSourceData*)data;
    if (!sd || !sd->cb) return G_SOURCE_REMOVE;
    return sd->cb(sd->userdata) ? G_SOURCE_CONTINUE : G_SOURCE_REMOVE;
}

static void bridge_source_destroy(gpointer data) {
    BridgeSourceData* sd = (BridgeSourceData*)data;
    if (!sd) return;
    if (sd->destroy_cb && sd->userdata) {
        sd->destroy_cb(sd->userdata);
    }
    g_free(sd);
}

uint32_t gi_bridge_timeout_add(int32_t priority, uint32_t interval_ms,
                               GiBridgeSourceFn cb, void* userdata,
                               GiBridgeDestroyFn destroy_cb) {
    BridgeSourceData* sd = g_new0(BridgeSourceData, 1);
    sd->cb = cb;
    sd->userdata = userdata;
    sd->destroy_cb = destroy_cb;
    return g_timeout_add_full(priority, interval_ms, bridge_source_trampoline, sd, bridge_source_destroy);
}

uint32_t gi_bridge_timeout_add_seconds(int32_t priority, uint32_t interval_sec,
                                       GiBridgeSourceFn cb, void* userdata,
                                       GiBridgeDestroyFn destroy_cb) {
    BridgeSourceData* sd = g_new0(BridgeSourceData, 1);
    sd->cb = cb;
    sd->userdata = userdata;
    sd->destroy_cb = destroy_cb;
    return g_timeout_add_seconds_full(priority, interval_sec, bridge_source_trampoline, sd, bridge_source_destroy);
}

uint32_t gi_bridge_idle_add(int32_t priority, GiBridgeSourceFn cb,
                            void* userdata, GiBridgeDestroyFn destroy_cb) {
    BridgeSourceData* sd = g_new0(BridgeSourceData, 1);
    sd->cb = cb;
    sd->userdata = userdata;
    sd->destroy_cb = destroy_cb;
    return g_idle_add_full(priority, bridge_source_trampoline, sd, bridge_source_destroy);
}

bool gi_bridge_source_remove(uint32_t source_id) {
    return g_source_remove(source_id) != FALSE;
}

bool gi_bridge_main_context_iteration(bool may_block) {
    return g_main_context_iteration(NULL, may_block ? TRUE : FALSE) != FALSE;
}
