#define _GNU_SOURCE
#include "gi_bridge.h"

#include <ctype.h>
#include <dlfcn.h>
#include <math.h>
#include <stdio.h>
#include <gio/gio.h>
#include <girepository/girepository.h>
#include <girepository/girffi.h>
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

static inline void warn_unsafe_i64(int64_t val) {
    if (G_UNLIKELY(val < -9007199254740991LL || val > 9007199254740991LL)) {
        g_log("Gjs", G_LOG_LEVEL_WARNING,
              "Value %" G_GINT64_FORMAT " cannot be safely stored in a JS Number and may be rounded",
              val);
    }
}

static inline void warn_unsafe_u64(uint64_t val) {
    if (G_UNLIKELY(val > 9007199254740991ULL)) {
        g_log("Gjs", G_LOG_LEVEL_WARNING,
              "Value %" G_GUINT64_FORMAT " cannot be safely stored in a JS Number and may be rounded",
              val);
    }
}

char* gi_bridge_strdup(const char* s) {
    return s ? g_strdup(s) : NULL;
}

char* gi_bridge_filename_from_uri(const char* uri, char** out_err) {
    if (!uri) {
        set_err(out_err, "URI is null");
        return NULL;
    }
    GError* gerr = NULL;
    char* path = g_filename_from_uri(uri, NULL, &gerr);
    if (!path) {
        set_err(out_err, gerr ? gerr->message : "g_filename_from_uri failed");
        if (gerr) g_error_free(gerr);
        return NULL;
    }
    return path;
}

void gi_bridge_free_str(char* s) {
    g_free(s);
}

void gi_bridge_gerror_clear(GiBridgeGError* err) {
    if (!err) return;
    if (err->message) {
        g_free(err->message);
        err->message = NULL;
    }
    err->domain = 0;
    err->code = 0;
}

uint32_t gi_bridge_quark_from_string(const char* s) {
    return s ? (uint32_t)g_quark_from_string(s) : 0;
}

const char* gi_bridge_quark_to_string(uint32_t q) {
    return g_quark_to_string((GQuark)q);
}

void* gi_bridge_gerror_new(uint32_t domain, int32_t code, const char* message) {
    return g_error_new_literal((GQuark)domain, (gint)code, message ? message : "");
}

void gi_bridge_val_clear(GiBridgeVal* v) {
    if (!v) return;
    if (v->tag == GI_BVAL_BOXED && v->str_val) {
        g_free(v->str_val);
        v->str_val = NULL;
    }
    if (v->owned) {
        if ((v->tag == GI_BVAL_STRING || v->tag == GI_BVAL_GERROR) && v->str_val) {
            g_free(v->str_val);
        } else if (v->tag == GI_BVAL_GOBJECT && v->ptr_val) {
            g_object_unref(v->ptr_val);
        } else if (v->tag == GI_BVAL_PSPEC && v->ptr_val) {
            g_param_spec_unref((GParamSpec*)v->ptr_val);
        } else if (v->tag == GI_BVAL_BOXED && v->ptr_val) {
            GType gt = (GType)v->gtype_val;
            if (gt == G_TYPE_VARIANT) {
                g_variant_unref((GVariant*)v->ptr_val);
            } else if (gt == G_TYPE_VALUE) {
                GValue* gv = (GValue*)v->ptr_val;
                if (G_IS_VALUE(gv)) g_value_unset(gv);
                g_free(gv);
            } else if (gt != G_TYPE_INVALID && gt != G_TYPE_NONE && g_type_is_a(gt, G_TYPE_BOXED)) {
                g_boxed_free(gt, v->ptr_val);
            }
        } else if (v->tag == GI_BVAL_STRV && v->ptr_val) {
            g_strfreev((char**)v->ptr_val);
        } else if (v->tag == GI_BVAL_BYTES && v->ptr_val) {
            g_free(v->ptr_val);
        } else if (v->tag == GI_BVAL_LIST && v->ptr_val) {
            GiBridgeVal* items = (GiBridgeVal*)v->ptr_val;
            for (size_t i = 0; i < v->len; ++i) {
                gi_bridge_val_clear(&items[i]);
            }
            g_free(items);
        } else if (v->tag == GI_BVAL_HASH && v->ptr_val) {
            GiBridgeVal* pairs = (GiBridgeVal*)v->ptr_val;
            for (size_t i = 0; i < v->len * 2; ++i) {
                gi_bridge_val_clear(&pairs[i]);
            }
            g_free(pairs);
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

static void gvalue_to_bval_ex(const GValue* gv, GiBridgeVal* out, bool borrowed);

static void gi_arg_to_bridge_val(const GIArgument* arg, GITypeInfo* tinfo,
                                 GITransfer transfer, GiBridgeVal* out) {
    memset(out, 0, sizeof(*out));
    GITypeTag tag = gi_type_info_get_tag(tinfo);
    switch (tag) {
        case GI_TYPE_TAG_VOID:
            if (gi_type_info_is_pointer(tinfo)) {
                if (!arg->v_pointer) {
                    out->tag = GI_BVAL_NULL;
                } else {
                    out->tag = GI_BVAL_POINTER;
                    out->ptr_val = arg->v_pointer;
                }
            } else {
                out->tag = GI_BVAL_VOID;
            }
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
            warn_unsafe_i64(arg->v_int64);
            out->tag = GI_BVAL_INT64;
            out->i64_val = arg->v_int64;
            break;
        case GI_TYPE_TAG_UINT64:
            warn_unsafe_u64(arg->v_uint64);
            out->tag = GI_BVAL_UINT64;
            out->u64_val = arg->v_uint64;
            break;
        case GI_TYPE_TAG_FLOAT: {
            double d = (double)arg->v_float;
            out->tag = GI_BVAL_DOUBLE;
            out->f64_val = isnan(d) ? NAN : d;
            break;
        }
        case GI_TYPE_TAG_DOUBLE: {
            double d = arg->v_double;
            out->tag = GI_BVAL_DOUBLE;
            out->f64_val = isnan(d) ? NAN : d;
            break;
        }
        case GI_TYPE_TAG_GTYPE:
            out->tag = GI_BVAL_GTYPE;
            out->gtype_val = (uint64_t)arg->v_size;
            break;
        case GI_TYPE_TAG_UNICHAR: {
            char ubuf[8];
            int ulen = arg->v_uint32 ? g_unichar_to_utf8(arg->v_uint32, ubuf) : 0;
            ubuf[ulen] = '\0';
            out->tag = GI_BVAL_STRING;
            out->str_val = g_strdup(ubuf);
            out->len = (size_t)ulen;
            out->owned = true;
            break;
        }
        case GI_TYPE_TAG_ERROR: {
            GError* ge = (GError*)arg->v_pointer;
            if (!ge) {
                out->tag = GI_BVAL_NULL;
            } else {
                out->tag = GI_BVAL_GERROR;
                out->u64_val = ((uint64_t)ge->domain << 32) | (uint64_t)(uint32_t)ge->code;
                out->str_val = g_strdup(ge->message ? ge->message : "");
                out->len = strlen(out->str_val);
                out->owned = true;
                if (transfer == GI_TRANSFER_EVERYTHING) {
                    g_error_free(ge);
                }
            }
            break;
        }
        case GI_TYPE_TAG_UTF8:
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
        case GI_TYPE_TAG_FILENAME:
            if (!arg->v_string) {
                out->tag = GI_BVAL_NULL;
            } else {
                char* utf8 = g_filename_to_utf8(arg->v_string, -1, NULL, NULL, NULL);
                if (transfer == GI_TRANSFER_EVERYTHING) {
                    g_free(arg->v_string);
                }
                if (utf8) {
                    out->tag = GI_BVAL_STRING;
                    out->str_val = utf8;
                    out->len = strlen(utf8);
                    out->owned = true;
                } else {
                    out->tag = GI_BVAL_NULL;
                }
            }
            break;
        case GI_TYPE_TAG_INTERFACE: {
            GIBaseInfo* iface = gi_type_info_get_interface(tinfo);
            if (!iface) {
                out->tag = GI_BVAL_NULL;
                break;
            }
            if (GI_IS_FLAGS_INFO(iface)) {
                uint32_t mask = 0;
                unsigned int nv = gi_enum_info_get_n_values(GI_ENUM_INFO(iface));
                for (unsigned int vi = 0; vi < nv; ++vi) {
                    GIValueInfo* val_i = gi_enum_info_get_value(GI_ENUM_INFO(iface), vi);
                    if (val_i) {
                        mask |= (uint32_t)gi_value_info_get_value(val_i);
                        gi_base_info_unref(GI_BASE_INFO(val_i));
                    }
                }
                out->tag = GI_BVAL_UINT64;
                out->u64_val = mask ? ((uint32_t)arg->v_uint & mask) : (uint32_t)arg->v_uint;
            } else if (GI_IS_ENUM_INFO(iface)) {
                out->tag = GI_BVAL_INT64;
                out->i64_val = arg->v_int;
            } else if (GI_IS_OBJECT_INFO(iface) || GI_IS_INTERFACE_INFO(iface)) {
                if (!arg->v_pointer) {
                    out->tag = GI_BVAL_NULL;
                } else if (G_IS_PARAM_SPEC(arg->v_pointer)) {
                    out->tag = GI_BVAL_PSPEC;
                    out->ptr_val = (transfer == GI_TRANSFER_EVERYTHING)
                        ? arg->v_pointer
                        : g_param_spec_ref_sink((GParamSpec*)arg->v_pointer);
                    out->owned = true;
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
                    if (gt == G_TYPE_VALUE) {
                        gvalue_to_bval_ex((const GValue*)arg->v_pointer, out, false);
                        if (transfer == GI_TRANSFER_EVERYTHING) {
                            GValue* gv = (GValue*)arg->v_pointer;
                            if (G_IS_VALUE(gv)) g_value_unset(gv);
                            g_free(gv);
                        }
                        gi_base_info_unref(iface);
                        break;
                    }
                    const char* ins = gi_base_info_get_namespace(iface);
                    const char* iname = gi_base_info_get_name(iface);
                    bool is_variant = (gt == G_TYPE_VARIANT) ||
                                      (ins && iname && strcmp(ins, "GLib") == 0 && strcmp(iname, "Variant") == 0);
                    out->tag = GI_BVAL_BOXED;
                    if (ins && iname) {
                        out->str_val = g_strdup_printf("%s.%s", ins, iname);
                    }
                    if (is_variant) {
                        out->gtype_val = (uint64_t)G_TYPE_VARIANT;
                        if (transfer == GI_TRANSFER_NOTHING || g_variant_is_floating((GVariant*)arg->v_pointer)) {
                            out->ptr_val = g_variant_ref_sink((GVariant*)arg->v_pointer);
                        } else {
                            out->ptr_val = arg->v_pointer;
                        }
                        out->owned = true;
                    } else if (gt != G_TYPE_NONE && gt != G_TYPE_INVALID && g_type_is_a(gt, G_TYPE_BOXED)) {
                        out->gtype_val = (uint64_t)gt;
                        if (transfer == GI_TRANSFER_NOTHING) {
                            out->ptr_val = g_boxed_copy(gt, arg->v_pointer);
                        } else {
                            out->ptr_val = arg->v_pointer;
                        }
                        out->owned = true;
                    } else {
                        out->gtype_val = (gt == G_TYPE_NONE) ? G_TYPE_INVALID : (uint64_t)gt;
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

uint32_t gi_bridge_enum_error_quark(const char* ns, const char* name) {
    if (!ns || !name) return 0;
    GIBaseInfo* info = gi_repository_find_by_name(get_repo(), ns, name);
    if (!info || !GI_IS_ENUM_INFO(info)) {
        if (info) gi_base_info_unref(info);
        return 0;
    }
    const char* domain = gi_enum_info_get_error_domain(GI_ENUM_INFO(info));
    uint32_t q = domain ? (uint32_t)g_quark_from_string(domain) : 0;
    gi_base_info_unref(info);
    return q;
}

/* ---------------- Async Ready Callback Bridge ---------------- */

typedef struct {
    GiBridgeAsyncReadyFn cb;
    void* userdata;
    GiBridgeDestroyFn destroy_cb;
} BridgeAsyncReadyData;

static void bridge_async_ready_trampoline(GObject* source_object,
                                          GAsyncResult* res,
                                          gpointer user_data) {
    BridgeAsyncReadyData* ad = (BridgeAsyncReadyData*)user_data;
    if (!ad) return;
    if (ad->cb) {
        ad->cb(ad->userdata, source_object, res);
    }
    if (ad->destroy_cb && ad->userdata) {
        ad->destroy_cb(ad->userdata);
        ad->userdata = NULL;
    }
    g_free(ad);
}

void* gi_bridge_make_async_cb(GiBridgeAsyncReadyFn cb,
                              void* userdata,
                              GiBridgeDestroyFn destroy_cb) {
    BridgeAsyncReadyData* ad = g_new0(BridgeAsyncReadyData, 1);
    ad->cb = cb;
    ad->userdata = userdata;
    ad->destroy_cb = destroy_cb;
    return ad;
}

void gi_bridge_free_async_cb(void* async_cb) {
    BridgeAsyncReadyData* ad = (BridgeAsyncReadyData*)async_cb;
    if (!ad) return;
    if (ad->destroy_cb && ad->userdata) {
        ad->destroy_cb(ad->userdata);
        ad->userdata = NULL;
    }
    g_free(ad);
}

/* ---------------- Generic GI Callback + GDestroyNotify Scopes ---------------- */

typedef enum GiIfaceKind {
    GI_IFACE_NONE = 0,
    GI_IFACE_ENUM = 1,
    GI_IFACE_OBJECT = 2,
    GI_IFACE_STRUCT = 3,
    GI_IFACE_VARIANT = 4,
    GI_IFACE_CALLBACK = 5,
    GI_IFACE_OTHER = 6
} GiIfaceKind;

typedef struct BridgeGenericCbData {
    GiBridgeVFuncFn cb;
    void* userdata;
    GiBridgeDestroyFn destroy_cb;
    GICallableInfo* cb_info;
    GIScopeType scope;
    ffi_cif cif;
    ffi_closure* closure;
    void* native_fn;
    bool throws;
    uint8_t n_args;
    GITypeTag ret_tag;
    bool ret_is_pointer;
    GITransfer ret_transfer;
    GiIfaceKind ret_iface_kind;
    GType ret_iface_gtype;
    char* ret_iface_full_name;
    GITypeTag ret_elem_tag;
    int8_t closure_arg_idx;
    bool is_compare_func;
    bool destroyed;
} BridgeGenericCbData;

void* gi_bridge_make_generic_cb(GiBridgeVFuncFn cb,
                                void* userdata,
                                GiBridgeDestroyFn destroy_cb) {
    BridgeGenericCbData* gd = g_new0(BridgeGenericCbData, 1);
    gd->cb = cb;
    gd->userdata = userdata;
    gd->destroy_cb = destroy_cb;
    gd->closure_arg_idx = -1;
    return gd;
}

void gi_bridge_free_generic_cb(void* cb_handle) {
    BridgeGenericCbData* gd = (BridgeGenericCbData*)cb_handle;
    if (!gd || gd->destroyed) return;
    gd->destroyed = true;
    if (gd->destroy_cb && gd->userdata) {
        gd->destroy_cb(gd->userdata);
        gd->userdata = NULL;
    }
    if (gd->closure && gd->cb_info) {
        gi_callable_info_destroy_closure(gd->cb_info, gd->closure);
        gd->closure = NULL;
    }
    if (gd->cb_info) {
        gi_base_info_unref(GI_BASE_INFO(gd->cb_info));
        gd->cb_info = NULL;
    }
    g_free(gd->ret_iface_full_name);
    g_free(gd);
}

static void bridge_generic_cb_destroy_notify(gpointer user_data) {
    gi_bridge_free_generic_cb(user_data);
}

/* ---------------- GIO D-Bus Name Ownership Bridge ---------------- */

typedef struct {
    GiBridgeBusNameFn bus_acquired_cb;
    GiBridgeBusNameFn name_acquired_cb;
    GiBridgeBusNameFn name_lost_cb;
    void* userdata;
    GiBridgeDestroyFn destroy_cb;
} BridgeBusNameData;

static void bridge_bus_acquired_trampoline(GDBusConnection* conn,
                                           const gchar* name,
                                           gpointer user_data) {
    BridgeBusNameData* bd = (BridgeBusNameData*)user_data;
    if (bd && bd->bus_acquired_cb) {
        bd->bus_acquired_cb(bd->userdata, conn, name ? name : "");
    }
}

static void bridge_name_acquired_trampoline(GDBusConnection* conn,
                                            const gchar* name,
                                            gpointer user_data) {
    BridgeBusNameData* bd = (BridgeBusNameData*)user_data;
    if (bd && bd->name_acquired_cb) {
        bd->name_acquired_cb(bd->userdata, conn, name ? name : "");
    }
}

static void bridge_name_lost_trampoline(GDBusConnection* conn,
                                        const gchar* name,
                                        gpointer user_data) {
    BridgeBusNameData* bd = (BridgeBusNameData*)user_data;
    if (bd && bd->name_lost_cb) {
        bd->name_lost_cb(bd->userdata, conn, name ? name : "");
    }
}

static void bridge_bus_name_destroy(gpointer user_data) {
    BridgeBusNameData* bd = (BridgeBusNameData*)user_data;
    if (!bd) return;
    if (bd->destroy_cb && bd->userdata) {
        bd->destroy_cb(bd->userdata);
        bd->userdata = NULL;
    }
    g_free(bd);
}

uint32_t gi_bridge_dbus_own_name(int32_t bus_type,
                                 const char* name,
                                 uint32_t flags,
                                 GiBridgeBusNameFn bus_acquired_cb,
                                 GiBridgeBusNameFn name_acquired_cb,
                                 GiBridgeBusNameFn name_lost_cb,
                                 void* userdata,
                                 GiBridgeDestroyFn destroy_cb) {
    if (!name || !name[0]) {
        if (destroy_cb && userdata) destroy_cb(userdata);
        return 0;
    }
    BridgeBusNameData* bd = g_new0(BridgeBusNameData, 1);
    bd->bus_acquired_cb = bus_acquired_cb;
    bd->name_acquired_cb = name_acquired_cb;
    bd->name_lost_cb = name_lost_cb;
    bd->userdata = userdata;
    bd->destroy_cb = destroy_cb;
    return g_bus_own_name(
        (GBusType)bus_type,
        name,
        (GBusNameOwnerFlags)flags,
        bus_acquired_cb ? bridge_bus_acquired_trampoline : NULL,
        name_acquired_cb ? bridge_name_acquired_trampoline : NULL,
        name_lost_cb ? bridge_name_lost_trampoline : NULL,
        bd,
        bridge_bus_name_destroy);
}

uint32_t gi_bridge_dbus_own_name_on_connection(void* connection,
                                               const char* name,
                                               uint32_t flags,
                                               GiBridgeBusNameFn name_acquired_cb,
                                               GiBridgeBusNameFn name_lost_cb,
                                               void* userdata,
                                               GiBridgeDestroyFn destroy_cb) {
    if (!connection || !G_IS_DBUS_CONNECTION(connection) || !name || !name[0]) {
        if (destroy_cb && userdata) destroy_cb(userdata);
        return 0;
    }
    BridgeBusNameData* bd = g_new0(BridgeBusNameData, 1);
    bd->name_acquired_cb = name_acquired_cb;
    bd->name_lost_cb = name_lost_cb;
    bd->userdata = userdata;
    bd->destroy_cb = destroy_cb;
    return g_bus_own_name_on_connection(
        G_DBUS_CONNECTION(connection),
        name,
        (GBusNameOwnerFlags)flags,
        name_acquired_cb ? bridge_name_acquired_trampoline : NULL,
        name_lost_cb ? bridge_name_lost_trampoline : NULL,
        bd,
        bridge_bus_name_destroy);
}

void gi_bridge_dbus_unown_name(uint32_t owner_id) {
    if (owner_id != 0) {
        g_bus_unown_name(owner_id);
    }
}

/* ---------------- Precompiled GI Function Cache & Fast Invocation ---------------- */

typedef struct GiCompiledArg {
    GIDirection dir;
    GITypeTag tag;
    GITransfer transfer;
    GiIfaceKind iface_kind;
    GType iface_gtype;
    char* iface_full_name;
    GITypeTag elem_tag;
    GIArrayType array_type;
    bool is_zero_terminated;
    ssize_t fixed_size;
    GITypeInfo* elem_type_info;
    GITypeInfo* val_type_info;
    bool may_be_null;
    bool is_pointer;
    bool caller_allocates;
    size_t struct_size;
    int8_t len_arg_idx;
    int8_t closure_arg_idx;
    int8_t destroy_arg_idx;
    bool is_len_arg;
    bool is_closure_arg;
    bool is_destroy_arg;
    bool is_async_ready_cb;
    bool is_generic_cb;
    GIScopeType cb_scope;
    GICallableInfo* cb_info;
    uint32_t flags_mask;
    int8_t in_slot;
    int8_t out_slot;
} GiCompiledArg;

struct GiCompiledFunc {
    GIFunctionInfo* fn;
    GIFunctionInvoker invoker;
    bool has_invoker;
    bool throws;
    bool is_method;
    bool is_ctor;
    bool instance_transfer_full;
    bool instance_is_gobject;
    GType instance_boxed_gtype;
    bool has_out_args;
    bool has_async_cb;
    bool has_generic_cb;
    bool has_len_args;
    bool has_complex_args;
    bool has_unassociated_destroy;
    bool has_destroy_no_closure;
    uint8_t js_length;
    uint8_t n_args;
    uint8_t n_in_gi;
    uint8_t n_out_gi;
    GiCompiledArg args[32];
    GITypeTag ret_tag;
    bool ret_is_pointer;
    GITransfer ret_transfer;
    GiIfaceKind ret_iface_kind;
    GType ret_iface_gtype;
    uint32_t ret_flags_mask;
    char* ret_iface_full_name;
    GITypeTag ret_elem_tag;
    GIArrayType ret_array_type;
    bool ret_is_zero_terminated;
    ssize_t ret_fixed_size;
    GITypeInfo* ret_elem_type_info;
    GITypeInfo* ret_val_type_info;
    int8_t ret_len_arg_idx;
};

static uint32_t compute_flags_mask_from_type(GITypeInfo* tinfo) {
    if (!tinfo || gi_type_info_get_tag(tinfo) != GI_TYPE_TAG_INTERFACE) return 0;
    GIBaseInfo* iface = gi_type_info_get_interface(tinfo);
    if (!iface) return 0;
    uint32_t mask = 0;
    if (GI_IS_FLAGS_INFO(iface)) {
        unsigned int nv = gi_enum_info_get_n_values(GI_ENUM_INFO(iface));
        for (unsigned int vi = 0; vi < nv; ++vi) {
            GIValueInfo* val_i = gi_enum_info_get_value(GI_ENUM_INFO(iface), vi);
            if (val_i) {
                mask |= (uint32_t)gi_value_info_get_value(val_i);
                gi_base_info_unref(GI_BASE_INFO(val_i));
            }
        }
    }
    gi_base_info_unref(iface);
    return mask;
}

static void classify_type_info(GITypeInfo* tinfo,
                               GITypeTag* out_tag,
                               GiIfaceKind* out_ikind,
                               GType* out_gtype,
                               char** out_full_name,
                               GITypeTag* out_elem_tag,
                               bool* out_is_async_cb) {
    *out_tag = gi_type_info_get_tag(tinfo);
    *out_ikind = GI_IFACE_NONE;
    *out_gtype = G_TYPE_INVALID;
    *out_full_name = NULL;
    *out_elem_tag = GI_TYPE_TAG_VOID;
    if (out_is_async_cb) *out_is_async_cb = false;

    if (*out_tag == GI_TYPE_TAG_INTERFACE) {
        GIBaseInfo* iface = gi_type_info_get_interface(tinfo);
        if (iface) {
            const char* ins = gi_base_info_get_namespace(iface);
            const char* iname = gi_base_info_get_name(iface);
            if (GI_IS_ENUM_INFO(iface) || GI_IS_FLAGS_INFO(iface)) {
                *out_ikind = GI_IFACE_ENUM;
            } else if (GI_IS_OBJECT_INFO(iface) || GI_IS_INTERFACE_INFO(iface)) {
                *out_ikind = GI_IFACE_OBJECT;
                *out_gtype = gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(iface));
            } else if (GI_IS_STRUCT_INFO(iface) || GI_IS_UNION_INFO(iface)) {
                GType gt = gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(iface));
                bool is_variant = (gt == G_TYPE_VARIANT) ||
                                  (ins && iname && strcmp(ins, "GLib") == 0 && strcmp(iname, "Variant") == 0);
                if (is_variant) {
                    *out_ikind = GI_IFACE_VARIANT;
                    *out_gtype = G_TYPE_VARIANT;
                } else {
                    *out_ikind = GI_IFACE_STRUCT;
                    *out_gtype = (gt == G_TYPE_NONE) ? G_TYPE_INVALID : gt;
                }
                if (ins && iname) {
                    *out_full_name = g_strdup_printf("%s.%s", ins, iname);
                }
            } else if (GI_IS_CALLBACK_INFO(iface)) {
                *out_ikind = GI_IFACE_CALLBACK;
                if (out_full_name && ins && iname) {
                    *out_full_name = g_strdup_printf("%s.%s", ins, iname);
                }
                if (out_is_async_cb && ins && iname &&
                    strcmp(ins, "Gio") == 0 && strcmp(iname, "AsyncReadyCallback") == 0) {
                    *out_is_async_cb = true;
                }
            } else {
                *out_ikind = GI_IFACE_OTHER;
            }
            gi_base_info_unref(iface);
        }
    } else if (*out_tag == GI_TYPE_TAG_ARRAY) {
        GITypeInfo* elem = gi_type_info_get_param_type(tinfo, 0);
        if (elem) {
            *out_elem_tag = gi_type_info_get_tag(elem);
            gi_base_info_unref(GI_BASE_INFO(elem));
        }
    }
}

static GIFunctionInfo* find_function_info_raw(const char* ns,
                                              const char* owner_name,
                                              const char* func_name) {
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
            } else if (GI_IS_ENUM_INFO(owner) || GI_IS_FLAGS_INFO(owner)) {
                GIEnumInfo* einfo = GI_ENUM_INFO(owner);
                unsigned int nm = gi_enum_info_get_n_methods(einfo);
                for (unsigned int i = 0; i < nm; ++i) {
                    GIFunctionInfo* m = gi_enum_info_get_method(einfo, i);
                    if (!m) continue;
                    const char* mn = gi_base_info_get_name(GI_BASE_INFO(m));
                    if (mn && strcmp(mn, func_name) == 0) {
                        fn = m;
                        break;
                    }
                    gi_base_info_unref(GI_BASE_INFO(m));
                }
            }
            gi_base_info_unref(owner);
        }
    }
    return fn;
}

static GHashTable* compiled_fn_cache(void) {
    static GHashTable* cache = NULL;
    if (!cache) {
        /* Cached GiCompiledFunc* live for process lifetime so JS closures hold raw pointers safely. */
        cache = g_hash_table_new(g_str_hash, g_str_equal);
    }
    return cache;
}

static size_t gi_elem_byte_size_info(GITypeInfo* elem_tinfo, GITypeTag tag);

const GiCompiledFunc* gi_bridge_compile_function(const char* ns,
                                                 const char* owner_name,
                                                 const char* func_name) {
    if (!ns || !func_name) return NULL;
    char key_buf[256];
    int n = snprintf(key_buf, sizeof(key_buf), "%s|%s|%s",
                     ns, owner_name ? owner_name : "", func_name);
    GHashTable* cache = compiled_fn_cache();
    if (n > 0 && (size_t)n < sizeof(key_buf)) {
        GiCompiledFunc* cached = g_hash_table_lookup(cache, key_buf);
        if (cached) return cached;
    }

    GIFunctionInfo* fn = find_function_info_raw(ns, owner_name, func_name);
    if (!fn) return NULL;

    GiCompiledFunc* cfn = g_new0(GiCompiledFunc, 1);
    cfn->fn = fn; /* owns the ref from find_function_info_raw */
    GICallableInfo* callable = GI_CALLABLE_INFO(fn);
    GIFunctionInfoFlags flags = gi_function_info_get_flags(fn);
    cfn->is_ctor = (flags & GI_FUNCTION_IS_CONSTRUCTOR) != 0;
    cfn->is_method = (flags & GI_FUNCTION_IS_METHOD) != 0 && !cfn->is_ctor;
    cfn->instance_transfer_full = cfn->is_method &&
        (gi_callable_info_get_instance_ownership_transfer(callable) == GI_TRANSFER_EVERYTHING);
    if (cfn->is_method) {
        GIBaseInfo* container = gi_base_info_get_container(GI_BASE_INFO(fn));
        if (container) {
            if (GI_IS_OBJECT_INFO(container) || GI_IS_INTERFACE_INFO(container)) {
                cfn->instance_is_gobject = true;
            } else if (GI_IS_REGISTERED_TYPE_INFO(container)) {
                GType cgt = gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(container));
                if (cgt != G_TYPE_INVALID && cgt != G_TYPE_NONE && g_type_is_a(cgt, G_TYPE_BOXED)) {
                    cfn->instance_boxed_gtype = cgt;
                }
            }
        }
    }
    cfn->throws = gi_callable_info_can_throw_gerror(callable) != FALSE;

    GError* inv_err = NULL;
    if (gi_function_info_prep_invoker(fn, &cfn->invoker, &inv_err)) {
        cfn->has_invoker = true;
    } else {
        if (inv_err) g_error_free(inv_err);
        cfn->has_invoker = false;
    }

    unsigned int raw_n_args = gi_callable_info_get_n_args(callable);
    if (raw_n_args > 30) raw_n_args = 30;
    cfn->n_args = (uint8_t)raw_n_args;
    cfn->ret_len_arg_idx = -1;

    /* Precompile return type */
    GITypeInfo* rtype = gi_callable_info_get_return_type(callable);
    cfn->ret_transfer = gi_callable_info_get_caller_owns(callable);
    cfn->ret_is_pointer = gi_type_info_is_pointer(rtype) != FALSE;
    cfn->ret_flags_mask = compute_flags_mask_from_type(rtype);
    classify_type_info(rtype,
                       &cfn->ret_tag,
                       &cfn->ret_iface_kind,
                       &cfn->ret_iface_gtype,
                       &cfn->ret_iface_full_name,
                       &cfn->ret_elem_tag,
                       NULL);
    if (cfn->ret_tag == GI_TYPE_TAG_ARRAY) {
        cfn->ret_array_type = gi_type_info_get_array_type(rtype);
        cfn->ret_is_zero_terminated = gi_type_info_is_zero_terminated(rtype) != FALSE;
        size_t fsz = 0;
        cfn->ret_fixed_size = gi_type_info_get_array_fixed_size(rtype, &fsz) ? (ssize_t)fsz : -1;
        cfn->ret_elem_type_info = gi_type_info_get_param_type(rtype, 0);
        unsigned int rlen_idx = 0;
        if (gi_type_info_get_array_length_index(rtype, &rlen_idx) && rlen_idx < raw_n_args) {
            cfn->ret_len_arg_idx = (int8_t)rlen_idx;
        }
    } else if (cfn->ret_tag == GI_TYPE_TAG_GLIST || cfn->ret_tag == GI_TYPE_TAG_GSLIST) {
        cfn->ret_elem_type_info = gi_type_info_get_param_type(rtype, 0);
        if (cfn->ret_elem_type_info) {
            cfn->ret_elem_tag = gi_type_info_get_tag(cfn->ret_elem_type_info);
        }
    } else if (cfn->ret_tag == GI_TYPE_TAG_GHASH) {
        cfn->ret_elem_type_info = gi_type_info_get_param_type(rtype, 0);
        cfn->ret_val_type_info = gi_type_info_get_param_type(rtype, 1);
    }
    gi_base_info_unref(GI_BASE_INFO(rtype));

    /* First pass: compile per-arg metadata */
    for (unsigned int i = 0; i < raw_n_args; ++i) {
        GiCompiledArg* ca = &cfn->args[i];
        ca->len_arg_idx = -1;
        ca->closure_arg_idx = -1;
        ca->destroy_arg_idx = -1;
        ca->in_slot = -1;
        ca->out_slot = -1;
        ca->fixed_size = -1;

        GIArgInfo* ainfo = gi_callable_info_get_arg(callable, i);
        ca->dir = gi_arg_info_get_direction(ainfo);
        ca->transfer = gi_arg_info_get_ownership_transfer(ainfo);
        ca->may_be_null = (gi_arg_info_may_be_null(ainfo) != FALSE) ||
                          (gi_arg_info_is_optional(ainfo) != FALSE);
        ca->caller_allocates = gi_arg_info_is_caller_allocates(ainfo) != FALSE;
        GITypeInfo* tinfo = gi_arg_info_get_type_info(ainfo);
        ca->is_pointer = gi_type_info_is_pointer(tinfo) != FALSE;

        classify_type_info(tinfo,
                           &ca->tag,
                           &ca->iface_kind,
                           &ca->iface_gtype,
                           &ca->iface_full_name,
                           &ca->elem_tag,
                           &ca->is_async_ready_cb);
        ca->flags_mask = compute_flags_mask_from_type(tinfo);

        if (ca->caller_allocates && ca->tag == GI_TYPE_TAG_INTERFACE) {
            GIBaseInfo* iface = gi_type_info_get_interface(tinfo);
            if (iface) {
                if (GI_IS_STRUCT_INFO(iface)) {
                    ca->struct_size = gi_struct_info_get_size(GI_STRUCT_INFO(iface));
                } else if (GI_IS_UNION_INFO(iface)) {
                    ca->struct_size = gi_union_info_get_size(GI_UNION_INFO(iface));
                }
                gi_base_info_unref(iface);
            }
            cfn->has_complex_args = true;
        }
        if (ca->iface_kind == GI_IFACE_STRUCT &&
            (ca->iface_gtype == G_TYPE_VALUE || ca->iface_gtype == G_TYPE_BYTES || ca->iface_gtype == G_TYPE_CLOSURE)) {
            cfn->has_complex_args = true;
        }

        if (ca->tag == GI_TYPE_TAG_ARRAY) {
            ca->array_type = gi_type_info_get_array_type(tinfo);
            ca->is_zero_terminated = gi_type_info_is_zero_terminated(tinfo) != FALSE;
            size_t fsz = 0;
            ca->fixed_size = gi_type_info_get_array_fixed_size(tinfo, &fsz) ? (ssize_t)fsz : -1;
            ca->elem_type_info = gi_type_info_get_param_type(tinfo, 0);
            if (ca->caller_allocates && ca->fixed_size > 0) {
                ca->struct_size = (size_t)ca->fixed_size * gi_elem_byte_size_info(ca->elem_type_info, ca->elem_tag);
                cfn->has_complex_args = true;
            }
            unsigned int len_idx = 0;
            if (gi_type_info_get_array_length_index(tinfo, &len_idx) && len_idx < raw_n_args) {
                ca->len_arg_idx = (int8_t)len_idx;
                cfn->has_len_args = true;
            }
            if (ca->array_type != GI_ARRAY_TYPE_C ||
                (ca->elem_tag != GI_TYPE_TAG_UINT8 && ca->elem_tag != GI_TYPE_TAG_INT8)) {
                cfn->has_complex_args = true;
            }
        } else if (ca->tag == GI_TYPE_TAG_GLIST || ca->tag == GI_TYPE_TAG_GSLIST) {
            ca->elem_type_info = gi_type_info_get_param_type(tinfo, 0);
            if (ca->elem_type_info) {
                ca->elem_tag = gi_type_info_get_tag(ca->elem_type_info);
            }
            cfn->has_complex_args = true;
        } else if (ca->tag == GI_TYPE_TAG_GHASH) {
            ca->elem_type_info = gi_type_info_get_param_type(tinfo, 0);
            ca->val_type_info = gi_type_info_get_param_type(tinfo, 1);
            cfn->has_complex_args = true;
        }

        if (ca->is_async_ready_cb) {
            unsigned int cidx = 0;
            if (gi_arg_info_get_closure_index(ainfo, &cidx) && cidx < raw_n_args) {
                ca->closure_arg_idx = (int8_t)cidx;
                cfn->has_async_cb = true;
                unsigned int didx = 0;
                if (gi_arg_info_get_destroy_index(ainfo, &didx) && didx < raw_n_args) {
                    ca->destroy_arg_idx = (int8_t)didx;
                }
            } else {
                /* AsyncReadyCallback without user_data closure (e.g. Regress.test_async_ready_callback):
                   route through libffi generic callback closure! */
                ca->is_async_ready_cb = false;
                GIBaseInfo* cb_iface = gi_type_info_get_interface(tinfo);
                if (cb_iface && GI_IS_CALLBACK_INFO(cb_iface)) {
                    ca->is_generic_cb = true;
                    ca->cb_info = GI_CALLABLE_INFO(cb_iface);
                    ca->cb_scope = gi_arg_info_get_scope(ainfo);
                    if (ca->cb_scope == GI_SCOPE_TYPE_INVALID) ca->cb_scope = GI_SCOPE_TYPE_ASYNC;
                    cfn->has_generic_cb = true;
                    cfn->has_complex_args = true;
                } else if (cb_iface) {
                    gi_base_info_unref(cb_iface);
                }
            }
        } else if (ca->iface_kind == GI_IFACE_CALLBACK) {
            GIBaseInfo* cb_iface = gi_type_info_get_interface(tinfo);
            if (cb_iface && GI_IS_CALLBACK_INFO(cb_iface)) {
                ca->is_generic_cb = true;
                ca->cb_info = GI_CALLABLE_INFO(cb_iface); /* owns ref */
                ca->cb_scope = gi_arg_info_get_scope(ainfo);
                cfn->has_generic_cb = true;
                cfn->has_complex_args = true;
                unsigned int cidx = 0;
                if (gi_arg_info_get_closure_index(ainfo, &cidx) && cidx < raw_n_args) {
                    ca->closure_arg_idx = (int8_t)cidx;
                }
                unsigned int didx = 0;
                if (gi_arg_info_get_destroy_index(ainfo, &didx) && didx < raw_n_args) {
                    ca->destroy_arg_idx = (int8_t)didx;
                }
            } else if (cb_iface) {
                gi_base_info_unref(cb_iface);
            }
        }

        gi_base_info_unref(GI_BASE_INFO(tinfo));
        gi_base_info_unref(GI_BASE_INFO(ainfo));
    }

    /* Second pass: mark auto-filled length / closure / destroy args & assign GI slots */
    if (cfn->ret_len_arg_idx >= 0) {
        cfn->args[cfn->ret_len_arg_idx].is_len_arg = true;
        cfn->has_len_args = true;
    }
    for (unsigned int i = 0; i < raw_n_args; ++i) {
        GiCompiledArg* ca = &cfn->args[i];
        if (ca->len_arg_idx >= 0) {
            cfn->args[ca->len_arg_idx].is_len_arg = true;
        }
        if (ca->closure_arg_idx >= 0) {
            cfn->args[ca->closure_arg_idx].is_closure_arg = true;
        }
        if (ca->destroy_arg_idx >= 0) {
            cfn->args[ca->destroy_arg_idx].is_destroy_arg = true;
        }
    }
    for (unsigned int i = 0; i < raw_n_args; ++i) {
        GiCompiledArg* ca = &cfn->args[i];
        if (!ca->is_destroy_arg && ca->destroy_arg_idx >= 0 && ca->closure_arg_idx < 0) {
            cfn->has_destroy_no_closure = true;
        }
        if (!ca->is_destroy_arg && ca->iface_kind == GI_IFACE_CALLBACK &&
            ca->iface_full_name && strcmp(ca->iface_full_name, "GLib.DestroyNotify") == 0) {
            cfn->has_unassociated_destroy = true;
        }
    }

    uint8_t n_in = cfn->is_method ? 1 : 0;
    uint8_t n_out = 0;
    uint8_t js_len = 0;
    for (unsigned int i = 0; i < raw_n_args; ++i) {
        GiCompiledArg* ca = &cfn->args[i];
        if (ca->dir == GI_DIRECTION_IN || ca->dir == GI_DIRECTION_INOUT) {
            ca->in_slot = (int8_t)(n_in++);
            if (!ca->is_len_arg && !ca->is_closure_arg && !ca->is_destroy_arg) {
                js_len++;
            }
        }
        if (ca->dir == GI_DIRECTION_OUT || ca->dir == GI_DIRECTION_INOUT) {
            ca->out_slot = (int8_t)(n_out++);
            if (!ca->is_len_arg && !ca->is_closure_arg && !ca->is_destroy_arg) {
                cfn->has_out_args = true;
            }
        }
    }
    cfn->js_length = js_len;
    cfn->n_in_gi = n_in;
    cfn->n_out_gi = n_out;

    if (n > 0 && (size_t)n < sizeof(key_buf)) {
        g_hash_table_insert(cache, g_strdup(key_buf), cfn);
    }
    return cfn;
}

bool gi_bridge_compiled_has_out_args(const GiCompiledFunc* cfn) {
    return cfn ? cfn->has_out_args : false;
}

bool gi_bridge_compiled_has_async_cb(const GiCompiledFunc* cfn) {
    return cfn ? cfn->has_async_cb : false;
}

bool gi_bridge_compiled_has_callbacks(const GiCompiledFunc* cfn) {
    return cfn ? (cfn->has_generic_cb || cfn->has_complex_args) : false;
}

const char* gi_bridge_compiled_symbol(const GiCompiledFunc* cfn) {
    if (!cfn || !cfn->fn) return NULL;
    return gi_function_info_get_symbol(cfn->fn);
}

uint8_t gi_bridge_compiled_js_length(const GiCompiledFunc* cfn) {
    return cfn ? cfn->js_length : 0;
}

bool gi_bridge_compiled_arg_is_callback(const GiCompiledFunc* cfn, size_t js_arg_idx) {
    if (!cfn || !cfn->has_generic_cb) return false;
    size_t idx = 0;
    for (uint8_t i = 0; i < cfn->n_args; ++i) {
        const GiCompiledArg* ca = &cfn->args[i];
        if (ca->in_slot >= 0 && !ca->is_len_arg && !ca->is_closure_arg && !ca->is_destroy_arg) {
            if (idx == js_arg_idx) {
                return ca->is_generic_cb;
            }
            idx++;
        }
    }
    return false;
}

bool gi_bridge_compiled_arg_is_closure(const GiCompiledFunc* cfn, size_t js_arg_idx) {
    if (!cfn) return false;
    size_t idx = 0;
    for (uint8_t i = 0; i < cfn->n_args; ++i) {
        const GiCompiledArg* ca = &cfn->args[i];
        if (ca->in_slot >= 0 && !ca->is_len_arg && !ca->is_closure_arg && !ca->is_destroy_arg) {
            if (idx == js_arg_idx) {
                return ca->tag == GI_TYPE_TAG_INTERFACE && ca->iface_gtype == G_TYPE_CLOSURE;
            }
            idx++;
        }
    }
    return false;
}

int32_t gi_bridge_compiled_arg_container_kind(const GiCompiledFunc* cfn, size_t js_arg_idx) {
    if (!cfn || !cfn->has_complex_args) return 0;
    size_t idx = 0;
    for (uint8_t i = 0; i < cfn->n_args; ++i) {
        const GiCompiledArg* ca = &cfn->args[i];
        if (ca->in_slot >= 0 && !ca->is_len_arg && !ca->is_closure_arg && !ca->is_destroy_arg) {
            if (idx == js_arg_idx) {
                if (ca->tag == GI_TYPE_TAG_GLIST || ca->tag == GI_TYPE_TAG_GSLIST) return 1;
                if (ca->tag == GI_TYPE_TAG_GHASH) return 2;
                if (ca->tag == GI_TYPE_TAG_ARRAY &&
                    ca->array_type == GI_ARRAY_TYPE_C &&
                    (ca->elem_tag == GI_TYPE_TAG_UTF8 || ca->elem_tag == GI_TYPE_TAG_FILENAME)) {
                    return 3;
                }
                if (ca->tag == GI_TYPE_TAG_ARRAY && ca->elem_tag == GI_TYPE_TAG_GTYPE) {
                    return 4;
                }
                if (ca->tag == GI_TYPE_TAG_ARRAY &&
                    ca->array_type != GI_ARRAY_TYPE_BYTE_ARRAY &&
                    (ca->array_type == GI_ARRAY_TYPE_ARRAY ||
                     ca->array_type == GI_ARRAY_TYPE_PTR_ARRAY ||
                     (ca->elem_tag != GI_TYPE_TAG_UINT8 && ca->elem_tag != GI_TYPE_TAG_INT8 &&
                      ca->elem_tag != GI_TYPE_TAG_UTF8 && ca->elem_tag != GI_TYPE_TAG_FILENAME))) {
                    return 1;
                }
                return 0;
            }
            idx++;
        }
    }
    return 0;
}

bool gi_bridge_compiled_throws(const GiCompiledFunc* cfn) {
    return cfn ? cfn->throws : false;
}

static inline int64_t bval_as_i64(const GiBridgeVal* v) {
    if (!v) return 0;
    switch (v->tag) {
        case GI_BVAL_BOOL:
        case GI_BVAL_INT64: return v->i64_val;
        case GI_BVAL_UINT64: return (int64_t)v->u64_val;
        case GI_BVAL_DOUBLE: {
            double d = v->f64_val;
            if (isnan(d) || isinf(d)) return 0;
            if (d >= 9223372036854775808.0) return INT64_MAX;
            if (d <= -9223372036854775808.0) return INT64_MIN;
            return (int64_t)d;
        }
        case GI_BVAL_GTYPE: return (int64_t)v->gtype_val;
        default: return 0;
    }
}

static inline uint64_t bval_as_u64(const GiBridgeVal* v) {
    if (!v) return 0;
    switch (v->tag) {
        case GI_BVAL_BOOL:
        case GI_BVAL_INT64: return (uint64_t)v->i64_val;
        case GI_BVAL_UINT64: return v->u64_val;
        case GI_BVAL_DOUBLE: {
            double d = v->f64_val;
            if (isnan(d) || isinf(d)) return 0;
            if (d >= 18446744073709551616.0) return UINT64_MAX;
            if (d < 0.0) return (uint64_t)(int64_t)d;
            return (uint64_t)d;
        }
        case GI_BVAL_GTYPE: return v->gtype_val;
        default: return 0;
    }
}

static inline double bval_as_f64(const GiBridgeVal* v) {
    if (!v) return 0.0;
    switch (v->tag) {
        case GI_BVAL_BOOL:
        case GI_BVAL_INT64: return (double)v->i64_val;
        case GI_BVAL_UINT64: return (double)v->u64_val;
        case GI_BVAL_DOUBLE: return v->f64_val;
        default: return 0.0;
    }
}

static inline void set_gi_len_arg(GIArgument* arg, GITypeTag tag, size_t len) {
    switch (tag) {
        case GI_TYPE_TAG_INT8: arg->v_int8 = (int8_t)len; break;
        case GI_TYPE_TAG_UINT8: arg->v_uint8 = (uint8_t)len; break;
        case GI_TYPE_TAG_INT16: arg->v_int16 = (int16_t)len; break;
        case GI_TYPE_TAG_UINT16: arg->v_uint16 = (uint16_t)len; break;
        case GI_TYPE_TAG_INT32: arg->v_int32 = (int32_t)len; break;
        case GI_TYPE_TAG_UINT32: arg->v_uint32 = (uint32_t)len; break;
        case GI_TYPE_TAG_INT64: arg->v_int64 = (int64_t)len; break;
        case GI_TYPE_TAG_UINT64: arg->v_uint64 = (uint64_t)len; break;
        default: arg->v_size = len; break;
    }
}

static inline size_t get_gi_len_arg(const GIArgument* arg, GITypeTag tag) {
    switch (tag) {
        case GI_TYPE_TAG_INT8: return arg->v_int8 > 0 ? (size_t)arg->v_int8 : 0;
        case GI_TYPE_TAG_UINT8: return (size_t)arg->v_uint8;
        case GI_TYPE_TAG_INT16: return arg->v_int16 > 0 ? (size_t)arg->v_int16 : 0;
        case GI_TYPE_TAG_UINT16: return (size_t)arg->v_uint16;
        case GI_TYPE_TAG_INT32: return arg->v_int32 > 0 ? (size_t)arg->v_int32 : 0;
        case GI_TYPE_TAG_UINT32: return (size_t)arg->v_uint32;
        case GI_TYPE_TAG_INT64: return arg->v_int64 > 0 ? (size_t)arg->v_int64 : 0;
        case GI_TYPE_TAG_UINT64: return (size_t)arg->v_uint64;
        default: return arg->v_size;
    }
}

static inline void compiled_val_to_gi_arg(const GiBridgeVal* v,
                                          const GiCompiledArg* ca,
                                          GIArgument* out_arg) {
    out_arg->v_uint64 = 0;
    switch (ca->tag) {
        case GI_TYPE_TAG_BOOLEAN:
            out_arg->v_boolean = bval_as_i64(v) != 0;
            break;
        case GI_TYPE_TAG_INT8: out_arg->v_int8 = (int8_t)bval_as_i64(v); break;
        case GI_TYPE_TAG_UINT8: out_arg->v_uint8 = (uint8_t)bval_as_u64(v); break;
        case GI_TYPE_TAG_INT16: out_arg->v_int16 = (int16_t)bval_as_i64(v); break;
        case GI_TYPE_TAG_UINT16: out_arg->v_uint16 = (uint16_t)bval_as_u64(v); break;
        case GI_TYPE_TAG_INT32: out_arg->v_int32 = (int32_t)bval_as_i64(v); break;
        case GI_TYPE_TAG_UINT32: out_arg->v_uint32 = (uint32_t)bval_as_u64(v); break;
        case GI_TYPE_TAG_UNICHAR:
            if (v && v->tag == GI_BVAL_STRING) {
                out_arg->v_uint32 = (v->str_val && v->str_val[0]) ? g_utf8_get_char(v->str_val) : 0;
            } else {
                out_arg->v_uint32 = (uint32_t)bval_as_u64(v);
            }
            break;
        case GI_TYPE_TAG_INT64: out_arg->v_int64 = bval_as_i64(v); break;
        case GI_TYPE_TAG_UINT64: out_arg->v_uint64 = bval_as_u64(v); break;
        case GI_TYPE_TAG_FLOAT:
            out_arg->v_float = (!v || v->tag == GI_BVAL_VOID) ? NAN : (float)bval_as_f64(v);
            break;
        case GI_TYPE_TAG_DOUBLE:
            out_arg->v_double = (!v || v->tag == GI_BVAL_VOID) ? NAN : bval_as_f64(v);
            break;
        case GI_TYPE_TAG_GTYPE: out_arg->v_size = (size_t)bval_as_u64(v); break;
        case GI_TYPE_TAG_UTF8:
        case GI_TYPE_TAG_FILENAME:
            if (!v || v->tag == GI_BVAL_NULL || v->tag == GI_BVAL_VOID) {
                out_arg->v_string = NULL;
            } else {
                const char* s = v->str_val ? v->str_val : "";
                out_arg->v_string = (ca->transfer == GI_TRANSFER_EVERYTHING)
                    ? g_strdup(s)
                    : (char*)s;
            }
            break;
        case GI_TYPE_TAG_INTERFACE:
            if (ca->iface_kind == GI_IFACE_ENUM) {
                out_arg->v_int = (int)bval_as_i64(v);
            } else if (ca->iface_kind == GI_IFACE_VARIANT) {
                if (!v || v->tag == GI_BVAL_NULL || v->tag == GI_BVAL_VOID || !v->ptr_val) {
                    out_arg->v_pointer = NULL;
                } else {
                    out_arg->v_pointer = (ca->transfer == GI_TRANSFER_EVERYTHING)
                        ? g_variant_ref_sink((GVariant*)v->ptr_val)
                        : v->ptr_val;
                }
            } else {
                out_arg->v_pointer = (v && v->tag != GI_BVAL_NULL && v->tag != GI_BVAL_VOID)
                    ? v->ptr_val
                    : NULL;
            }
            break;
        case GI_TYPE_TAG_ARRAY:
            if (!v || v->tag == GI_BVAL_NULL || v->tag == GI_BVAL_VOID) {
                out_arg->v_pointer = NULL;
            } else if (v->tag == GI_BVAL_BYTES || v->tag == GI_BVAL_STRV || v->tag == GI_BVAL_POINTER) {
                out_arg->v_pointer = v->ptr_val;
            } else if (v->tag == GI_BVAL_STRING) {
                out_arg->v_pointer = v->str_val ? (void*)v->str_val : (void*)"";
            }
            break;
        default:
            out_arg->v_pointer = v ? v->ptr_val : NULL;
            break;
    }
}

static bool bval_to_gvalue(const GiBridgeVal* v, GType target_type, GValue* out_gv);
static void gvalue_to_bval_ex(const GValue* gv, GiBridgeVal* out, bool borrowed);

static void bval_to_auto_gvalue(const GiBridgeVal* v, GValue* out_gv) {
    memset(out_gv, 0, sizeof(*out_gv));
    if (!v || v->tag == GI_BVAL_VOID || v->tag == GI_BVAL_NULL) {
        return;
    }
    switch (v->tag) {
        case GI_BVAL_BOOL:
            g_value_init(out_gv, G_TYPE_BOOLEAN);
            g_value_set_boolean(out_gv, v->i64_val != 0);
            break;
        case GI_BVAL_INT64:
            if (v->i64_val >= G_MININT && v->i64_val <= G_MAXINT) {
                g_value_init(out_gv, G_TYPE_INT);
                g_value_set_int(out_gv, (gint)v->i64_val);
            } else {
                g_value_init(out_gv, G_TYPE_INT64);
                g_value_set_int64(out_gv, v->i64_val);
            }
            break;
        case GI_BVAL_UINT64:
            if (v->u64_val <= G_MAXINT) {
                g_value_init(out_gv, G_TYPE_INT);
                g_value_set_int(out_gv, (gint)v->u64_val);
            } else {
                g_value_init(out_gv, G_TYPE_UINT64);
                g_value_set_uint64(out_gv, v->u64_val);
            }
            break;
        case GI_BVAL_DOUBLE:
            g_value_init(out_gv, G_TYPE_DOUBLE);
            g_value_set_double(out_gv, v->f64_val);
            break;
        case GI_BVAL_STRING:
            g_value_init(out_gv, G_TYPE_STRING);
            g_value_set_string(out_gv, v->str_val);
            break;
        case GI_BVAL_GOBJECT:
            if (v->ptr_val && G_IS_OBJECT(v->ptr_val)) {
                g_value_init(out_gv, G_OBJECT_TYPE(v->ptr_val));
                g_value_set_object(out_gv, v->ptr_val);
            } else if (v->ptr_val) {
                g_value_init_from_instance(out_gv, v->ptr_val);
            }
            break;
        case GI_BVAL_PSPEC:
            if (v->ptr_val && G_IS_PARAM_SPEC(v->ptr_val)) {
                g_value_init(out_gv, G_PARAM_SPEC_TYPE(v->ptr_val));
                g_value_set_param(out_gv, (GParamSpec*)v->ptr_val);
            }
            break;
        case GI_BVAL_GTYPE:
            g_value_init(out_gv, G_TYPE_GTYPE);
            g_value_set_gtype(out_gv, (GType)v->gtype_val);
            break;
        case GI_BVAL_BOXED:
            if (v->gtype_val == (uint64_t)G_TYPE_VARIANT && v->ptr_val) {
                g_value_init(out_gv, G_TYPE_VARIANT);
                g_value_set_variant(out_gv, (GVariant*)v->ptr_val);
            } else if (v->gtype_val != 0 && g_type_is_a((GType)v->gtype_val, G_TYPE_BOXED) && v->ptr_val) {
                g_value_init(out_gv, (GType)v->gtype_val);
                g_value_set_boxed(out_gv, v->ptr_val);
            }
            break;
        case GI_BVAL_STRV:
            g_value_init(out_gv, G_TYPE_STRV);
            g_value_set_boxed(out_gv, v->ptr_val);
            break;
        case GI_BVAL_GERROR: {
            GQuark domain = (GQuark)(v->u64_val >> 32);
            gint code = (gint)(uint32_t)(v->u64_val & 0xFFFFFFFFu);
            const char* msg = v->str_val ? v->str_val : "";
            g_value_init(out_gv, G_TYPE_ERROR);
            g_value_take_boxed(out_gv, g_error_new_literal(domain, code, msg));
            break;
        }
        default:
            break;
    }
}

static size_t gi_elem_byte_size(GITypeTag tag) {
    switch (tag) {
        case GI_TYPE_TAG_INT8:
        case GI_TYPE_TAG_UINT8: return 1;
        case GI_TYPE_TAG_INT16:
        case GI_TYPE_TAG_UINT16: return 2;
        case GI_TYPE_TAG_INT32:
        case GI_TYPE_TAG_UINT32:
        case GI_TYPE_TAG_UNICHAR:
        case GI_TYPE_TAG_BOOLEAN:
        case GI_TYPE_TAG_FLOAT: return 4;
        case GI_TYPE_TAG_INT64:
        case GI_TYPE_TAG_UINT64:
        case GI_TYPE_TAG_DOUBLE: return 8;
        case GI_TYPE_TAG_GTYPE: return sizeof(GType);
        default: return sizeof(void*);
    }
}

static size_t gi_elem_byte_size_info(GITypeInfo* elem_tinfo, GITypeTag tag) {
    if (tag == GI_TYPE_TAG_INTERFACE && elem_tinfo && !gi_type_info_is_pointer(elem_tinfo)) {
        GIBaseInfo* iface = gi_type_info_get_interface(elem_tinfo);
        if (iface) {
            size_t sz = 0;
            if (GI_IS_STRUCT_INFO(iface)) {
                sz = gi_struct_info_get_size(GI_STRUCT_INFO(iface));
            } else if (GI_IS_UNION_INFO(iface)) {
                sz = gi_union_info_get_size(GI_UNION_INFO(iface));
            } else if (GI_IS_ENUM_INFO(iface) || GI_IS_FLAGS_INFO(iface)) {
                sz = sizeof(int);
            }
            gi_base_info_unref(iface);
            if (sz > 0) return sz;
        }
    }
    return gi_elem_byte_size(tag);
}

static void c_elem_ptr_to_bval(const void* elem_addr, GITypeInfo* elem_tinfo, GITransfer elem_transfer, GiBridgeVal* out) {
    memset(out, 0, sizeof(*out));
    if (!elem_tinfo || !elem_addr) {
        out->tag = GI_BVAL_NULL;
        return;
    }
    GITypeTag etag = gi_type_info_get_tag(elem_tinfo);
    GIArgument a;
    memset(&a, 0, sizeof(a));
    switch (etag) {
        case GI_TYPE_TAG_BOOLEAN: a.v_boolean = *(const gboolean*)elem_addr; break;
        case GI_TYPE_TAG_INT8: a.v_int8 = *(const int8_t*)elem_addr; break;
        case GI_TYPE_TAG_UINT8: a.v_uint8 = *(const uint8_t*)elem_addr; break;
        case GI_TYPE_TAG_INT16: a.v_int16 = *(const int16_t*)elem_addr; break;
        case GI_TYPE_TAG_UINT16: a.v_uint16 = *(const uint16_t*)elem_addr; break;
        case GI_TYPE_TAG_INT32: a.v_int32 = *(const int32_t*)elem_addr; break;
        case GI_TYPE_TAG_UINT32:
        case GI_TYPE_TAG_UNICHAR: a.v_uint32 = *(const uint32_t*)elem_addr; break;
        case GI_TYPE_TAG_INT64:
            a.v_int64 = *(const int64_t*)elem_addr;
            warn_unsafe_i64(a.v_int64);
            break;
        case GI_TYPE_TAG_UINT64:
            a.v_uint64 = *(const uint64_t*)elem_addr;
            warn_unsafe_u64(a.v_uint64);
            break;
        case GI_TYPE_TAG_FLOAT: a.v_float = *(const float*)elem_addr; break;
        case GI_TYPE_TAG_DOUBLE: a.v_double = *(const double*)elem_addr; break;
        case GI_TYPE_TAG_GTYPE: a.v_size = *(const GType*)elem_addr; break;
        case GI_TYPE_TAG_UTF8:
        case GI_TYPE_TAG_FILENAME: a.v_string = *(char* const*)elem_addr; break;
        case GI_TYPE_TAG_INTERFACE: {
            GIBaseInfo* iface = gi_type_info_get_interface(elem_tinfo);
            if (iface && (GI_IS_ENUM_INFO(iface) || GI_IS_FLAGS_INFO(iface))) {
                a.v_int = *(const int*)elem_addr;
            } else if (iface && (GI_IS_STRUCT_INFO(iface) || GI_IS_UNION_INFO(iface)) &&
                       !gi_type_info_is_pointer(elem_tinfo)) {
                /* By-value struct array element: elem_addr IS the struct itself! */
                size_t ssz = GI_IS_STRUCT_INFO(iface)
                    ? gi_struct_info_get_size(GI_STRUCT_INFO(iface))
                    : gi_union_info_get_size(GI_UNION_INFO(iface));
                GType sgt = gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(iface));
                if (sgt != G_TYPE_INVALID && sgt != G_TYPE_NONE && g_type_is_a(sgt, G_TYPE_BOXED)) {
                    a.v_pointer = (void*)elem_addr;
                    gi_arg_to_bridge_val(&a, elem_tinfo, GI_TRANSFER_NOTHING, out);
                } else if (ssz > 0) {
                    void* copy = g_malloc(ssz);
                    memcpy(copy, elem_addr, ssz);
                    const char* ins = gi_base_info_get_namespace(iface);
                    const char* iname = gi_base_info_get_name(iface);
                    out->tag = GI_BVAL_BOXED;
                    out->gtype_val = 0;
                    out->ptr_val = copy;
                    out->owned = false;
                    if (ins && iname) out->str_val = g_strdup_printf("%s.%s", ins, iname);
                }
                gi_base_info_unref(iface);
                return;
            } else {
                a.v_pointer = *(void* const*)elem_addr;
            }
            if (iface) gi_base_info_unref(iface);
            break;
        }
        default:
            a.v_pointer = *(void* const*)elem_addr;
            break;
    }
    gi_arg_to_bridge_val(&a, elem_tinfo, elem_transfer, out);
}

static void collection_arg_to_bval(const GIArgument* arg,
                                   GITypeTag tag,
                                   GITransfer transfer,
                                   GIArrayType arr_type,
                                   bool is_zero_terminated,
                                   ssize_t fixed_size,
                                   GITypeInfo* elem_tinfo,
                                   GITypeInfo* val_tinfo,
                                   size_t array_len,
                                   GiBridgeVal* out);

static void gptr_elem_to_bval(gpointer data, GITypeInfo* elem_tinfo, GITransfer elem_transfer, GiBridgeVal* out) {
    memset(out, 0, sizeof(*out));
    if (!elem_tinfo) {
        out->tag = GI_BVAL_NULL;
        return;
    }
    GITypeTag etag = gi_type_info_get_tag(elem_tinfo);
    if (etag == GI_TYPE_TAG_GHASH || etag == GI_TYPE_TAG_GLIST ||
        etag == GI_TYPE_TAG_GSLIST || etag == GI_TYPE_TAG_ARRAY) {
        GIArgument ca;
        memset(&ca, 0, sizeof(ca));
        ca.v_pointer = data;
        GIArrayType at = (etag == GI_TYPE_TAG_ARRAY) ? gi_type_info_get_array_type(elem_tinfo) : GI_ARRAY_TYPE_C;
        bool zt = (etag == GI_TYPE_TAG_ARRAY) ? (gi_type_info_is_zero_terminated(elem_tinfo) != FALSE) : false;
        size_t fsz_tmp = 0;
        ssize_t fsz = (etag == GI_TYPE_TAG_ARRAY && gi_type_info_get_array_fixed_size(elem_tinfo, &fsz_tmp))
            ? (ssize_t)fsz_tmp : -1;
        GITypeInfo* p0 = gi_type_info_get_param_type(elem_tinfo, 0);
        GITypeInfo* p1 = (etag == GI_TYPE_TAG_GHASH) ? gi_type_info_get_param_type(elem_tinfo, 1) : NULL;
        collection_arg_to_bval(&ca, etag, elem_transfer, at, zt, fsz, p0, p1, 0, out);
        if (p0) gi_base_info_unref(GI_BASE_INFO(p0));
        if (p1) gi_base_info_unref(GI_BASE_INFO(p1));
        return;
    }
    GIArgument a;
    memset(&a, 0, sizeof(a));
    switch (etag) {
        case GI_TYPE_TAG_BOOLEAN: a.v_boolean = GPOINTER_TO_INT(data) != 0; break;
        case GI_TYPE_TAG_INT8: a.v_int8 = (int8_t)GPOINTER_TO_INT(data); break;
        case GI_TYPE_TAG_UINT8: a.v_uint8 = (uint8_t)GPOINTER_TO_UINT(data); break;
        case GI_TYPE_TAG_INT16: a.v_int16 = (int16_t)GPOINTER_TO_INT(data); break;
        case GI_TYPE_TAG_UINT16: a.v_uint16 = (uint16_t)GPOINTER_TO_UINT(data); break;
        case GI_TYPE_TAG_INT32: a.v_int32 = GPOINTER_TO_INT(data); break;
        case GI_TYPE_TAG_UINT32:
        case GI_TYPE_TAG_UNICHAR: a.v_uint32 = GPOINTER_TO_UINT(data); break;
        case GI_TYPE_TAG_INT64:
            a.v_int64 = data ? *(const int64_t*)data : 0;
            warn_unsafe_i64(a.v_int64);
            break;
        case GI_TYPE_TAG_UINT64:
            a.v_uint64 = data ? *(const uint64_t*)data : 0;
            warn_unsafe_u64(a.v_uint64);
            break;
        case GI_TYPE_TAG_FLOAT:
            a.v_float = data ? *(const float*)data : 0.0f;
            break;
        case GI_TYPE_TAG_DOUBLE:
            a.v_double = data ? *(const double*)data : 0.0;
            break;
        case GI_TYPE_TAG_UTF8:
        case GI_TYPE_TAG_FILENAME: a.v_string = (char*)data; break;
        case GI_TYPE_TAG_INTERFACE: {
            GIBaseInfo* iface = gi_type_info_get_interface(elem_tinfo);
            if (iface && (GI_IS_ENUM_INFO(iface) || GI_IS_FLAGS_INFO(iface))) {
                a.v_int = GPOINTER_TO_INT(data);
            } else {
                a.v_pointer = data;
            }
            if (iface) gi_base_info_unref(iface);
            break;
        }
        default:
            a.v_pointer = data;
            break;
    }
    gi_arg_to_bridge_val(&a, elem_tinfo, elem_transfer, out);
}

static int64_t bval_key_as_i64(const GiBridgeVal* v) {
    if (v && v->tag == GI_BVAL_STRING && v->str_val) return (int64_t)strtoll(v->str_val, NULL, 10);
    return bval_as_i64(v);
}

static uint64_t bval_key_as_u64(const GiBridgeVal* v) {
    if (v && v->tag == GI_BVAL_STRING && v->str_val) return (uint64_t)strtoull(v->str_val, NULL, 10);
    return bval_as_u64(v);
}

static gpointer bval_to_gptr_elem(const GiBridgeVal* v, GITypeInfo* elem_tinfo, bool dup_strings) {
    if (!elem_tinfo || !v || v->tag == GI_BVAL_NULL || v->tag == GI_BVAL_VOID) return NULL;
    GITypeTag etag = gi_type_info_get_tag(elem_tinfo);
    switch (etag) {
        case GI_TYPE_TAG_BOOLEAN: return GINT_TO_POINTER(bval_key_as_i64(v) != 0 ? 1 : 0);
        case GI_TYPE_TAG_INT8:
        case GI_TYPE_TAG_INT16:
        case GI_TYPE_TAG_INT32: return GINT_TO_POINTER((gint)bval_key_as_i64(v));
        case GI_TYPE_TAG_UINT8:
        case GI_TYPE_TAG_UINT16:
        case GI_TYPE_TAG_UINT32:
        case GI_TYPE_TAG_UNICHAR: return GUINT_TO_POINTER((guint)bval_key_as_u64(v));
        case GI_TYPE_TAG_INT64: {
            int64_t* p = g_new(int64_t, 1);
            *p = bval_key_as_i64(v);
            return p;
        }
        case GI_TYPE_TAG_UINT64: {
            uint64_t* p = g_new(uint64_t, 1);
            *p = bval_key_as_u64(v);
            return p;
        }
        case GI_TYPE_TAG_FLOAT: {
            float* p = g_new(float, 1);
            *p = (float)bval_as_f64(v);
            return p;
        }
        case GI_TYPE_TAG_DOUBLE: {
            double* p = g_new(double, 1);
            *p = bval_as_f64(v);
            return p;
        }
        case GI_TYPE_TAG_GTYPE: return GSIZE_TO_POINTER((GType)bval_key_as_u64(v));
        case GI_TYPE_TAG_UTF8:
        case GI_TYPE_TAG_FILENAME:
            if (v->tag == GI_BVAL_STRING && v->str_val) {
                return dup_strings ? (gpointer)g_strdup(v->str_val) : (gpointer)v->str_val;
            }
            return NULL;
        case GI_TYPE_TAG_INTERFACE: {
            GIBaseInfo* iface = gi_type_info_get_interface(elem_tinfo);
            if (iface) {
                if (GI_IS_FLAGS_INFO(iface)) {
                    gi_base_info_unref(iface);
                    return GUINT_TO_POINTER((guint)bval_key_as_u64(v));
                }
                if (GI_IS_ENUM_INFO(iface)) {
                    gi_base_info_unref(iface);
                    return GINT_TO_POINTER((gint)bval_key_as_i64(v));
                }
                if (!v->ptr_val) {
                    gi_base_info_unref(iface);
                    return NULL;
                }
                if (dup_strings) {
                    if (GI_IS_STRUCT_INFO(iface) || GI_IS_UNION_INFO(iface)) {
                        GType gt = gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(iface));
                        if (gt != G_TYPE_INVALID && gt != G_TYPE_NONE && g_type_is_a(gt, G_TYPE_BOXED)) {
                            gi_base_info_unref(iface);
                            return g_boxed_copy(gt, v->ptr_val);
                        }
                    } else if ((GI_IS_OBJECT_INFO(iface) || GI_IS_INTERFACE_INFO(iface)) && G_IS_OBJECT(v->ptr_val)) {
                        gi_base_info_unref(iface);
                        return g_object_ref(v->ptr_val);
                    }
                }
                gi_base_info_unref(iface);
            }
            return v->ptr_val;
        }
        default:
            return v->ptr_val;
    }
}

static void collection_arg_to_bval(const GIArgument* arg,
                                   GITypeTag tag,
                                   GITransfer transfer,
                                   GIArrayType arr_type,
                                   bool is_zero_terminated,
                                   ssize_t fixed_size,
                                   GITypeInfo* elem_tinfo,
                                   GITypeInfo* val_tinfo,
                                   size_t array_len,
                                   GiBridgeVal* out) {
    memset(out, 0, sizeof(*out));
    if (!arg->v_pointer) {
        if (tag == GI_TYPE_TAG_GLIST || tag == GI_TYPE_TAG_GSLIST) {
            out->tag = GI_BVAL_LIST;
            out->ptr_val = NULL;
            out->len = 0;
            out->owned = false;
            return;
        }
        if (tag == GI_TYPE_TAG_ARRAY && arr_type == GI_ARRAY_TYPE_C &&
            !is_zero_terminated && fixed_size < 0) {
            if (elem_tinfo && (gi_type_info_get_tag(elem_tinfo) == GI_TYPE_TAG_UINT8 ||
                               gi_type_info_get_tag(elem_tinfo) == GI_TYPE_TAG_INT8)) {
                out->tag = GI_BVAL_BYTES;
            } else {
                out->tag = GI_BVAL_LIST;
            }
            out->ptr_val = NULL;
            out->len = 0;
            out->owned = false;
            return;
        }
        out->tag = GI_BVAL_NULL;
        return;
    }

    GITransfer elem_tr = (transfer == GI_TRANSFER_EVERYTHING) ? GI_TRANSFER_EVERYTHING : GI_TRANSFER_NOTHING;

    if (tag == GI_TYPE_TAG_GLIST) {
        GList* list = (GList*)arg->v_pointer;
        guint n = g_list_length(list);
        GiBridgeVal* items = n > 0 ? g_new0(GiBridgeVal, n) : NULL;
        guint i = 0;
        for (GList* l = list; l && i < n; l = l->next, ++i) {
            gptr_elem_to_bval(l->data, elem_tinfo, elem_tr, &items[i]);
        }
        if (transfer == GI_TRANSFER_CONTAINER || transfer == GI_TRANSFER_EVERYTHING) {
            g_list_free(list);
        }
        out->tag = GI_BVAL_LIST;
        out->ptr_val = items;
        out->len = n;
        out->owned = true;
        return;
    }

    if (tag == GI_TYPE_TAG_GSLIST) {
        GSList* list = (GSList*)arg->v_pointer;
        guint n = g_slist_length(list);
        GiBridgeVal* items = n > 0 ? g_new0(GiBridgeVal, n) : NULL;
        guint i = 0;
        for (GSList* l = list; l && i < n; l = l->next, ++i) {
            gptr_elem_to_bval(l->data, elem_tinfo, elem_tr, &items[i]);
        }
        if (transfer == GI_TRANSFER_CONTAINER || transfer == GI_TRANSFER_EVERYTHING) {
            g_slist_free(list);
        }
        out->tag = GI_BVAL_LIST;
        out->ptr_val = items;
        out->len = n;
        out->owned = true;
        return;
    }

    if (tag == GI_TYPE_TAG_GHASH) {
        GHashTable* ht = (GHashTable*)arg->v_pointer;
        guint n = g_hash_table_size(ht);
        GiBridgeVal* pairs = n > 0 ? g_new0(GiBridgeVal, (size_t)n * 2) : NULL;
        GHashTableIter iter;
        gpointer k = NULL, v = NULL;
        g_hash_table_iter_init(&iter, ht);
        guint i = 0;
        while (g_hash_table_iter_next(&iter, &k, &v) && i < n) {
            gptr_elem_to_bval(k, elem_tinfo, GI_TRANSFER_NOTHING, &pairs[i * 2]);
            gptr_elem_to_bval(v, val_tinfo, GI_TRANSFER_NOTHING, &pairs[i * 2 + 1]);
            i++;
        }
        if (transfer == GI_TRANSFER_EVERYTHING || transfer == GI_TRANSFER_CONTAINER) {
            g_hash_table_unref(ht);
        }
        out->tag = GI_BVAL_HASH;
        out->ptr_val = pairs;
        out->len = i;
        out->owned = true;
        return;
    }

    /* GI_TYPE_TAG_ARRAY */
    if (arr_type == GI_ARRAY_TYPE_BYTE_ARRAY) {
        GByteArray* ba = (GByteArray*)arg->v_pointer;
        out->tag = GI_BVAL_BYTES;
        out->len = ba->len;
        if (ba->len > 0 && ba->data) {
            out->ptr_val = g_malloc(ba->len);
            memcpy(out->ptr_val, ba->data, ba->len);
            out->owned = true;
        }
        if (transfer == GI_TRANSFER_EVERYTHING) {
            g_byte_array_unref(ba);
        }
        return;
    }

    if (arr_type == GI_ARRAY_TYPE_PTR_ARRAY) {
        GPtrArray* pa = (GPtrArray*)arg->v_pointer;
        guint n = pa->len;
        GiBridgeVal* items = n > 0 ? g_new0(GiBridgeVal, n) : NULL;
        for (guint i = 0; i < n; ++i) {
            gptr_elem_to_bval(g_ptr_array_index(pa, i), elem_tinfo, elem_tr, &items[i]);
        }
        if (transfer == GI_TRANSFER_CONTAINER || transfer == GI_TRANSFER_EVERYTHING) {
            g_ptr_array_unref(pa);
        }
        out->tag = GI_BVAL_LIST;
        out->ptr_val = items;
        out->len = n;
        out->owned = true;
        return;
    }

    if (arr_type == GI_ARRAY_TYPE_ARRAY) {
        GArray* ga = (GArray*)arg->v_pointer;
        guint n = ga->len;
        size_t esz = g_array_get_element_size(ga);
        GiBridgeVal* items = n > 0 ? g_new0(GiBridgeVal, n) : NULL;
        for (guint i = 0; i < n; ++i) {
            c_elem_ptr_to_bval((const uint8_t*)ga->data + (size_t)i * esz, elem_tinfo, elem_tr, &items[i]);
        }
        if (transfer == GI_TRANSFER_CONTAINER || transfer == GI_TRANSFER_EVERYTHING) {
            g_array_unref(ga);
        }
        out->tag = GI_BVAL_LIST;
        out->ptr_val = items;
        out->len = n;
        out->owned = true;
        return;
    }

    /* GI_ARRAY_TYPE_C */
    GITypeTag etag = elem_tinfo ? gi_type_info_get_tag(elem_tinfo) : GI_TYPE_TAG_VOID;
    size_t len = array_len;
    if (len == 0 && fixed_size > 0) {
        len = (size_t)fixed_size;
    }
    if (etag == GI_TYPE_TAG_UTF8 || etag == GI_TYPE_TAG_FILENAME) {
        if (is_zero_terminated || len == 0) {
            out->tag = GI_BVAL_STRV;
            out->ptr_val = (transfer == GI_TRANSFER_EVERYTHING)
                ? arg->v_pointer
                : (void*)g_strdupv((char**)arg->v_pointer);
            out->owned = true;
            return;
        }
    }
    if (etag == GI_TYPE_TAG_UNICHAR) {
        const gunichar* up = (const gunichar*)arg->v_pointer;
        if (len == 0 && is_zero_terminated) {
            while (len < 65536 && up[len] != 0) len++;
        }
        char* utf8 = g_ucs4_to_utf8(up, (glong)len, NULL, NULL, NULL);
        if (transfer == GI_TRANSFER_EVERYTHING || transfer == GI_TRANSFER_CONTAINER) {
            g_free(arg->v_pointer);
        }
        out->tag = GI_BVAL_STRING;
        out->str_val = utf8 ? utf8 : g_strdup("");
        out->len = strlen(out->str_val);
        out->owned = true;
        return;
    }
    if (etag == GI_TYPE_TAG_UINT8 || etag == GI_TYPE_TAG_INT8) {
        if (len == 0 && is_zero_terminated) {
            const uint8_t* bp = (const uint8_t*)arg->v_pointer;
            while (len < 65536 && bp[len] != 0) len++;
        }
        out->tag = GI_BVAL_BYTES;
        out->len = len;
        if (transfer == GI_TRANSFER_EVERYTHING) {
            out->ptr_val = arg->v_pointer;
            out->owned = true;
        } else if (len > 0) {
            void* copy = g_malloc(len);
            memcpy(copy, arg->v_pointer, len);
            out->ptr_val = copy;
            out->owned = true;
        }
        return;
    }

    size_t esz = gi_elem_byte_size_info(elem_tinfo, etag);
    if (len == 0 && is_zero_terminated) {
        const uint8_t* p = (const uint8_t*)arg->v_pointer;
        while (len < 65536) {
            bool all_zero = true;
            for (size_t b = 0; b < esz; ++b) {
                if (p[len * esz + b] != 0) {
                    all_zero = false;
                    break;
                }
            }
            if (all_zero) break;
            len++;
        }
    }
    GiBridgeVal* items = len > 0 ? g_new0(GiBridgeVal, len) : NULL;
    for (size_t i = 0; i < len; ++i) {
        c_elem_ptr_to_bval((const uint8_t*)arg->v_pointer + i * esz, elem_tinfo, elem_tr, &items[i]);
    }
    if (transfer == GI_TRANSFER_EVERYTHING || transfer == GI_TRANSFER_CONTAINER) {
        g_free(arg->v_pointer);
    }
    out->tag = GI_BVAL_LIST;
    out->ptr_val = items;
    out->len = len;
    out->owned = true;
}

typedef struct TempCleanup {
    void* ptr;
    GDestroyNotify fn;
} TempCleanup;

static void add_cleanup(TempCleanup* arr, size_t* n, size_t cap, void* ptr, GDestroyNotify fn) {
    if (ptr && fn && *n < cap) {
        arr[*n].ptr = ptr;
        arr[*n].fn = fn;
        (*n)++;
    }
}

static void free_temp_gvalue(gpointer p) {
    GValue* gv = (GValue*)p;
    if (gv) {
        if (G_IS_VALUE(gv)) g_value_unset(gv);
        g_free(gv);
    }
}

typedef struct TempGValueArray {
    GValue* arr;
    size_t len;
} TempGValueArray;

static void free_temp_gvalue_array(gpointer p) {
    TempGValueArray* t = (TempGValueArray*)p;
    if (!t) return;
    if (t->arr) {
        for (size_t i = 0; i < t->len; ++i) {
            if (G_IS_VALUE(&t->arr[i])) g_value_unset(&t->arr[i]);
        }
        g_free(t->arr);
    }
    g_free(t);
}

static void* bval_to_c_collection(const GiBridgeVal* v,
                                  const GiCompiledArg* ca,
                                  size_t* out_len,
                                  TempCleanup* cleanups,
                                  size_t* n_cleanups,
                                  size_t max_cleanups) {
    if (out_len) *out_len = 0;
    if (!v || v->tag == GI_BVAL_NULL || v->tag == GI_BVAL_VOID) return NULL;
    bool transfer_full = (ca->transfer == GI_TRANSFER_EVERYTHING);
    bool transfer_container = (ca->transfer == GI_TRANSFER_CONTAINER);

    if (ca->tag == GI_TYPE_TAG_GLIST && v->tag == GI_BVAL_LIST) {
        const GiBridgeVal* items = (const GiBridgeVal*)v->ptr_val;
        GList* list = NULL;
        for (size_t i = 0; i < v->len; ++i) {
            list = g_list_prepend(list, bval_to_gptr_elem(&items[i], ca->elem_type_info, transfer_full));
        }
        list = g_list_reverse(list);
        if (!transfer_full && !transfer_container) {
            add_cleanup(cleanups, n_cleanups, max_cleanups, list, (GDestroyNotify)g_list_free);
        }
        if (out_len) *out_len = v->len;
        return list;
    }

    if (ca->tag == GI_TYPE_TAG_GSLIST && v->tag == GI_BVAL_LIST) {
        const GiBridgeVal* items = (const GiBridgeVal*)v->ptr_val;
        GSList* list = NULL;
        for (size_t i = 0; i < v->len; ++i) {
            list = g_slist_prepend(list, bval_to_gptr_elem(&items[i], ca->elem_type_info, transfer_full));
        }
        list = g_slist_reverse(list);
        if (!transfer_full && !transfer_container) {
            add_cleanup(cleanups, n_cleanups, max_cleanups, list, (GDestroyNotify)g_slist_free);
        }
        if (out_len) *out_len = v->len;
        return list;
    }

    if (ca->tag == GI_TYPE_TAG_GHASH && v->tag == GI_BVAL_HASH) {
        GITypeTag ktag = ca->elem_type_info ? gi_type_info_get_tag(ca->elem_type_info) : GI_TYPE_TAG_UTF8;
        GITypeTag vtag = ca->val_type_info ? gi_type_info_get_tag(ca->val_type_info) : GI_TYPE_TAG_UTF8;
        bool k_str = (ktag == GI_TYPE_TAG_UTF8 || ktag == GI_TYPE_TAG_FILENAME);
        bool v_str = (vtag == GI_TYPE_TAG_UTF8 || vtag == GI_TYPE_TAG_FILENAME);
        bool k_heap = k_str || ktag == GI_TYPE_TAG_INT64 || ktag == GI_TYPE_TAG_UINT64 ||
                      ktag == GI_TYPE_TAG_FLOAT || ktag == GI_TYPE_TAG_DOUBLE;
        bool v_heap = v_str || vtag == GI_TYPE_TAG_INT64 || vtag == GI_TYPE_TAG_UINT64 ||
                      vtag == GI_TYPE_TAG_FLOAT || vtag == GI_TYPE_TAG_DOUBLE;
        GHashFunc hfn = g_direct_hash;
        GEqualFunc efn = g_direct_equal;
        if (k_str) { hfn = g_str_hash; efn = g_str_equal; }
        else if (ktag == GI_TYPE_TAG_INT64 || ktag == GI_TYPE_TAG_UINT64) { hfn = g_int64_hash; efn = g_int64_equal; }
        else if (ktag == GI_TYPE_TAG_DOUBLE) { hfn = g_double_hash; efn = g_double_equal; }
        GHashTable* ht = g_hash_table_new_full(
            hfn, efn,
            k_heap ? g_free : NULL,
            v_heap ? g_free : NULL);
        const GiBridgeVal* pairs = (const GiBridgeVal*)v->ptr_val;
        for (size_t i = 0; i < v->len; ++i) {
            gpointer kp = bval_to_gptr_elem(&pairs[i * 2], ca->elem_type_info, k_str);
            gpointer vp = bval_to_gptr_elem(&pairs[i * 2 + 1], ca->val_type_info, v_str);
            g_hash_table_insert(ht, kp, vp);
        }
        if (!transfer_full && !transfer_container) {
            add_cleanup(cleanups, n_cleanups, max_cleanups, ht, (GDestroyNotify)g_hash_table_unref);
        }
        if (out_len) *out_len = v->len;
        return ht;
    }

    if (ca->tag == GI_TYPE_TAG_ARRAY) {
        if (ca->elem_tag == GI_TYPE_TAG_UNICHAR && v->tag == GI_BVAL_STRING) {
            glong nchars = 0;
            gunichar* ucs = v->str_val ? g_utf8_to_ucs4(v->str_val, -1, NULL, &nchars, NULL) : NULL;
            size_t cnt = (ucs && nchars > 0) ? (size_t)nchars : 0;
            if (ca->array_type == GI_ARRAY_TYPE_ARRAY) {
                GArray* ga = g_array_sized_new(ca->is_zero_terminated ? TRUE : FALSE, TRUE, sizeof(gunichar), (guint)cnt);
                if (cnt > 0) g_array_append_vals(ga, ucs, (guint)cnt);
                g_free(ucs);
                if (!transfer_full && !transfer_container) {
                    add_cleanup(cleanups, n_cleanups, max_cleanups, ga, (GDestroyNotify)g_array_unref);
                }
                if (out_len) *out_len = cnt;
                return ga;
            }
            if (!transfer_full && !transfer_container && ucs) {
                add_cleanup(cleanups, n_cleanups, max_cleanups, ucs, g_free);
            }
            if (out_len) *out_len = cnt;
            return ucs;
        }
        if ((ca->elem_tag == GI_TYPE_TAG_INT16 || ca->elem_tag == GI_TYPE_TAG_UINT16) &&
            v->tag == GI_BVAL_STRING && v->str_val) {
            glong n16 = 0;
            gunichar2* u16 = g_utf8_to_utf16(v->str_val, -1, NULL, &n16, NULL);
            size_t cnt = (u16 && n16 > 0) ? (size_t)n16 : 0;
            if (!transfer_full && !transfer_container && u16) {
                add_cleanup(cleanups, n_cleanups, max_cleanups, u16, g_free);
            }
            if (out_len) *out_len = cnt;
            return u16;
        }
        if (ca->array_type == GI_ARRAY_TYPE_BYTE_ARRAY && v->tag == GI_BVAL_BYTES) {
            GByteArray* ba = g_byte_array_sized_new((guint)v->len);
            if (v->len > 0 && v->ptr_val) {
                g_byte_array_append(ba, (const guint8*)v->ptr_val, (guint)v->len);
            }
            if (!transfer_full) {
                add_cleanup(cleanups, n_cleanups, max_cleanups, ba, (GDestroyNotify)g_byte_array_unref);
            }
            if (out_len) *out_len = v->len;
            return ba;
        }
        if (ca->array_type == GI_ARRAY_TYPE_PTR_ARRAY && v->tag == GI_BVAL_LIST) {
            const GiBridgeVal* items = (const GiBridgeVal*)v->ptr_val;
            GPtrArray* pa = g_ptr_array_sized_new((guint)v->len);
            for (size_t i = 0; i < v->len; ++i) {
                g_ptr_array_add(pa, bval_to_gptr_elem(&items[i], ca->elem_type_info, transfer_full));
            }
            if (!transfer_full && !transfer_container) {
                add_cleanup(cleanups, n_cleanups, max_cleanups, pa, (GDestroyNotify)g_ptr_array_unref);
            }
            if (out_len) *out_len = v->len;
            return pa;
        }
        if (v->tag == GI_BVAL_LIST) {
            const GiBridgeVal* items = (const GiBridgeVal*)v->ptr_val;
            size_t esz = gi_elem_byte_size_info(ca->elem_type_info, ca->elem_tag);
            size_t alloc_n = v->len + (ca->is_zero_terminated ? 1 : 0);
            uint8_t* buf = g_malloc0(alloc_n > 0 ? alloc_n * esz : esz);

            bool elem_is_iface = (ca->elem_tag == GI_TYPE_TAG_INTERFACE && ca->elem_type_info != NULL);
            bool elem_is_ptr = elem_is_iface ? (gi_type_info_is_pointer(ca->elem_type_info) != FALSE) : true;
            GIBaseInfo* elem_iface = elem_is_iface ? gi_type_info_get_interface(ca->elem_type_info) : NULL;
            bool elem_is_enum = elem_iface && (GI_IS_ENUM_INFO(elem_iface) || GI_IS_FLAGS_INFO(elem_iface));
            bool elem_is_struct = elem_iface && (GI_IS_STRUCT_INFO(elem_iface) || GI_IS_UNION_INFO(elem_iface));
            GType elem_gtype = (elem_iface && GI_IS_REGISTERED_TYPE_INFO(elem_iface))
                ? gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(elem_iface))
                : G_TYPE_INVALID;
            bool elem_is_gvalue = elem_is_struct && elem_gtype == G_TYPE_VALUE;
            bool has_byval_gvalues = elem_is_gvalue && !elem_is_ptr;

            for (size_t i = 0; i < v->len; ++i) {
                uint8_t* slot = buf + i * esz;
                const GiBridgeVal* it = &items[i];
                switch (ca->elem_tag) {
                    case GI_TYPE_TAG_BOOLEAN: *(gboolean*)slot = bval_as_i64(it) != 0 ? TRUE : FALSE; break;
                    case GI_TYPE_TAG_INT8: *(int8_t*)slot = (int8_t)bval_as_i64(it); break;
                    case GI_TYPE_TAG_UINT8: *(uint8_t*)slot = (uint8_t)bval_as_u64(it); break;
                    case GI_TYPE_TAG_INT16: *(int16_t*)slot = (int16_t)bval_as_i64(it); break;
                    case GI_TYPE_TAG_UINT16: *(uint16_t*)slot = (uint16_t)bval_as_u64(it); break;
                    case GI_TYPE_TAG_INT32: *(int32_t*)slot = (int32_t)bval_as_i64(it); break;
                    case GI_TYPE_TAG_UINT32: *(uint32_t*)slot = (uint32_t)bval_as_u64(it); break;
                    case GI_TYPE_TAG_UNICHAR:
                        if (it->tag == GI_BVAL_STRING && it->str_val && it->str_val[0]) {
                            *(uint32_t*)slot = (uint32_t)g_utf8_get_char(it->str_val);
                        } else {
                            *(uint32_t*)slot = (uint32_t)bval_as_u64(it);
                        }
                        break;
                    case GI_TYPE_TAG_INT64: *(int64_t*)slot = bval_as_i64(it); break;
                    case GI_TYPE_TAG_UINT64: *(uint64_t*)slot = bval_as_u64(it); break;
                    case GI_TYPE_TAG_FLOAT: *(float*)slot = (float)bval_as_f64(it); break;
                    case GI_TYPE_TAG_DOUBLE: *(double*)slot = bval_as_f64(it); break;
                    case GI_TYPE_TAG_GTYPE: *(GType*)slot = (GType)bval_as_u64(it); break;
                    case GI_TYPE_TAG_UTF8:
                    case GI_TYPE_TAG_FILENAME:
                        *(char**)slot = (it->tag == GI_BVAL_STRING && it->str_val)
                            ? (transfer_full ? g_strdup(it->str_val) : it->str_val)
                            : NULL;
                        break;
                    case GI_TYPE_TAG_INTERFACE:
                        if (elem_is_enum) {
                            *(int*)slot = (int)bval_as_i64(it);
                        } else if (has_byval_gvalues) {
                            GValue* dst_gv = (GValue*)slot;
                            if (it->tag == GI_BVAL_BOXED && it->gtype_val == (uint64_t)G_TYPE_VALUE) {
                                if (it->ptr_val && G_IS_VALUE((const GValue*)it->ptr_val)) {
                                    g_value_init(dst_gv, G_VALUE_TYPE((const GValue*)it->ptr_val));
                                    g_value_copy((const GValue*)it->ptr_val, dst_gv);
                                } else {
                                    for (size_t k = 0; k < i; ++k) {
                                        if (G_IS_VALUE(&((GValue*)buf)[k])) g_value_unset(&((GValue*)buf)[k]);
                                    }
                                    g_free(buf);
                                    if (elem_iface) gi_base_info_unref(elem_iface);
                                    if (out_len) *out_len = (size_t)-1;
                                    return NULL;
                                }
                            } else {
                                bval_to_auto_gvalue(it, dst_gv);
                            }
                        } else if (elem_is_gvalue && elem_is_ptr) {
                            if (it->tag == GI_BVAL_BOXED && it->gtype_val == (uint64_t)G_TYPE_VALUE && it->ptr_val) {
                                *(void**)slot = transfer_full
                                    ? g_boxed_copy(G_TYPE_VALUE, it->ptr_val)
                                    : it->ptr_val;
                            } else if (it->tag == GI_BVAL_NULL || it->tag == GI_BVAL_VOID) {
                                *(void**)slot = NULL;
                            } else {
                                GValue* tmp_gv = g_new0(GValue, 1);
                                bval_to_auto_gvalue(it, tmp_gv);
                                if (!transfer_full) {
                                    add_cleanup(cleanups, n_cleanups, max_cleanups, tmp_gv, free_temp_gvalue);
                                }
                                *(void**)slot = tmp_gv;
                            }
                        } else if (elem_is_struct && !elem_is_ptr) {
                            if (it->ptr_val && esz > 0) {
                                if (transfer_full && elem_gtype != G_TYPE_INVALID && elem_gtype != G_TYPE_NONE &&
                                    g_type_is_a(elem_gtype, G_TYPE_BOXED)) {
                                    void* copied = g_boxed_copy(elem_gtype, it->ptr_val);
                                    if (copied) {
                                        memcpy(slot, copied, esz);
                                        g_free(copied);
                                    }
                                } else {
                                    memcpy(slot, it->ptr_val, esz);
                                }
                            }
                        } else if (elem_is_struct && elem_is_ptr && transfer_full && it->ptr_val &&
                                   elem_gtype != G_TYPE_INVALID && elem_gtype != G_TYPE_NONE &&
                                   g_type_is_a(elem_gtype, G_TYPE_BOXED)) {
                            *(void**)slot = g_boxed_copy(elem_gtype, it->ptr_val);
                        } else if (transfer_full && it->ptr_val && elem_iface &&
                                   (GI_IS_OBJECT_INFO(elem_iface) || GI_IS_INTERFACE_INFO(elem_iface)) &&
                                   G_IS_OBJECT(it->ptr_val)) {
                            *(void**)slot = g_object_ref(it->ptr_val);
                        } else {
                            *(void**)slot = it->ptr_val;
                        }
                        break;
                    case GI_TYPE_TAG_ARRAY:
                        if (transfer_full && it->tag == GI_BVAL_STRV && it->ptr_val) {
                            *(void**)slot = (void*)g_strdupv((char**)it->ptr_val);
                        } else if (transfer_full && it->tag == GI_BVAL_BYTES && it->ptr_val && it->len > 0) {
                            void* dup = g_malloc(it->len);
                            memcpy(dup, it->ptr_val, it->len);
                            *(void**)slot = dup;
                        } else {
                            *(void**)slot = it->ptr_val;
                        }
                        break;
                    default:
                        *(void**)slot = it->ptr_val;
                        break;
                }
            }
            if (elem_iface) gi_base_info_unref(elem_iface);
            if (ca->array_type == GI_ARRAY_TYPE_ARRAY) {
                GArray* ga = g_array_sized_new(ca->is_zero_terminated ? TRUE : FALSE, TRUE, (guint)esz, (guint)v->len);
                if (v->len > 0) g_array_append_vals(ga, buf, (guint)v->len);
                g_free(buf);
                if (!transfer_full && !transfer_container) {
                    add_cleanup(cleanups, n_cleanups, max_cleanups, ga, (GDestroyNotify)g_array_unref);
                }
                if (out_len) *out_len = v->len;
                return ga;
            }
            if (!transfer_full && !transfer_container) {
                if (has_byval_gvalues) {
                    TempGValueArray* t = g_new0(TempGValueArray, 1);
                    t->arr = (GValue*)buf;
                    t->len = v->len;
                    add_cleanup(cleanups, n_cleanups, max_cleanups, t, free_temp_gvalue_array);
                } else {
                    add_cleanup(cleanups, n_cleanups, max_cleanups, buf, g_free);
                }
            }
            if (out_len) *out_len = v->len;
            return buf;
        }
    }
    return v->ptr_val;
}

static void write_bval_to_c_ptr(void* dest_ptr, const GiBridgeVal* v, const GiCompiledArg* ca);

static void bridge_generic_cb_ffi_callback(ffi_cif* cif, void* ret, void** ffi_args, void* user_data) {
    (void)cif;
    BridgeGenericCbData* gd = (BridgeGenericCbData*)user_data;
    if (!gd || gd->destroyed || !gd->cb || !gd->cb_info) return;

    GiBridgeVal in_bvals[32];
    GiCompiledArg cargs[32];
    memset(cargs, 0, sizeof(cargs));
    size_t n_in_js = 0;
    size_t n_out_params = 0;
    unsigned int n_args = gd->n_args < 32 ? gd->n_args : 32;
    /* Pass 1: collect metadata and detect array length args */
    for (unsigned int i = 0; i < n_args; ++i) {
        GiCompiledArg* ca = &cargs[i];
        ca->len_arg_idx = -1;
        ca->fixed_size = -1;
        if ((int8_t)i == gd->closure_arg_idx) continue;
        GIArgInfo* ainfo = gi_callable_info_get_arg(gd->cb_info, i);
        ca->dir = gi_arg_info_get_direction(ainfo);
        ca->transfer = gi_arg_info_get_ownership_transfer(ainfo);
        GITypeInfo* tinfo = gi_arg_info_get_type_info(ainfo);
        classify_type_info(tinfo, &ca->tag, &ca->iface_kind, &ca->iface_gtype,
                           &ca->iface_full_name, &ca->elem_tag, NULL);
        if (ca->tag == GI_TYPE_TAG_ARRAY) {
            ca->array_type = gi_type_info_get_array_type(tinfo);
            ca->is_zero_terminated = gi_type_info_is_zero_terminated(tinfo) != FALSE;
            size_t fsz = 0;
            ca->fixed_size = gi_type_info_get_array_fixed_size(tinfo, &fsz) ? (ssize_t)fsz : -1;
            ca->elem_type_info = gi_type_info_get_param_type(tinfo, 0);
            unsigned int lidx = 0;
            if (gi_type_info_get_array_length_index(tinfo, &lidx) && lidx < n_args) {
                ca->len_arg_idx = (int8_t)lidx;
            }
        } else if (ca->tag == GI_TYPE_TAG_GLIST || ca->tag == GI_TYPE_TAG_GSLIST) {
            ca->elem_type_info = gi_type_info_get_param_type(tinfo, 0);
        } else if (ca->tag == GI_TYPE_TAG_GHASH) {
            ca->elem_type_info = gi_type_info_get_param_type(tinfo, 0);
            ca->val_type_info = gi_type_info_get_param_type(tinfo, 1);
        }
        gi_base_info_unref(GI_BASE_INFO(tinfo));
        gi_base_info_unref(GI_BASE_INFO(ainfo));
    }
    for (unsigned int i = 0; i < n_args; ++i) {
        if (cargs[i].len_arg_idx >= 0 && (unsigned int)cargs[i].len_arg_idx < n_args) {
            cargs[cargs[i].len_arg_idx].is_len_arg = true;
        }
    }
    /* Pass 2: marshal IN/INOUT arguments */
    for (unsigned int i = 0; i < n_args; ++i) {
        if ((int8_t)i == gd->closure_arg_idx) continue;
        GiCompiledArg* ca = &cargs[i];
        if (ca->is_len_arg) continue;
        if (ca->dir == GI_DIRECTION_OUT || ca->dir == GI_DIRECTION_INOUT) {
            n_out_params++;
        }
        if ((ca->dir == GI_DIRECTION_IN || ca->dir == GI_DIRECTION_INOUT) && n_in_js < 32) {
            GIArgInfo* ainfo = gi_callable_info_get_arg(gd->cb_info, i);
            GITypeInfo* tinfo = gi_arg_info_get_type_info(ainfo);
            void* raw = ffi_args ? ffi_args[i] : NULL;
            if (ca->dir == GI_DIRECTION_INOUT && raw) raw = *(void**)raw;
            GIArgument ga;
            memset(&ga, 0, sizeof(ga));
            if (raw) {
                switch (ca->tag) {
                    case GI_TYPE_TAG_BOOLEAN: ga.v_boolean = (*(gboolean*)raw) != 0; break;
                    case GI_TYPE_TAG_INT8: ga.v_int8 = *(int8_t*)raw; break;
                    case GI_TYPE_TAG_UINT8: ga.v_uint8 = *(uint8_t*)raw; break;
                    case GI_TYPE_TAG_INT16: ga.v_int16 = *(int16_t*)raw; break;
                    case GI_TYPE_TAG_UINT16: ga.v_uint16 = *(uint16_t*)raw; break;
                    case GI_TYPE_TAG_INT32: ga.v_int32 = *(int32_t*)raw; break;
                    case GI_TYPE_TAG_UINT32:
                    case GI_TYPE_TAG_UNICHAR: ga.v_uint32 = *(uint32_t*)raw; break;
                    case GI_TYPE_TAG_INT64: ga.v_int64 = *(int64_t*)raw; break;
                    case GI_TYPE_TAG_UINT64: ga.v_uint64 = *(uint64_t*)raw; break;
                    case GI_TYPE_TAG_FLOAT: ga.v_float = *(float*)raw; break;
                    case GI_TYPE_TAG_DOUBLE: ga.v_double = *(double*)raw; break;
                    case GI_TYPE_TAG_UTF8:
                    case GI_TYPE_TAG_FILENAME: ga.v_string = *(char**)raw; break;
                    case GI_TYPE_TAG_INTERFACE:
                        if (ca->iface_kind == GI_IFACE_ENUM) ga.v_int = *(int*)raw;
                        else ga.v_pointer = *(void**)raw;
                        break;
                    default: ga.v_pointer = *(void**)raw; break;
                }
            }
            if (ca->tag == GI_TYPE_TAG_ARRAY || ca->tag == GI_TYPE_TAG_GLIST ||
                ca->tag == GI_TYPE_TAG_GSLIST || ca->tag == GI_TYPE_TAG_GHASH) {
                size_t arr_len = 0;
                if (ca->len_arg_idx >= 0 && ffi_args && ffi_args[ca->len_arg_idx]) {
                    const GiCompiledArg* lca = &cargs[ca->len_arg_idx];
                    void* lraw = ffi_args[ca->len_arg_idx];
                    if (lca->dir == GI_DIRECTION_INOUT && lraw) lraw = *(void**)lraw;
                    GIArgument la;
                    memset(&la, 0, sizeof(la));
                    switch (lca->tag) {
                        case GI_TYPE_TAG_INT8: la.v_int8 = *(int8_t*)lraw; break;
                        case GI_TYPE_TAG_UINT8: la.v_uint8 = *(uint8_t*)lraw; break;
                        case GI_TYPE_TAG_INT16: la.v_int16 = *(int16_t*)lraw; break;
                        case GI_TYPE_TAG_UINT16: la.v_uint16 = *(uint16_t*)lraw; break;
                        case GI_TYPE_TAG_INT32: la.v_int32 = *(int32_t*)lraw; break;
                        case GI_TYPE_TAG_UINT32: la.v_uint32 = *(uint32_t*)lraw; break;
                        case GI_TYPE_TAG_INT64: la.v_int64 = *(int64_t*)lraw; break;
                        case GI_TYPE_TAG_UINT64: la.v_uint64 = *(uint64_t*)lraw; break;
                        default: la.v_size = *(size_t*)lraw; break;
                    }
                    arr_len = get_gi_len_arg(&la, lca->tag);
                }
                collection_arg_to_bval(&ga, ca->tag, GI_TRANSFER_NOTHING,
                                       ca->array_type, ca->is_zero_terminated,
                                       ca->fixed_size, ca->elem_type_info,
                                       ca->val_type_info, arr_len, &in_bvals[n_in_js++]);
            } else if (gd->is_compare_func && ca->tag == GI_TYPE_TAG_VOID && ga.v_pointer && G_IS_OBJECT(ga.v_pointer)) {
                in_bvals[n_in_js].tag = GI_BVAL_GOBJECT;
                in_bvals[n_in_js].ptr_val = ga.v_pointer;
                in_bvals[n_in_js].gtype_val = (uint64_t)G_OBJECT_TYPE(ga.v_pointer);
                in_bvals[n_in_js].owned = false;
                n_in_js++;
            } else if (ca->tag == GI_TYPE_TAG_INTERFACE && ca->iface_kind == GI_IFACE_STRUCT &&
                       ca->iface_gtype != G_TYPE_VALUE && ga.v_pointer != NULL) {
                /* Borrow boxed pointer directly (no copy) so JS callbacks like callback_owned_boxed can mutate in place */
                memset(&in_bvals[n_in_js], 0, sizeof(GiBridgeVal));
                in_bvals[n_in_js].tag = GI_BVAL_BOXED;
                in_bvals[n_in_js].ptr_val = ga.v_pointer;
                in_bvals[n_in_js].gtype_val = (uint64_t)ca->iface_gtype;
                if (ca->iface_full_name) in_bvals[n_in_js].str_val = g_strdup(ca->iface_full_name);
                in_bvals[n_in_js].owned = false;
                n_in_js++;
            } else {
                gi_arg_to_bridge_val(&ga, tinfo, GI_TRANSFER_NOTHING, &in_bvals[n_in_js++]);
            }
            gi_base_info_unref(GI_BASE_INFO(tinfo));
            gi_base_info_unref(GI_BASE_INFO(ainfo));
        }
    }

    GiBridgeVal out_ret;
    memset(&out_ret, 0, sizeof(out_ret));
    GiBridgeVal out_vals[16];
    memset(out_vals, 0, sizeof(out_vals));
    size_t out_count = 0;
    GiBridgeGError gerr;
    memset(&gerr, 0, sizeof(gerr));

    bool ok = gd->cb(gd->userdata, NULL,
                     n_in_js > 0 ? in_bvals : NULL, n_in_js,
                     &out_ret, out_vals, 16, &out_count, &gerr);

    for (size_t k = 0; k < n_in_js; ++k) gi_bridge_val_clear(&in_bvals[k]);
    gi_bridge_gerror_clear(&gerr);

    if (ok && n_out_params > 0) {
        GiBridgeVal zero_val;
        memset(&zero_val, 0, sizeof(zero_val));
        zero_val.tag = GI_BVAL_NULL;

        if (gd->ret_tag != GI_TYPE_TAG_VOID) {
            if (out_count > 0) {
                gi_bridge_val_clear(&out_ret);
                out_ret = out_vals[0];
                memset(&out_vals[0], 0, sizeof(out_vals[0]));
            }
            size_t out_idx = 1;
            for (unsigned int i = 0; i < n_args; ++i) {
                if ((int8_t)i == gd->closure_arg_idx) continue;
                const GiCompiledArg* ca = &cargs[i];
                if (ca->dir == GI_DIRECTION_OUT || ca->dir == GI_DIRECTION_INOUT) {
                    void* dest = (ffi_args && ffi_args[i]) ? *(void**)ffi_args[i] : NULL;
                    const GiBridgeVal* src = (out_idx < out_count) ? &out_vals[out_idx++] : &zero_val;
                    write_bval_to_c_ptr(dest, src, ca);
                }
            }
        } else if (n_out_params == 1) {
            for (unsigned int i = 0; i < n_args; ++i) {
                if ((int8_t)i == gd->closure_arg_idx) continue;
                const GiCompiledArg* ca = &cargs[i];
                if (ca->dir == GI_DIRECTION_OUT || ca->dir == GI_DIRECTION_INOUT) {
                    void* dest = (ffi_args && ffi_args[i]) ? *(void**)ffi_args[i] : NULL;
                    const GiBridgeVal* src = (out_ret.tag != GI_BVAL_VOID)
                        ? &out_ret
                        : (out_count > 0 ? &out_vals[0] : &zero_val);
                    write_bval_to_c_ptr(dest, src, ca);
                    break;
                }
            }
        } else {
            size_t out_idx = 0;
            for (unsigned int i = 0; i < n_args; ++i) {
                if ((int8_t)i == gd->closure_arg_idx) continue;
                const GiCompiledArg* ca = &cargs[i];
                if (ca->dir == GI_DIRECTION_OUT || ca->dir == GI_DIRECTION_INOUT) {
                    void* dest = (ffi_args && ffi_args[i]) ? *(void**)ffi_args[i] : NULL;
                    const GiBridgeVal* src = (out_idx < out_count) ? &out_vals[out_idx++] : &zero_val;
                    write_bval_to_c_ptr(dest, src, ca);
                }
            }
        }
    }

    for (unsigned int i = 0; i < n_args; ++i) {
        g_free(cargs[i].iface_full_name);
        if (cargs[i].elem_type_info) gi_base_info_unref(GI_BASE_INFO(cargs[i].elem_type_info));
        if (cargs[i].val_type_info) gi_base_info_unref(GI_BASE_INFO(cargs[i].val_type_info));
    }

    if (ret && gd->ret_tag != GI_TYPE_TAG_VOID) {
        if (!ok) {
            memset(ret, 0, sizeof(ffi_arg));
        } else {
            switch (gd->ret_tag) {
                case GI_TYPE_TAG_BOOLEAN: *(ffi_arg*)ret = (bval_as_i64(&out_ret) != 0) ? 1 : 0; break;
                case GI_TYPE_TAG_INT8:
                case GI_TYPE_TAG_INT16:
                case GI_TYPE_TAG_INT32:
                case GI_TYPE_TAG_INT64: *(ffi_sarg*)ret = (ffi_sarg)bval_as_i64(&out_ret); break;
                case GI_TYPE_TAG_UINT8:
                case GI_TYPE_TAG_UINT16:
                case GI_TYPE_TAG_UINT32:
                case GI_TYPE_TAG_UINT64:
                case GI_TYPE_TAG_UNICHAR: *(ffi_arg*)ret = (ffi_arg)bval_as_u64(&out_ret); break;
                case GI_TYPE_TAG_FLOAT: *(float*)ret = (float)bval_as_f64(&out_ret); break;
                case GI_TYPE_TAG_DOUBLE: *(double*)ret = bval_as_f64(&out_ret); break;
                case GI_TYPE_TAG_UTF8:
                case GI_TYPE_TAG_FILENAME:
                    *(void**)ret = (out_ret.tag == GI_BVAL_STRING && out_ret.str_val)
                        ? (void*)g_strdup(out_ret.str_val) : NULL;
                    break;
                default:
                    *(void**)ret = (out_ret.tag != GI_BVAL_NULL && out_ret.tag != GI_BVAL_VOID)
                        ? out_ret.ptr_val : NULL;
                    break;
            }
        }
    }
    gi_bridge_val_clear(&out_ret);
    for (size_t k = 0; k < out_count; ++k) gi_bridge_val_clear(&out_vals[k]);

    if (gd->scope == GI_SCOPE_TYPE_ASYNC) {
        gi_bridge_free_generic_cb(gd);
    }
}

static bool prepare_generic_cb(BridgeGenericCbData* gd, GICallableInfo* cb_info, GIScopeType scope) {
    if (!gd || !cb_info) return false;
    gd->cb_info = GI_CALLABLE_INFO(gi_base_info_ref(GI_BASE_INFO(cb_info)));
    gd->scope = scope;
    const char* cb_name = gi_base_info_get_name(GI_BASE_INFO(cb_info));
    gd->is_compare_func = cb_name && (strcmp(cb_name, "CompareDataFunc") == 0 || strcmp(cb_name, "CompareFunc") == 0);
    gd->throws = gi_callable_info_can_throw_gerror(cb_info) != FALSE;
    unsigned int n = gi_callable_info_get_n_args(cb_info);
    gd->n_args = (uint8_t)(n > 30 ? 30 : n);
    gd->closure_arg_idx = -1;
    for (unsigned int i = 0; i < gd->n_args; ++i) {
        GIArgInfo* ainfo = gi_callable_info_get_arg(cb_info, i);
        const char* aname = gi_base_info_get_name(GI_BASE_INFO(ainfo));
        GITypeInfo* tinfo = gi_arg_info_get_type_info(ainfo);
        if (gi_type_info_get_tag(tinfo) == GI_TYPE_TAG_VOID &&
            gi_type_info_is_pointer(tinfo) && aname &&
            (strcmp(aname, "user_data") == 0 || strcmp(aname, "data") == 0)) {
            gd->closure_arg_idx = (int8_t)i;
        }
        gi_base_info_unref(GI_BASE_INFO(tinfo));
        gi_base_info_unref(GI_BASE_INFO(ainfo));
    }
    GITypeInfo* rtype = gi_callable_info_get_return_type(cb_info);
    gd->ret_transfer = gi_callable_info_get_caller_owns(cb_info);
    classify_type_info(rtype, &gd->ret_tag, &gd->ret_iface_kind,
                       &gd->ret_iface_gtype, &gd->ret_iface_full_name,
                       &gd->ret_elem_tag, NULL);
    gi_base_info_unref(GI_BASE_INFO(rtype));

    gd->closure = gi_callable_info_create_closure(cb_info, &gd->cif, bridge_generic_cb_ffi_callback, gd);
    if (!gd->closure) return false;
    gd->native_fn = (void*)gi_callable_info_get_closure_native_address(cb_info, gd->closure);
    return gd->native_fn != NULL;
}

static inline void compiled_gi_arg_to_bval(const GIArgument* arg,
                                           GITypeTag tag,
                                           GITransfer transfer,
                                           GiIfaceKind ikind,
                                           GType igtype,
                                           const char* ifull_name,
                                           GITypeTag elem_tag,
                                           size_t array_len,
                                           GiBridgeVal* out) {
    out->tag = GI_BVAL_VOID;
    out->owned = false;
    out->str_val = NULL;
    out->ptr_val = NULL;
    out->len = 0;
    out->gtype_val = 0;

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
        case GI_TYPE_TAG_UNICHAR: {
            char ubuf[8];
            int ulen = arg->v_uint32 ? g_unichar_to_utf8(arg->v_uint32, ubuf) : 0;
            ubuf[ulen] = '\0';
            out->tag = GI_BVAL_STRING;
            out->str_val = g_strdup(ubuf);
            out->len = (size_t)ulen;
            out->owned = true;
            break;
        }
        case GI_TYPE_TAG_INT64:
            warn_unsafe_i64(arg->v_int64);
            out->tag = GI_BVAL_INT64;
            out->i64_val = arg->v_int64;
            break;
        case GI_TYPE_TAG_UINT64:
            warn_unsafe_u64(arg->v_uint64);
            out->tag = GI_BVAL_UINT64;
            out->u64_val = arg->v_uint64;
            break;
        case GI_TYPE_TAG_FLOAT: {
            double d = (double)arg->v_float;
            out->tag = GI_BVAL_DOUBLE;
            out->f64_val = isnan(d) ? NAN : d;
            break;
        }
        case GI_TYPE_TAG_DOUBLE: {
            double d = arg->v_double;
            out->tag = GI_BVAL_DOUBLE;
            out->f64_val = isnan(d) ? NAN : d;
            break;
        }
        case GI_TYPE_TAG_GTYPE:
            out->tag = GI_BVAL_GTYPE;
            out->gtype_val = (uint64_t)arg->v_size;
            break;
        case GI_TYPE_TAG_ERROR: {
            GError* ge = (GError*)arg->v_pointer;
            if (!ge) {
                out->tag = GI_BVAL_NULL;
            } else {
                out->tag = GI_BVAL_GERROR;
                out->u64_val = ((uint64_t)ge->domain << 32) | (uint64_t)(uint32_t)ge->code;
                out->str_val = g_strdup(ge->message ? ge->message : "");
                out->len = strlen(out->str_val);
                out->owned = true;
                if (transfer == GI_TRANSFER_EVERYTHING) {
                    g_error_free(ge);
                }
            }
            break;
        }
        case GI_TYPE_TAG_UTF8:
            if (!arg->v_string) {
                out->tag = GI_BVAL_NULL;
            } else {
                out->tag = GI_BVAL_STRING;
                if (transfer == GI_TRANSFER_EVERYTHING) {
                    out->str_val = arg->v_string;
                    out->len = strlen(out->str_val);
                    out->owned = true;
                } else {
                    out->str_val = arg->v_string;
                    out->len = strlen(out->str_val);
                    out->owned = false;
                }
            }
            break;
        case GI_TYPE_TAG_FILENAME:
            if (!arg->v_string) {
                out->tag = GI_BVAL_NULL;
            } else {
                char* utf8 = g_filename_to_utf8(arg->v_string, -1, NULL, NULL, NULL);
                if (transfer == GI_TRANSFER_EVERYTHING) {
                    g_free(arg->v_string);
                }
                if (utf8) {
                    out->tag = GI_BVAL_STRING;
                    out->str_val = utf8;
                    out->len = strlen(utf8);
                    out->owned = true;
                } else {
                    out->tag = GI_BVAL_NULL;
                }
            }
            break;
        case GI_TYPE_TAG_INTERFACE:
            if (ikind == GI_IFACE_ENUM) {
                out->tag = GI_BVAL_INT64;
                out->i64_val = arg->v_int;
            } else if (ikind == GI_IFACE_OBJECT) {
                if (!arg->v_pointer) {
                    out->tag = GI_BVAL_NULL;
                } else if (G_IS_PARAM_SPEC(arg->v_pointer)) {
                    out->tag = GI_BVAL_PSPEC;
                    out->ptr_val = (transfer == GI_TRANSFER_EVERYTHING)
                        ? arg->v_pointer
                        : g_param_spec_ref_sink((GParamSpec*)arg->v_pointer);
                    out->owned = true;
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
            } else if (ikind == GI_IFACE_VARIANT) {
                if (!arg->v_pointer) {
                    out->tag = GI_BVAL_NULL;
                } else {
                    out->tag = GI_BVAL_BOXED;
                    out->gtype_val = (uint64_t)G_TYPE_VARIANT;
                    if (transfer == GI_TRANSFER_NOTHING || g_variant_is_floating((GVariant*)arg->v_pointer)) {
                        out->ptr_val = g_variant_ref_sink((GVariant*)arg->v_pointer);
                    } else {
                        out->ptr_val = arg->v_pointer;
                    }
                    out->owned = true;
                }
            } else if (ikind == GI_IFACE_STRUCT) {
                if (!arg->v_pointer) {
                    out->tag = GI_BVAL_NULL;
                } else if (igtype == G_TYPE_VALUE) {
                    /* Implicitly unbox C GValue* return/out values to JS values (GNOME GJS parity) */
                    gvalue_to_bval_ex((const GValue*)arg->v_pointer, out, false);
                    if (transfer == GI_TRANSFER_EVERYTHING) {
                        GValue* gv = (GValue*)arg->v_pointer;
                        if (G_IS_VALUE(gv)) g_value_unset(gv);
                        g_free(gv);
                    }
                } else {
                    out->tag = GI_BVAL_BOXED;
                    out->gtype_val = (uint64_t)igtype;
                    if (ifull_name) {
                        out->str_val = g_strdup(ifull_name);
                    }
                    if (igtype != G_TYPE_NONE && igtype != G_TYPE_INVALID && g_type_is_a(igtype, G_TYPE_BOXED)) {
                        out->ptr_val = (transfer == GI_TRANSFER_NOTHING)
                            ? g_boxed_copy(igtype, arg->v_pointer)
                            : arg->v_pointer;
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
            break;
        case GI_TYPE_TAG_ARRAY:
            if (!arg->v_pointer) {
                if ((elem_tag == GI_TYPE_TAG_UINT8 || elem_tag == GI_TYPE_TAG_INT8) && array_len == 0) {
                    out->tag = GI_BVAL_BYTES;
                    out->ptr_val = NULL;
                    out->len = 0;
                    out->owned = false;
                } else {
                    out->tag = GI_BVAL_NULL;
                }
            } else if (elem_tag == GI_TYPE_TAG_UTF8 || elem_tag == GI_TYPE_TAG_FILENAME) {
                out->tag = GI_BVAL_STRV;
                out->ptr_val = (transfer == GI_TRANSFER_EVERYTHING)
                    ? arg->v_pointer
                    : (void*)g_strdupv((char**)arg->v_pointer);
                out->owned = true;
            } else if (elem_tag == GI_TYPE_TAG_UINT8 || elem_tag == GI_TYPE_TAG_INT8) {
                out->tag = GI_BVAL_BYTES;
                out->len = array_len;
                if (transfer == GI_TRANSFER_EVERYTHING) {
                    out->ptr_val = arg->v_pointer;
                    out->owned = true;
                } else if (array_len > 0) {
                    void* copy = g_malloc(array_len);
                    memcpy(copy, arg->v_pointer, array_len);
                    out->ptr_val = copy;
                    out->owned = true;
                } else {
                    out->ptr_val = NULL;
                    out->owned = false;
                }
            } else {
                out->tag = GI_BVAL_POINTER;
                out->ptr_val = arg->v_pointer;
            }
            break;
        default:
            out->tag = GI_BVAL_POINTER;
            out->ptr_val = arg->v_pointer;
            break;
    }
}

static void set_bridge_gerr(GiBridgeGError* out_gerr, const GError* gerr, const char* fallback_msg) {
    if (!out_gerr) return;
    if (gerr) {
        out_gerr->domain = (uint32_t)gerr->domain;
        out_gerr->code = (int32_t)gerr->code;
        out_gerr->message = g_strdup(gerr->message ? gerr->message : fallback_msg);
    } else {
        out_gerr->domain = 0;
        out_gerr->code = 0;
        out_gerr->message = g_strdup(fallback_msg ? fallback_msg : "GI invocation failed");
    }
}

bool gi_bridge_invoke_compiled_ex(const GiCompiledFunc* cfn,
                                  void* instance_ptr,
                                  const GiBridgeVal* in_vals,
                                  size_t in_count,
                                  GiBridgeVal* out_vals,
                                  size_t max_out,
                                  size_t* out_count,
                                  GiBridgeVal* out_ret,
                                  GiBridgeGError* out_gerr) {
    if (out_count) *out_count = 0;
    if (out_gerr) memset(out_gerr, 0, sizeof(*out_gerr));
    if (!cfn) {
        set_bridge_gerr(out_gerr, NULL, "compiled GI function is null");
        return false;
    }

    /* Ultra-fast zero-arg path (e.g. GLib.get_monotonic_time()) */
    if (cfn->n_in_gi == 0 && cfn->n_out_gi == 0) {
        if (cfn->has_invoker && !cfn->throws) {
            if (cfn->ret_tag == GI_TYPE_TAG_INT64) {
                int64_t r = ((int64_t (*)(void))cfn->invoker.native_address)();
                warn_unsafe_i64(r);
                if (out_ret) {
                    out_ret->tag = GI_BVAL_INT64;
                    out_ret->i64_val = r;
                    out_ret->owned = false;
                }
                return true;
            }
            if (cfn->ret_tag == GI_TYPE_TAG_VOID) {
                ((void (*)(void))cfn->invoker.native_address)();
                if (out_ret) {
                    out_ret->tag = GI_BVAL_VOID;
                    out_ret->owned = false;
                }
                return true;
            }
            GIFFIReturnValue ffi_ret;
            ffi_ret.v_uint64 = 0;
            ffi_call((ffi_cif*)&cfn->invoker.cif, FFI_FN(cfn->invoker.native_address), &ffi_ret, NULL);
            if (out_ret) {
                GIArgument ret_arg;
                ret_arg.v_uint64 = 0;
                gi_type_tag_extract_ffi_return_value(cfn->ret_tag, cfn->ret_iface_gtype, &ffi_ret, &ret_arg);
                if (cfn->ret_tag == GI_TYPE_TAG_ARRAY || cfn->ret_tag == GI_TYPE_TAG_GLIST ||
                    cfn->ret_tag == GI_TYPE_TAG_GSLIST || cfn->ret_tag == GI_TYPE_TAG_GHASH) {
                    collection_arg_to_bval(&ret_arg, cfn->ret_tag, cfn->ret_transfer,
                                           cfn->ret_array_type, cfn->ret_is_zero_terminated,
                                           cfn->ret_fixed_size, cfn->ret_elem_type_info,
                                           cfn->ret_val_type_info, 0, out_ret);
                } else {
                    compiled_gi_arg_to_bval(&ret_arg,
                                            cfn->ret_tag,
                                            cfn->ret_transfer,
                                            cfn->ret_iface_kind,
                                            cfn->ret_iface_gtype,
                                            cfn->ret_iface_full_name,
                                            cfn->ret_elem_tag,
                                            0,
                                            out_ret);
                    if (cfn->ret_tag == GI_TYPE_TAG_INTERFACE && cfn->ret_iface_kind == GI_IFACE_ENUM &&
                        cfn->ret_flags_mask != 0) {
                        out_ret->tag = GI_BVAL_UINT64;
                        out_ret->u64_val = (uint64_t)((uint32_t)ret_arg.v_uint & cfn->ret_flags_mask);
                    }
                    if (cfn->ret_tag == GI_TYPE_TAG_VOID && cfn->ret_is_pointer) {
                        if (!ret_arg.v_pointer) {
                            out_ret->tag = GI_BVAL_NULL;
                        } else {
                            out_ret->tag = GI_BVAL_POINTER;
                            out_ret->ptr_val = ret_arg.v_pointer;
                        }
                    }
                    if (cfn->ret_tag == GI_TYPE_TAG_UTF8 &&
                        out_ret->tag == GI_BVAL_STRING && out_ret->str_val &&
                        !g_utf8_validate(out_ret->str_val, -1, NULL)) {
                        gi_bridge_val_clear(out_ret);
                        set_bridge_gerr(out_gerr, NULL, "TypeError: Invalid UTF-8 string returned");
                        return false;
                    }
                }
            }
            return true;
        }
        GIArgument ret_arg;
        ret_arg.v_uint64 = 0;
        GError* gerr = NULL;
        gboolean ok = gi_function_info_invoke(cfn->fn, NULL, 0, NULL, 0, &ret_arg, &gerr);
        if (!ok) {
            set_bridge_gerr(out_gerr, gerr, "gi_function_info_invoke failed");
            if (gerr) g_error_free(gerr);
            return false;
        }
        if (out_ret) {
            if (cfn->ret_tag == GI_TYPE_TAG_ARRAY || cfn->ret_tag == GI_TYPE_TAG_GLIST ||
                cfn->ret_tag == GI_TYPE_TAG_GSLIST || cfn->ret_tag == GI_TYPE_TAG_GHASH) {
                collection_arg_to_bval(&ret_arg, cfn->ret_tag, cfn->ret_transfer,
                                       cfn->ret_array_type, cfn->ret_is_zero_terminated,
                                       cfn->ret_fixed_size, cfn->ret_elem_type_info,
                                       cfn->ret_val_type_info, 0, out_ret);
            } else {
                compiled_gi_arg_to_bval(&ret_arg,
                                        cfn->ret_tag,
                                        cfn->ret_transfer,
                                        cfn->ret_iface_kind,
                                        cfn->ret_iface_gtype,
                                        cfn->ret_iface_full_name,
                                        cfn->ret_elem_tag,
                                        0,
                                        out_ret);
                if (cfn->ret_tag == GI_TYPE_TAG_INTERFACE && cfn->ret_iface_kind == GI_IFACE_ENUM &&
                    cfn->ret_flags_mask != 0) {
                    out_ret->tag = GI_BVAL_UINT64;
                    out_ret->u64_val = (uint64_t)((uint32_t)ret_arg.v_uint & cfn->ret_flags_mask);
                }
                if (cfn->ret_tag == GI_TYPE_TAG_VOID && cfn->ret_is_pointer) {
                    if (!ret_arg.v_pointer) {
                        out_ret->tag = GI_BVAL_NULL;
                    } else {
                        out_ret->tag = GI_BVAL_POINTER;
                        out_ret->ptr_val = ret_arg.v_pointer;
                    }
                }
                if (cfn->ret_tag == GI_TYPE_TAG_UTF8 &&
                    out_ret->tag == GI_BVAL_STRING && out_ret->str_val &&
                    !g_utf8_validate(out_ret->str_val, -1, NULL)) {
                    gi_bridge_val_clear(out_ret);
                    set_bridge_gerr(out_gerr, NULL, "TypeError: Invalid UTF-8 string returned");
                    return false;
                }
            }
        }
        return true;
    }

    /* Direct fast path for 0-arg or 1-ptr-arg non-throwing void methods */
    if (cfn->is_method && cfn->has_invoker && !cfn->throws &&
        !cfn->instance_transfer_full && !cfn->has_complex_args &&
        cfn->n_out_gi == 0 && cfn->ret_tag == GI_TYPE_TAG_VOID) {
        if (cfn->n_args == 0 && cfn->n_in_gi == 1) {
            ((void (*)(void*))cfn->invoker.native_address)(instance_ptr);
            if (out_ret) {
                out_ret->tag = GI_BVAL_VOID;
                out_ret->owned = false;
            }
            return true;
        }
        if (cfn->n_args == 1 && cfn->n_in_gi == 2 &&
            cfn->args[0].tag == GI_TYPE_TAG_INTERFACE &&
            (cfn->args[0].iface_kind == GI_IFACE_OBJECT ||
             cfn->args[0].iface_kind == GI_IFACE_VARIANT ||
             cfn->args[0].iface_kind == GI_IFACE_STRUCT) &&
            cfn->args[0].transfer == GI_TRANSFER_NOTHING) {
            void* arg0 = NULL;
            if (in_count >= 1 && in_vals &&
                in_vals[0].tag != GI_BVAL_NULL && in_vals[0].tag != GI_BVAL_VOID) {
                arg0 = in_vals[0].ptr_val;
            }
            ((void (*)(void*, void*))cfn->invoker.native_address)(instance_ptr, arg0);
            if (out_ret) {
                out_ret->tag = GI_BVAL_VOID;
                out_ret->owned = false;
            }
            return true;
        }
    }

    if (cfn->has_unassociated_destroy) {
        set_bridge_gerr(out_gerr, NULL,
                        "Unsupported type: destroy notify parameter (GLib.DestroyNotify) not associated with a callback");
        return false;
    }
    if (cfn->has_destroy_no_closure) {
        set_bridge_gerr(out_gerr, NULL,
                        "Callback has destroy-notify parameter with no user data");
        return false;
    }

    /* Count required JS input arguments (matching GNOME GJS gi/function.cpp) */
    size_t expected_js_in = 0;
    for (uint8_t i = 0; i < cfn->n_args; ++i) {
        const GiCompiledArg* ca = &cfn->args[i];
        if (ca->in_slot >= 0 && !ca->is_len_arg && !ca->is_closure_arg && !ca->is_destroy_arg) {
            expected_js_in++;
        }
    }
    if (in_count < expected_js_in) {
        const char* fn_ns = cfn->fn ? gi_base_info_get_namespace(GI_BASE_INFO(cfn->fn)) : NULL;
        const char* fn_name = cfn->fn ? gi_base_info_get_name(GI_BASE_INFO(cfn->fn)) : NULL;
        GIBaseInfo* container = cfn->fn ? gi_base_info_get_container(GI_BASE_INFO(cfn->fn)) : NULL;
        const char* owner = container ? gi_base_info_get_name(container) : NULL;
        char* msg = owner
            ? g_strdup_printf("Too few arguments to %s.%s.%s: expected %zu, got %zu",
                              fn_ns ? fn_ns : "", owner, fn_name ? fn_name : "",
                              expected_js_in, in_count)
            : g_strdup_printf("Too few arguments to %s.%s: expected %zu, got %zu",
                              fn_ns ? fn_ns : "", fn_name ? fn_name : "",
                              expected_js_in, in_count);
        set_bridge_gerr(out_gerr, NULL, msg);
        g_free(msg);
        return false;
    }

    GIArgument in_gi[32];
    GIArgument out_gi[32];
    GIArgument out_storage[32];
    memset(in_gi, 0, sizeof(in_gi));
    memset(out_gi, 0, sizeof(out_gi));
    memset(out_storage, 0, sizeof(out_storage));

    if (cfn->is_method) {
        void* inst_arg = instance_ptr;
        if (cfn->instance_transfer_full && instance_ptr) {
            if (cfn->instance_is_gobject) {
                if (G_IS_OBJECT(instance_ptr)) {
                    g_object_ref(instance_ptr);
                }
            } else if (cfn->instance_boxed_gtype != G_TYPE_INVALID &&
                       cfn->instance_boxed_gtype != G_TYPE_NONE) {
                inst_arg = g_boxed_copy(cfn->instance_boxed_gtype, instance_ptr);
            }
        }
        in_gi[0].v_pointer = inst_arg;
    }

    void* pending_async_cbs[4];
    size_t n_pending_async = 0;
    BridgeGenericCbData* pending_generic_cbs[4];
    int8_t pending_generic_arg_idx[4];
    size_t n_pending_generic = 0;
    TempCleanup cleanups[32];
    size_t n_cleanups = 0;

    size_t js_idx = 0;
    for (uint8_t i = 0; i < cfn->n_args; ++i) {
        const GiCompiledArg* ca = &cfn->args[i];
        if (ca->in_slot >= 0) {
            if (ca->is_len_arg || ca->is_closure_arg || ca->is_destroy_arg) {
                in_gi[ca->in_slot].v_uint64 = 0;
            } else if (ca->is_async_ready_cb) {
                const GiBridgeVal* jv = (js_idx < in_count) ? &in_vals[js_idx++] : NULL;
                if (jv && jv->tag == GI_BVAL_ASYNC_CB && jv->ptr_val != NULL) {
                    in_gi[ca->in_slot].v_pointer = (void*)bridge_async_ready_trampoline;
                    if (ca->closure_arg_idx >= 0) {
                        int8_t cslot = cfn->args[ca->closure_arg_idx].in_slot;
                        if (cslot >= 0) {
                            in_gi[cslot].v_pointer = jv->ptr_val;
                        }
                    }
                    if (n_pending_async < 4) {
                        pending_async_cbs[n_pending_async++] = jv->ptr_val;
                    }
                } else {
                    in_gi[ca->in_slot].v_pointer = NULL;
                    if (ca->closure_arg_idx >= 0) {
                        int8_t cslot = cfn->args[ca->closure_arg_idx].in_slot;
                        if (cslot >= 0) {
                            in_gi[cslot].v_pointer = NULL;
                        }
                    }
                }
            } else if (ca->is_generic_cb) {
                const GiBridgeVal* jv = (js_idx < in_count) ? &in_vals[js_idx++] : NULL;
                if ((!jv || jv->tag == GI_BVAL_VOID) || (!ca->may_be_null && jv->tag == GI_BVAL_NULL)) {
                    for (size_t c = 0; c < n_cleanups; ++c) cleanups[c].fn(cleanups[c].ptr);
                    for (size_t k = 0; k < n_pending_async; ++k) gi_bridge_free_async_cb(pending_async_cbs[k]);
                    for (size_t k = 0; k < n_pending_generic; ++k) gi_bridge_free_generic_cb(pending_generic_cbs[k]);
                    set_bridge_gerr(out_gerr, NULL, "TypeError: Argument callback may not be null or undefined");
                    return false;
                }
                if (jv && jv->tag == GI_BVAL_CALLBACK && jv->ptr_val != NULL) {
                    BridgeGenericCbData* gd = (BridgeGenericCbData*)jv->ptr_val;
                    if (prepare_generic_cb(gd, ca->cb_info, ca->cb_scope)) {
                        in_gi[ca->in_slot].v_pointer = gd->native_fn;
                        if (n_pending_generic < 4) {
                            pending_generic_cbs[n_pending_generic] = gd;
                            pending_generic_arg_idx[n_pending_generic] = (int8_t)i;
                            n_pending_generic++;
                        }
                    } else {
                        gi_bridge_free_generic_cb(gd);
                        in_gi[ca->in_slot].v_pointer = NULL;
                    }
                } else {
                    in_gi[ca->in_slot].v_pointer = NULL;
                }
            } else {
                const GiBridgeVal* jv = (js_idx < in_count) ? &in_vals[js_idx++] : NULL;
                /* Guard non-nullable string/gconstpointer params (e.g. GLib.str_hash(null)) */
                if (!ca->may_be_null &&
                    (!jv || jv->tag == GI_BVAL_NULL) &&
                    (ca->tag == GI_TYPE_TAG_UTF8 || ca->tag == GI_TYPE_TAG_FILENAME ||
                     (ca->tag == GI_TYPE_TAG_VOID && ca->is_pointer))) {
                    for (size_t c = 0; c < n_cleanups; ++c) cleanups[c].fn(cleanups[c].ptr);
                    for (size_t k = 0; k < n_pending_async; ++k) gi_bridge_free_async_cb(pending_async_cbs[k]);
                    for (size_t k = 0; k < n_pending_generic; ++k) gi_bridge_free_generic_cb(pending_generic_cbs[k]);
                    set_bridge_gerr(out_gerr, NULL, "Argument arg may not be null");
                    return false;
                }

                /* Strict BigInt & negative-to-unsigned scalar validation (GNOME GJS parity) */
                if (jv && jv->len == 1 &&
                    (jv->tag == GI_BVAL_INT64 || jv->tag == GI_BVAL_UINT64 || jv->tag == GI_BVAL_DOUBLE) &&
                    (ca->tag == GI_TYPE_TAG_INT8 || ca->tag == GI_TYPE_TAG_UINT8 ||
                     ca->tag == GI_TYPE_TAG_INT16 || ca->tag == GI_TYPE_TAG_UINT16 ||
                     ca->tag == GI_TYPE_TAG_INT32 || ca->tag == GI_TYPE_TAG_UINT32 ||
                     ca->tag == GI_TYPE_TAG_FLOAT || ca->tag == GI_TYPE_TAG_DOUBLE)) {
                    for (size_t c = 0; c < n_cleanups; ++c) cleanups[c].fn(cleanups[c].ptr);
                    for (size_t k = 0; k < n_pending_async; ++k) gi_bridge_free_async_cb(pending_async_cbs[k]);
                    for (size_t k = 0; k < n_pending_generic; ++k) gi_bridge_free_generic_cb(pending_generic_cbs[k]);
                    set_bridge_gerr(out_gerr, NULL, "TypeError: Cannot convert BigInt to non-64-bit numeric type");
                    return false;
                }
                if (jv &&
                    (ca->tag == GI_TYPE_TAG_UINT8 || ca->tag == GI_TYPE_TAG_UINT16 ||
                     ca->tag == GI_TYPE_TAG_UINT32 || ca->tag == GI_TYPE_TAG_UINT64) &&
                    ((jv->tag == GI_BVAL_INT64 && jv->i64_val < 0) ||
                     (jv->tag == GI_BVAL_DOUBLE && jv->f64_val < 0.0))) {
                    for (size_t c = 0; c < n_cleanups; ++c) cleanups[c].fn(cleanups[c].ptr);
                    for (size_t k = 0; k < n_pending_async; ++k) gi_bridge_free_async_cb(pending_async_cbs[k]);
                    for (size_t k = 0; k < n_pending_generic; ++k) gi_bridge_free_generic_cb(pending_generic_cbs[k]);
                    set_bridge_gerr(out_gerr, NULL, "Value is out of range for unsigned integer argument");
                    return false;
                }

                /* Strict GObject & GBoxed argument type checking (GNOME GJS parity) */
                if (ca->tag == GI_TYPE_TAG_INTERFACE && jv &&
                    jv->tag != GI_BVAL_NULL && jv->tag != GI_BVAL_VOID) {
                    if (ca->iface_kind == GI_IFACE_OBJECT) {
                        bool is_param_target = (ca->iface_gtype != G_TYPE_INVALID &&
                                                g_type_is_a(ca->iface_gtype, G_TYPE_PARAM));
                        bool valid_obj = false;
                        if (is_param_target) {
                            valid_obj = (jv->tag == GI_BVAL_PSPEC);
                        } else if (jv->tag == GI_BVAL_GOBJECT) {
                            valid_obj = (ca->iface_gtype == G_TYPE_INVALID ||
                                         ca->iface_gtype == G_TYPE_NONE ||
                                         g_type_is_a((GType)jv->gtype_val, ca->iface_gtype));
                        }
                        if (!valid_obj) {
                            for (size_t c = 0; c < n_cleanups; ++c) cleanups[c].fn(cleanups[c].ptr);
                            for (size_t k = 0; k < n_pending_async; ++k) gi_bridge_free_async_cb(pending_async_cbs[k]);
                            for (size_t k = 0; k < n_pending_generic; ++k) gi_bridge_free_generic_cb(pending_generic_cbs[k]);
                            set_bridge_gerr(out_gerr, NULL, "TypeError: Expected GObject of matching type");
                            return false;
                        }
                    } else if (ca->iface_kind == GI_IFACE_STRUCT &&
                               ca->iface_gtype != G_TYPE_VALUE &&
                               ca->iface_gtype != G_TYPE_BYTES &&
                               ca->iface_gtype != G_TYPE_CLOSURE &&
                               ca->iface_gtype != G_TYPE_ERROR) {
                        bool valid_box = (jv->tag == GI_BVAL_BOXED) &&
                            (ca->iface_gtype == G_TYPE_INVALID ||
                             ca->iface_gtype == G_TYPE_NONE ||
                             jv->gtype_val == (uint64_t)ca->iface_gtype ||
                             g_type_is_a((GType)jv->gtype_val, ca->iface_gtype));
                        if (!valid_box) {
                            for (size_t c = 0; c < n_cleanups; ++c) cleanups[c].fn(cleanups[c].ptr);
                            for (size_t k = 0; k < n_pending_async; ++k) gi_bridge_free_async_cb(pending_async_cbs[k]);
                            for (size_t k = 0; k < n_pending_generic; ++k) gi_bridge_free_generic_cb(pending_generic_cbs[k]);
                            set_bridge_gerr(out_gerr, NULL, "TypeError: Expected GBoxed of matching type");
                            return false;
                        }
                    }
                }

                if (ca->iface_kind == GI_IFACE_STRUCT && ca->iface_gtype == G_TYPE_VALUE) {
                    if (jv && jv->tag == GI_BVAL_BOXED && jv->gtype_val == (uint64_t)G_TYPE_VALUE && jv->ptr_val) {
                        in_gi[ca->in_slot].v_pointer = jv->ptr_val;
                    } else if (!jv || jv->tag == GI_BVAL_NULL || jv->tag == GI_BVAL_VOID) {
                        in_gi[ca->in_slot].v_pointer = NULL;
                    } else {
                        GValue* tmp_gv = g_new0(GValue, 1);
                        bval_to_auto_gvalue(jv, tmp_gv);
                        in_gi[ca->in_slot].v_pointer = tmp_gv;
                        if (ca->transfer != GI_TRANSFER_EVERYTHING) {
                            add_cleanup(cleanups, &n_cleanups, 32, tmp_gv, free_temp_gvalue);
                        }
                    }
                } else if (ca->iface_kind == GI_IFACE_STRUCT && ca->iface_gtype == G_TYPE_BYTES) {
                    if (jv && jv->tag == GI_BVAL_BOXED && jv->gtype_val == (uint64_t)G_TYPE_BYTES && jv->ptr_val) {
                        in_gi[ca->in_slot].v_pointer = (ca->transfer == GI_TRANSFER_EVERYTHING)
                            ? g_bytes_ref((GBytes*)jv->ptr_val)
                            : jv->ptr_val;
                    } else if (jv && jv->tag == GI_BVAL_BYTES) {
                        GBytes* tmp_b = g_bytes_new(jv->ptr_val, jv->len);
                        in_gi[ca->in_slot].v_pointer = tmp_b;
                        if (ca->transfer != GI_TRANSFER_EVERYTHING) {
                            add_cleanup(cleanups, &n_cleanups, 32, tmp_b, (GDestroyNotify)g_bytes_unref);
                        }
                    } else if (jv && jv->tag == GI_BVAL_STRING && jv->str_val) {
                        GBytes* tmp_b = g_bytes_new(jv->str_val, jv->len);
                        in_gi[ca->in_slot].v_pointer = tmp_b;
                        if (ca->transfer != GI_TRANSFER_EVERYTHING) {
                            add_cleanup(cleanups, &n_cleanups, 32, tmp_b, (GDestroyNotify)g_bytes_unref);
                        }
                    } else {
                        in_gi[ca->in_slot].v_pointer = NULL;
                    }
                } else if (ca->tag == GI_TYPE_TAG_FILENAME) {
                    if (!jv || jv->tag == GI_BVAL_NULL || jv->tag == GI_BVAL_VOID) {
                        in_gi[ca->in_slot].v_string = NULL;
                    } else if (jv->tag != GI_BVAL_STRING) {
                        for (size_t c = 0; c < n_cleanups; ++c) cleanups[c].fn(cleanups[c].ptr);
                        for (size_t k = 0; k < n_pending_async; ++k) gi_bridge_free_async_cb(pending_async_cbs[k]);
                        for (size_t k = 0; k < n_pending_generic; ++k) gi_bridge_free_generic_cb(pending_generic_cbs[k]);
                        set_bridge_gerr(out_gerr, NULL, "TypeError: Expected type filename for argument");
                        return false;
                    } else {
                        GError* fn_err = NULL;
                        char* fn_bytes = g_filename_from_utf8(jv->str_val ? jv->str_val : "", -1, NULL, NULL, &fn_err);
                        if (!fn_bytes) {
                            for (size_t c = 0; c < n_cleanups; ++c) cleanups[c].fn(cleanups[c].ptr);
                            for (size_t k = 0; k < n_pending_async; ++k) gi_bridge_free_async_cb(pending_async_cbs[k]);
                            for (size_t k = 0; k < n_pending_generic; ++k) gi_bridge_free_generic_cb(pending_generic_cbs[k]);
                            set_bridge_gerr(out_gerr, fn_err, "Invalid filename encoding");
                            if (fn_err) g_error_free(fn_err);
                            return false;
                        }
                        in_gi[ca->in_slot].v_string = fn_bytes;
                        if (ca->transfer != GI_TRANSFER_EVERYTHING) {
                            add_cleanup(cleanups, &n_cleanups, 32, fn_bytes, g_free);
                        }
                    }
                } else if (ca->tag == GI_TYPE_TAG_ERROR ||
                           (ca->iface_kind == GI_IFACE_STRUCT && ca->iface_gtype == G_TYPE_ERROR)) {
                    if (jv && jv->tag == GI_BVAL_GERROR) {
                        GQuark domain = (GQuark)(jv->u64_val >> 32);
                        gint code = (gint)(uint32_t)(jv->u64_val & 0xFFFFFFFFu);
                        const char* msg = jv->str_val ? jv->str_val : "";
                        GError* tmp_ge = g_error_new_literal(domain, code, msg);
                        in_gi[ca->in_slot].v_pointer = tmp_ge;
                        if (ca->transfer != GI_TRANSFER_EVERYTHING) {
                            add_cleanup(cleanups, &n_cleanups, 32, tmp_ge, (GDestroyNotify)g_error_free);
                        }
                    } else if (jv && jv->tag == GI_BVAL_BOXED && jv->ptr_val) {
                        in_gi[ca->in_slot].v_pointer = (ca->transfer == GI_TRANSFER_EVERYTHING)
                            ? g_error_copy((const GError*)jv->ptr_val)
                            : jv->ptr_val;
                    } else {
                        in_gi[ca->in_slot].v_pointer = NULL;
                    }
                } else if (ca->tag == GI_TYPE_TAG_GLIST || ca->tag == GI_TYPE_TAG_GSLIST ||
                           ca->tag == GI_TYPE_TAG_GHASH ||
                           (ca->tag == GI_TYPE_TAG_ARRAY &&
                            (ca->array_type != GI_ARRAY_TYPE_C ||
                             (jv && jv->tag == GI_BVAL_LIST) ||
                             ((ca->elem_tag == GI_TYPE_TAG_UNICHAR ||
                               ca->elem_tag == GI_TYPE_TAG_INT16 || ca->elem_tag == GI_TYPE_TAG_UINT16) &&
                              jv && jv->tag == GI_BVAL_STRING)))) {
                    size_t col_len = 0;
                    in_gi[ca->in_slot].v_pointer = bval_to_c_collection(
                        jv, ca, &col_len, cleanups, &n_cleanups, 32);
                    if (col_len == (size_t)-1) {
                        for (size_t c = 0; c < n_cleanups; ++c) cleanups[c].fn(cleanups[c].ptr);
                        for (size_t k = 0; k < n_pending_async; ++k) gi_bridge_free_async_cb(pending_async_cbs[k]);
                        for (size_t k = 0; k < n_pending_generic; ++k) gi_bridge_free_generic_cb(pending_generic_cbs[k]);
                        set_bridge_gerr(out_gerr, NULL, "Cannot pass uninitialized GObject.Value in array");
                        return false;
                    }
                    if (ca->len_arg_idx >= 0) {
                        const GiCompiledArg* lca = &cfn->args[ca->len_arg_idx];
                        if (lca->dir == GI_DIRECTION_INOUT && lca->out_slot >= 0) {
                            set_gi_len_arg(&out_storage[lca->out_slot], lca->tag, col_len);
                        } else if (lca->in_slot >= 0) {
                            set_gi_len_arg(&in_gi[lca->in_slot], lca->tag, col_len);
                        }
                    }
                } else {
                    if (ca->tag == GI_TYPE_TAG_ARRAY &&
                        (ca->elem_tag == GI_TYPE_TAG_UINT8 || ca->elem_tag == GI_TYPE_TAG_INT8) &&
                        jv && jv->tag == GI_BVAL_BOXED && jv->gtype_val == (uint64_t)G_TYPE_BYTES) {
                        for (size_t c = 0; c < n_cleanups; ++c) cleanups[c].fn(cleanups[c].ptr);
                        for (size_t k = 0; k < n_pending_async; ++k) gi_bridge_free_async_cb(pending_async_cbs[k]);
                        for (size_t k = 0; k < n_pending_generic; ++k) gi_bridge_free_generic_cb(pending_generic_cbs[k]);
                        set_bridge_gerr(out_gerr, NULL, "Cannot pass GLib.Bytes to byte array parameter; use bytes.toArray()");
                        return false;
                    } else {
                    compiled_val_to_gi_arg(jv, ca, &in_gi[ca->in_slot]);
                    /* Transfer-full GObject/GInterface/Boxed args (in or inout): give C its own ref/copy
                       so C unref/free never destroys JS's reference (fixes inout transfer-full SIGSEGV). */
                    if (ca->tag == GI_TYPE_TAG_INTERFACE &&
                        in_gi[ca->in_slot].v_pointer != NULL &&
                        ca->transfer == GI_TRANSFER_EVERYTHING) {
                        if (ca->iface_kind == GI_IFACE_OBJECT &&
                            G_IS_OBJECT(in_gi[ca->in_slot].v_pointer)) {
                            g_object_ref(in_gi[ca->in_slot].v_pointer);
                        } else if (ca->iface_kind == GI_IFACE_STRUCT &&
                                   ca->iface_gtype != G_TYPE_INVALID &&
                                   g_type_is_a(ca->iface_gtype, G_TYPE_BOXED)) {
                            in_gi[ca->in_slot].v_pointer =
                                g_boxed_copy(ca->iface_gtype, in_gi[ca->in_slot].v_pointer);
                        }
                    }
                    /* For inout or transfer-full/container strv/bytes/utf8 arrays, hand C a GLib-allocated copy
                       so C mutating or freeing the buffer never double-frees Rust's BridgeKeeper! */
                    if (ca->tag == GI_TYPE_TAG_ARRAY &&
                        (ca->elem_tag == GI_TYPE_TAG_UTF8 || ca->elem_tag == GI_TYPE_TAG_FILENAME) &&
                        in_gi[ca->in_slot].v_pointer != NULL &&
                        (ca->dir == GI_DIRECTION_INOUT ||
                         ca->transfer == GI_TRANSFER_EVERYTHING ||
                         ca->transfer == GI_TRANSFER_CONTAINER)) {
                        if (ca->transfer == GI_TRANSFER_CONTAINER && ca->dir == GI_DIRECTION_IN) {
                            char** orig = (char**)in_gi[ca->in_slot].v_pointer;
                            size_t slen = jv ? jv->len : g_strv_length(orig);
                            char** cpy = g_new0(char*, slen + 1);
                            for (size_t si = 0; si < slen; ++si) cpy[si] = orig[si];
                            in_gi[ca->in_slot].v_pointer = (void*)cpy;
                        } else {
                            in_gi[ca->in_slot].v_pointer = (void*)g_strdupv((char**)in_gi[ca->in_slot].v_pointer);
                        }
                    } else if (ca->tag == GI_TYPE_TAG_ARRAY &&
                        (ca->elem_tag == GI_TYPE_TAG_UINT8 || ca->elem_tag == GI_TYPE_TAG_INT8) &&
                        in_gi[ca->in_slot].v_pointer != NULL &&
                        (ca->transfer == GI_TRANSFER_EVERYTHING || ca->transfer == GI_TRANSFER_CONTAINER) &&
                        jv && jv->len > 0) {
                        void* dup = g_malloc(jv->len);
                        memcpy(dup, in_gi[ca->in_slot].v_pointer, jv->len);
                        in_gi[ca->in_slot].v_pointer = dup;
                    } else if ((ca->tag == GI_TYPE_TAG_UTF8 || ca->tag == GI_TYPE_TAG_FILENAME) &&
                        ca->transfer == GI_TRANSFER_EVERYTHING &&
                        in_gi[ca->in_slot].v_pointer != NULL) {
                        in_gi[ca->in_slot].v_pointer = (void*)g_strdup((const char*)in_gi[ca->in_slot].v_pointer);
                    }
                    if (ca->len_arg_idx >= 0 && jv) {
                        const GiCompiledArg* lca = &cfn->args[ca->len_arg_idx];
                        if (jv->tag == GI_BVAL_BYTES || jv->tag == GI_BVAL_STRING ||
                            jv->tag == GI_BVAL_STRV || jv->tag == GI_BVAL_LIST) {
                            if (lca->dir == GI_DIRECTION_INOUT && lca->out_slot >= 0) {
                                set_gi_len_arg(&out_storage[lca->out_slot], lca->tag, jv->len);
                            } else if (lca->in_slot >= 0) {
                                set_gi_len_arg(&in_gi[lca->in_slot], lca->tag, jv->len);
                            }
                        }
                    }
                    }
                }
            }
        }
        if (ca->out_slot >= 0) {
            if (ca->caller_allocates && ca->dir == GI_DIRECTION_OUT && ca->tag == GI_TYPE_TAG_ARRAY &&
                ca->array_type == GI_ARRAY_TYPE_ARRAY) {
                if (ca->transfer == GI_TRANSFER_EVERYTHING &&
                    (ca->elem_tag == GI_TYPE_TAG_UTF8 || ca->elem_tag == GI_TYPE_TAG_FILENAME)) {
                    for (size_t c = 0; c < n_cleanups; ++c) cleanups[c].fn(cleanups[c].ptr);
                    for (size_t k = 0; k < n_pending_async; ++k) gi_bridge_free_async_cb(pending_async_cbs[k]);
                    for (size_t k = 0; k < n_pending_generic; ++k) gi_bridge_free_generic_cb(pending_generic_cbs[k]);
                    set_bridge_gerr(out_gerr, NULL, "Unsupported type array for (out caller-allocates)");
                    return false;
                }
                size_t esz = gi_elem_byte_size_info(ca->elem_type_info, ca->elem_tag);
                GArray* ga = g_array_new(ca->is_zero_terminated ? TRUE : FALSE, TRUE, (guint)(esz > 0 ? esz : sizeof(void*)));
                out_storage[ca->out_slot].v_pointer = ga;
                out_gi[ca->out_slot].v_pointer = ga;
            } else if (ca->caller_allocates && ca->dir == GI_DIRECTION_OUT && ca->tag == GI_TYPE_TAG_ARRAY &&
                ca->array_type == GI_ARRAY_TYPE_PTR_ARRAY) {
                GPtrArray* pa = g_ptr_array_new();
                out_storage[ca->out_slot].v_pointer = pa;
                out_gi[ca->out_slot].v_pointer = pa;
            } else if (ca->caller_allocates && ca->dir == GI_DIRECTION_OUT && ca->tag == GI_TYPE_TAG_ARRAY &&
                ca->array_type == GI_ARRAY_TYPE_BYTE_ARRAY) {
                GByteArray* ba = g_byte_array_new();
                out_storage[ca->out_slot].v_pointer = ba;
                out_gi[ca->out_slot].v_pointer = ba;
            } else if (ca->caller_allocates && ca->dir == GI_DIRECTION_OUT && ca->struct_size > 0) {
                void* buf = g_malloc0(ca->struct_size);
                out_storage[ca->out_slot].v_pointer = buf;
                /* For caller-allocates out structs, GI passes the allocated struct buffer directly! */
                out_gi[ca->out_slot].v_pointer = buf;
            } else if (ca->dir == GI_DIRECTION_INOUT && ca->in_slot >= 0) {
                if (!ca->is_len_arg) {
                    out_storage[ca->out_slot] = in_gi[ca->in_slot];
                }
                in_gi[ca->in_slot].v_pointer = &out_storage[ca->out_slot];
                out_gi[ca->out_slot].v_pointer = &out_storage[ca->out_slot];
            } else {
                if (!ca->is_len_arg) {
                    out_storage[ca->out_slot].v_uint64 = 0;
                }
                out_gi[ca->out_slot].v_pointer = &out_storage[ca->out_slot];
            }
        }
    }

    /* Re-apply closure & destroy pointers for async & generic callbacks */
    if (cfn->has_async_cb && n_pending_async > 0) {
        size_t aidx = 0;
        for (uint8_t i = 0; i < cfn->n_args && aidx < n_pending_async; ++i) {
            const GiCompiledArg* ca = &cfn->args[i];
            if (ca->is_async_ready_cb && ca->in_slot >= 0 && in_gi[ca->in_slot].v_pointer != NULL) {
                if (ca->closure_arg_idx >= 0) {
                    int8_t cslot = cfn->args[ca->closure_arg_idx].in_slot;
                    if (cslot >= 0) {
                        in_gi[cslot].v_pointer = pending_async_cbs[aidx++];
                    }
                }
            }
        }
    }
    for (size_t k = 0; k < n_pending_generic; ++k) {
        const GiCompiledArg* ca = &cfn->args[pending_generic_arg_idx[k]];
        BridgeGenericCbData* gd = pending_generic_cbs[k];
        if (ca->closure_arg_idx >= 0) {
            int8_t cslot = cfn->args[ca->closure_arg_idx].in_slot;
            if (cslot >= 0) in_gi[cslot].v_pointer = gd;
        }
        if (ca->destroy_arg_idx >= 0) {
            int8_t dslot = cfn->args[ca->destroy_arg_idx].in_slot;
            if (dslot >= 0) in_gi[dslot].v_pointer = (void*)bridge_generic_cb_destroy_notify;
        }
    }

    /* Re-apply input array length args in case length arg appeared AFTER array arg. */
    if (cfn->has_len_args) {
        js_idx = 0;
        for (uint8_t i = 0; i < cfn->n_args; ++i) {
            const GiCompiledArg* ca = &cfn->args[i];
            if (ca->in_slot >= 0 && !ca->is_len_arg && !ca->is_closure_arg && !ca->is_destroy_arg) {
                const GiBridgeVal* jv = (js_idx < in_count) ? &in_vals[js_idx++] : NULL;
                if (ca->len_arg_idx >= 0 && jv) {
                    const GiCompiledArg* lca = &cfn->args[ca->len_arg_idx];
                    size_t eff_len = jv->len;
                    if (ca->tag == GI_TYPE_TAG_ARRAY && ca->elem_tag == GI_TYPE_TAG_UNICHAR &&
                        jv->tag == GI_BVAL_STRING && jv->str_val) {
                        eff_len = (size_t)g_utf8_strlen(jv->str_val, -1);
                    } else if (ca->tag == GI_TYPE_TAG_ARRAY &&
                        (ca->elem_tag == GI_TYPE_TAG_INT16 || ca->elem_tag == GI_TYPE_TAG_UINT16) &&
                        jv->tag == GI_BVAL_STRING && jv->str_val) {
                        glong n16 = 0;
                        gunichar2* tmp16 = g_utf8_to_utf16(jv->str_val, -1, NULL, &n16, NULL);
                        g_free(tmp16);
                        eff_len = n16 > 0 ? (size_t)n16 : 0;
                    }
                    if (jv->tag == GI_BVAL_BYTES || jv->tag == GI_BVAL_STRING ||
                        jv->tag == GI_BVAL_STRV || jv->tag == GI_BVAL_LIST) {
                        if (lca->dir == GI_DIRECTION_INOUT && lca->out_slot >= 0) {
                            set_gi_len_arg(&out_storage[lca->out_slot], lca->tag, eff_len);
                            if (lca->in_slot >= 0) {
                                in_gi[lca->in_slot].v_pointer = &out_storage[lca->out_slot];
                            }
                        } else if (lca->in_slot >= 0) {
                            set_gi_len_arg(&in_gi[lca->in_slot], lca->tag, eff_len);
                        }
                    }
                }
            }
        }
    }

    GIArgument ret_arg;
    ret_arg.v_uint64 = 0;
    GError* gerr = NULL;
    gboolean ok = TRUE;

    /* Direct precompiled libffi fast path for functions without OUT args */
    if (cfn->has_invoker && cfn->n_out_gi == 0 && !cfn->has_out_args) {
        void* ffi_args[33];
        for (uint8_t k = 0; k < cfn->n_in_gi; ++k) {
            ffi_args[k] = &in_gi[k];
        }
        GError** gerr_ptr = &gerr;
        if (cfn->throws) {
            ffi_args[cfn->n_in_gi] = &gerr_ptr;
        }
        GIFFIReturnValue ffi_ret;
        ffi_ret.v_uint64 = 0;
        ffi_call((ffi_cif*)&cfn->invoker.cif, FFI_FN(cfn->invoker.native_address), &ffi_ret, ffi_args);
        if (gerr != NULL) {
            ok = FALSE;
        } else {
            gi_type_tag_extract_ffi_return_value(cfn->ret_tag, cfn->ret_iface_gtype, &ffi_ret, &ret_arg);
            ok = TRUE;
        }
    } else {
        ok = gi_function_info_invoke(
            cfn->fn,
            cfn->n_in_gi > 0 ? in_gi : NULL, (int)cfn->n_in_gi,
            cfn->n_out_gi > 0 ? out_gi : NULL, (int)cfn->n_out_gi,
            &ret_arg,
            &gerr);
    }

    /* Clean up CALL-scoped generic callbacks */
    for (size_t k = 0; k < n_pending_generic; ++k) {
        BridgeGenericCbData* gd = pending_generic_cbs[k];
        if (!ok || gd->scope == GI_SCOPE_TYPE_CALL || gd->scope == GI_SCOPE_TYPE_INVALID) {
            gi_bridge_free_generic_cb(gd);
        }
    }

    if (!ok) {
        for (size_t c = 0; c < n_cleanups; ++c) {
            cleanups[c].fn(cleanups[c].ptr);
        }
        set_bridge_gerr(out_gerr, gerr, "gi_function_info_invoke failed");
        if (gerr) g_error_free(gerr);
        for (size_t k = 0; k < n_pending_async; ++k) {
            gi_bridge_free_async_cb(pending_async_cbs[k]);
        }
        for (uint8_t i = 0; i < cfn->n_args; ++i) {
            const GiCompiledArg* ca = &cfn->args[i];
            if (ca->caller_allocates && ca->dir == GI_DIRECTION_OUT && ca->out_slot >= 0) {
                g_free(out_storage[ca->out_slot].v_pointer);
            }
        }
        return false;
    }

    if (out_ret) {
        size_t ret_arr_len = 0;
        if (cfn->ret_len_arg_idx >= 0) {
            const GiCompiledArg* lca = &cfn->args[cfn->ret_len_arg_idx];
            if (lca->out_slot >= 0) {
                ret_arr_len = get_gi_len_arg(&out_storage[lca->out_slot], lca->tag);
            }
        }
        if (cfn->ret_tag == GI_TYPE_TAG_ARRAY || cfn->ret_tag == GI_TYPE_TAG_GLIST ||
            cfn->ret_tag == GI_TYPE_TAG_GSLIST || cfn->ret_tag == GI_TYPE_TAG_GHASH) {
            collection_arg_to_bval(&ret_arg, cfn->ret_tag, cfn->ret_transfer,
                                   cfn->ret_array_type, cfn->ret_is_zero_terminated,
                                   cfn->ret_fixed_size, cfn->ret_elem_type_info,
                                   cfn->ret_val_type_info, ret_arr_len, out_ret);
        } else {
            compiled_gi_arg_to_bval(&ret_arg,
                                    cfn->ret_tag,
                                    cfn->ret_transfer,
                                    cfn->ret_iface_kind,
                                    cfn->ret_iface_gtype,
                                    cfn->ret_iface_full_name,
                                    cfn->ret_elem_tag,
                                    ret_arr_len,
                                    out_ret);
            if (cfn->ret_tag == GI_TYPE_TAG_INTERFACE && cfn->ret_iface_kind == GI_IFACE_ENUM &&
                cfn->ret_flags_mask != 0) {
                out_ret->tag = GI_BVAL_UINT64;
                out_ret->u64_val = (uint64_t)((uint32_t)ret_arg.v_uint & cfn->ret_flags_mask);
            }
            if (cfn->ret_tag == GI_TYPE_TAG_VOID && cfn->ret_is_pointer) {
                if (!ret_arg.v_pointer) {
                    out_ret->tag = GI_BVAL_NULL;
                } else {
                    out_ret->tag = GI_BVAL_POINTER;
                    out_ret->ptr_val = ret_arg.v_pointer;
                }
            }
            if (cfn->ret_tag == GI_TYPE_TAG_UTF8 &&
                out_ret->tag == GI_BVAL_STRING && out_ret->str_val &&
                !g_utf8_validate(out_ret->str_val, -1, NULL)) {
                gi_bridge_val_clear(out_ret);
                for (size_t c = 0; c < n_cleanups; ++c) cleanups[c].fn(cleanups[c].ptr);
                set_bridge_gerr(out_gerr, NULL, "TypeError: Invalid UTF-8 string returned");
                return false;
            }
        }
    }

    if (cfn->has_out_args && out_vals && max_out > 0) {
        size_t written_out = 0;
        for (uint8_t i = 0; i < cfn->n_args && written_out < max_out; ++i) {
            const GiCompiledArg* ca = &cfn->args[i];
            if (ca->out_slot >= 0 && !ca->is_len_arg && !ca->is_closure_arg && !ca->is_destroy_arg) {
                size_t arr_len = 0;
                if (ca->len_arg_idx >= 0) {
                    const GiCompiledArg* lca = &cfn->args[ca->len_arg_idx];
                    if (lca->out_slot >= 0) {
                        arr_len = get_gi_len_arg(&out_storage[lca->out_slot], lca->tag);
                    }
                }
                if (ca->tag == GI_TYPE_TAG_ARRAY || ca->tag == GI_TYPE_TAG_GLIST ||
                    ca->tag == GI_TYPE_TAG_GSLIST || ca->tag == GI_TYPE_TAG_GHASH) {
                    GITransfer eff_tr = (ca->caller_allocates && ca->dir == GI_DIRECTION_OUT)
                        ? GI_TRANSFER_CONTAINER
                        : ca->transfer;
                    collection_arg_to_bval(&out_storage[ca->out_slot], ca->tag, eff_tr,
                                           ca->array_type, ca->is_zero_terminated,
                                           ca->fixed_size, ca->elem_type_info,
                                           ca->val_type_info, arr_len, &out_vals[written_out++]);
                } else if (ca->caller_allocates && ca->dir == GI_DIRECTION_OUT) {
                    void* buf = out_storage[ca->out_slot].v_pointer;
                    if (ca->iface_kind == GI_IFACE_STRUCT && ca->iface_gtype == G_TYPE_VALUE) {
                        gvalue_to_bval_ex((const GValue*)buf, &out_vals[written_out++], false);
                        if (G_IS_VALUE((GValue*)buf)) g_value_unset((GValue*)buf);
                        g_free(buf);
                    } else if (ca->iface_gtype != G_TYPE_INVALID && ca->iface_gtype != G_TYPE_NONE &&
                               g_type_is_a(ca->iface_gtype, G_TYPE_BOXED)) {
                        GiBridgeVal* ov = &out_vals[written_out++];
                        memset(ov, 0, sizeof(*ov));
                        ov->tag = GI_BVAL_BOXED;
                        ov->gtype_val = (uint64_t)ca->iface_gtype;
                        if (ca->iface_full_name) ov->str_val = g_strdup(ca->iface_full_name);
                        ov->ptr_val = g_boxed_copy(ca->iface_gtype, buf);
                        ov->owned = true;
                        g_free(buf);
                    } else {
                        GiBridgeVal* ov = &out_vals[written_out++];
                        memset(ov, 0, sizeof(*ov));
                        ov->tag = GI_BVAL_BOXED;
                        ov->gtype_val = 0;
                        if (ca->iface_full_name) ov->str_val = g_strdup(ca->iface_full_name);
                        ov->ptr_val = buf;
                        ov->owned = false;
                    }
                } else {
                    GiBridgeVal* dst_ov = &out_vals[written_out++];
                    compiled_gi_arg_to_bval(&out_storage[ca->out_slot],
                                            ca->tag,
                                            ca->transfer,
                                            ca->iface_kind,
                                            ca->iface_gtype,
                                            ca->iface_full_name,
                                            ca->elem_tag,
                                            arr_len,
                                            dst_ov);
                    if (ca->tag == GI_TYPE_TAG_INTERFACE && ca->iface_kind == GI_IFACE_ENUM &&
                        ca->flags_mask != 0) {
                        dst_ov->tag = GI_BVAL_UINT64;
                        dst_ov->u64_val = (uint64_t)((uint32_t)out_storage[ca->out_slot].v_uint & ca->flags_mask);
                    }
                    if (ca->tag == GI_TYPE_TAG_VOID && ca->is_pointer) {
                        if (!out_storage[ca->out_slot].v_pointer) {
                            dst_ov->tag = GI_BVAL_NULL;
                        } else {
                            dst_ov->tag = GI_BVAL_POINTER;
                            dst_ov->ptr_val = out_storage[ca->out_slot].v_pointer;
                        }
                    }
                    if (ca->tag == GI_TYPE_TAG_UTF8 &&
                        dst_ov->tag == GI_BVAL_STRING && dst_ov->str_val &&
                        !g_utf8_validate(dst_ov->str_val, -1, NULL)) {
                        for (size_t z = 0; z < written_out; ++z) gi_bridge_val_clear(&out_vals[z]);
                        if (out_ret) gi_bridge_val_clear(out_ret);
                        for (size_t c = 0; c < n_cleanups; ++c) cleanups[c].fn(cleanups[c].ptr);
                        set_bridge_gerr(out_gerr, NULL, "TypeError: Invalid UTF-8 string in out argument");
                        return false;
                    }
                }
            }
        }
        if (out_count) *out_count = written_out;
    }

    /* Clean up temporary input buffers AFTER out_ret/out_vals have been copied/unboxed
       (critical for transfer-none roundtrip functions like gvalue_round_trip). */
    for (size_t c = 0; c < n_cleanups; ++c) {
        cleanups[c].fn(cleanups[c].ptr);
    }

    return true;
}

bool gi_bridge_invoke_compiled(const GiCompiledFunc* cfn,
                               void* instance_ptr,
                               const GiBridgeVal* in_vals,
                               size_t in_count,
                               GiBridgeVal* out_vals,
                               size_t max_out,
                               size_t* out_count,
                               GiBridgeVal* out_ret,
                               char** out_err) {
    GiBridgeGError gerr;
    memset(&gerr, 0, sizeof(gerr));
    bool ok = gi_bridge_invoke_compiled_ex(cfn, instance_ptr, in_vals, in_count,
                                             out_vals, max_out, out_count, out_ret, &gerr);
    if (!ok) {
        if (out_err) {
            *out_err = gerr.message;
            gerr.message = NULL;
        }
        gi_bridge_gerror_clear(&gerr);
    }
    return ok;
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

    const GiCompiledFunc* cfn = gi_bridge_compile_function(ns, owner_name, func_name);
    if (!cfn) {
        char* msg = g_strdup_printf("GI function not found: %s.%s%s%s",
                                    ns ? ns : "",
                                    owner_name ? owner_name : "",
                                    (owner_name && owner_name[0]) ? "." : "",
                                    func_name ? func_name : "");
        set_err(out_err, msg);
        g_free(msg);
        return false;
    }
    return gi_bridge_invoke_compiled(cfn, instance_ptr, in_vals, in_count,
                                     out_vals, max_out, out_count, out_ret, out_err);
}

/* ---------------- Struct / Boxed ---------------- */

uint64_t gi_bridge_struct_get_gtype(const char* ns, const char* struct_name) {
    GIBaseInfo* info = gi_repository_find_by_name(get_repo(), ns, struct_name);
    if (!info || (!GI_IS_STRUCT_INFO(info) && !GI_IS_UNION_INFO(info))) {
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
    if (!info || (!GI_IS_STRUCT_INFO(info) && !GI_IS_UNION_INFO(info))) {
        if (info) gi_base_info_unref(info);
        return;
    }
    if (GI_IS_UNION_INFO(info)) {
        GIUnionInfo* uinfo = GI_UNION_INFO(info);
        unsigned int n = gi_union_info_get_n_methods(uinfo);
        for (unsigned int i = 0; i < n; ++i) {
            GIFunctionInfo* m = gi_union_info_get_method(uinfo, i);
            if (!m) continue;
            const char* name = gi_base_info_get_name(GI_BASE_INFO(m));
            GIFunctionInfoFlags f = gi_function_info_get_flags(m);
            cb(name, (f & GI_FUNCTION_IS_METHOD) != 0, (f & GI_FUNCTION_IS_CONSTRUCTOR) != 0, userdata);
            gi_base_info_unref(GI_BASE_INFO(m));
        }
        gi_base_info_unref(info);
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

void gi_bridge_struct_list_fields(const char* ns, const char* struct_name,
                                  GiBridgeFieldVisitor cb, void* userdata) {
    if (!ns || !struct_name || !cb) return;
    GIBaseInfo* info = gi_repository_find_by_name(get_repo(), ns, struct_name);
    if (!info || (!GI_IS_STRUCT_INFO(info) && !GI_IS_UNION_INFO(info))) {
        if (info) gi_base_info_unref(info);
        return;
    }
    if (GI_IS_UNION_INFO(info)) {
        GIUnionInfo* uinfo = GI_UNION_INFO(info);
        unsigned int n = gi_union_info_get_n_fields(uinfo);
        for (unsigned int i = 0; i < n; ++i) {
            GIFieldInfo* f = gi_union_info_get_field(uinfo, i);
            if (!f) continue;
            const char* name = gi_base_info_get_name(GI_BASE_INFO(f));
            GIFieldInfoFlags flags = gi_field_info_get_flags(f);
            if (name) {
                cb(name, (flags & GI_FIELD_IS_READABLE) != 0, (flags & GI_FIELD_IS_WRITABLE) != 0, userdata);
            }
            gi_base_info_unref(GI_BASE_INFO(f));
        }
        gi_base_info_unref(info);
        return;
    }
    GIStructInfo* sinfo = GI_STRUCT_INFO(info);
    unsigned int n = gi_struct_info_get_n_fields(sinfo);
    for (unsigned int i = 0; i < n; ++i) {
        GIFieldInfo* f = gi_struct_info_get_field(sinfo, i);
        if (!f) continue;
        const char* name = gi_base_info_get_name(GI_BASE_INFO(f));
        GIFieldInfoFlags flags = gi_field_info_get_flags(f);
        if (name) {
            cb(name, (flags & GI_FIELD_IS_READABLE) != 0, (flags & GI_FIELD_IS_WRITABLE) != 0, userdata);
        }
        gi_base_info_unref(GI_BASE_INFO(f));
    }
    gi_base_info_unref(info);
}

static GIFieldInfo* find_struct_or_union_field(GIBaseInfo* info, const char* field_name) {
    if (GI_IS_STRUCT_INFO(info)) {
        return gi_struct_info_find_field(GI_STRUCT_INFO(info), field_name);
    }
    if (GI_IS_UNION_INFO(info)) {
        GIUnionInfo* uinfo = GI_UNION_INFO(info);
        unsigned int n = gi_union_info_get_n_fields(uinfo);
        for (unsigned int i = 0; i < n; ++i) {
            GIFieldInfo* f = gi_union_info_get_field(uinfo, i);
            if (!f) continue;
            const char* nm = gi_base_info_get_name(GI_BASE_INFO(f));
            if (nm && strcmp(nm, field_name) == 0) return f;
            gi_base_info_unref(GI_BASE_INFO(f));
        }
    }
    return NULL;
}

bool gi_bridge_struct_get_field(const char* ns, const char* struct_name,
                                void* mem, const char* field_name,
                                GiBridgeVal* out_val, char** out_err) {
    if (out_val) memset(out_val, 0, sizeof(*out_val));
    if (!ns || !struct_name || !mem || !field_name || !out_val) {
        set_err(out_err, "invalid arguments to struct_get_field");
        return false;
    }
    GIBaseInfo* info = gi_repository_find_by_name(get_repo(), ns, struct_name);
    if (!info || (!GI_IS_STRUCT_INFO(info) && !GI_IS_UNION_INFO(info))) {
        if (info) gi_base_info_unref(info);
        set_err(out_err, "struct info not found");
        return false;
    }
    GIFieldInfo* finfo = find_struct_or_union_field(info, field_name);
    if (!finfo) {
        gi_base_info_unref(info);
        set_err(out_err, "struct field not found");
        return false;
    }
    GITypeInfo* tinfo = gi_field_info_get_type_info(finfo);
    GITypeTag tag = gi_type_info_get_tag(tinfo);
    GIArgument arg;
    memset(&arg, 0, sizeof(arg));
    bool ok = false;
    if (tag == GI_TYPE_TAG_INTERFACE) {
        GIBaseInfo* iface = gi_type_info_get_interface(tinfo);
        if (iface && (GI_IS_STRUCT_INFO(iface) || GI_IS_UNION_INFO(iface))) {
            size_t offset = gi_field_info_get_offset(finfo);
            void* target_ptr = gi_type_info_is_pointer(tinfo)
                ? *(void**)((uint8_t*)mem + offset)
                : (void*)((uint8_t*)mem + offset);
            if (!target_ptr) {
                out_val->tag = GI_BVAL_NULL;
            } else {
                GType sgt = gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(iface));
                const char* ins = gi_base_info_get_namespace(iface);
                const char* iname = gi_base_info_get_name(iface);
                out_val->tag = GI_BVAL_BOXED;
                out_val->ptr_val = target_ptr;
                out_val->gtype_val = (sgt == G_TYPE_NONE) ? G_TYPE_INVALID : (uint64_t)sgt;
                if (ins && iname) out_val->str_val = g_strdup_printf("%s.%s", ins, iname);
                out_val->owned = false;
            }
            ok = true;
        }
        if (iface) gi_base_info_unref(iface);
    } else if (tag == GI_TYPE_TAG_ARRAY) {
        size_t fsz = 0;
        if (gi_type_info_get_array_fixed_size(tinfo, &fsz) && fsz > 0) {
            size_t offset = gi_field_info_get_offset(finfo);
            GITypeInfo* elem_ti = gi_type_info_get_param_type(tinfo, 0);
            GITypeTag etag = elem_ti ? gi_type_info_get_tag(elem_ti) : GI_TYPE_TAG_VOID;
            size_t esz = gi_elem_byte_size_info(elem_ti, etag);
            GiBridgeVal* items = g_new0(GiBridgeVal, fsz);
            const uint8_t* base = (const uint8_t*)mem + offset;
            for (size_t i = 0; i < fsz; ++i) {
                c_elem_ptr_to_bval(base + i * esz, elem_ti, GI_TRANSFER_NOTHING, &items[i]);
            }
            if (elem_ti) gi_base_info_unref(GI_BASE_INFO(elem_ti));
            out_val->tag = GI_BVAL_LIST;
            out_val->ptr_val = items;
            out_val->len = fsz;
            out_val->owned = true;
            ok = true;
        }
    }
    if (!ok) {
        if (gi_field_info_get_field(finfo, mem, &arg)) {
            gi_arg_to_bridge_val(&arg, tinfo, GI_TRANSFER_NOTHING, out_val);
            ok = true;
        } else {
            set_err(out_err, "gi_field_info_get_field failed");
        }
    }
    gi_base_info_unref(GI_BASE_INFO(tinfo));
    gi_base_info_unref(GI_BASE_INFO(finfo));
    gi_base_info_unref(info);
    return ok;
}

bool gi_bridge_struct_set_field(const char* ns, const char* struct_name,
                                void* mem, const char* field_name,
                                const GiBridgeVal* val, char** out_err) {
    if (!ns || !struct_name || !mem || !field_name || !val) {
        set_err(out_err, "invalid arguments to struct_set_field");
        return false;
    }
    GIBaseInfo* info = gi_repository_find_by_name(get_repo(), ns, struct_name);
    if (!info || (!GI_IS_STRUCT_INFO(info) && !GI_IS_UNION_INFO(info))) {
        if (info) gi_base_info_unref(info);
        set_err(out_err, "struct info not found");
        return false;
    }
    GIFieldInfo* finfo = find_struct_or_union_field(info, field_name);
    if (!finfo) {
        gi_base_info_unref(info);
        set_err(out_err, "struct field not found");
        return false;
    }
    GITypeInfo* tinfo = gi_field_info_get_type_info(finfo);
    GITypeTag tag = gi_type_info_get_tag(tinfo);
    GIArgument arg;
    memset(&arg, 0, sizeof(arg));
    bool ok = false;
    switch (tag) {
        case GI_TYPE_TAG_BOOLEAN: arg.v_boolean = bval_as_i64(val) != 0; break;
        case GI_TYPE_TAG_INT8: arg.v_int8 = (int8_t)bval_as_i64(val); break;
        case GI_TYPE_TAG_UINT8: arg.v_uint8 = (uint8_t)bval_as_u64(val); break;
        case GI_TYPE_TAG_INT16: arg.v_int16 = (int16_t)bval_as_i64(val); break;
        case GI_TYPE_TAG_UINT16: arg.v_uint16 = (uint16_t)bval_as_u64(val); break;
        case GI_TYPE_TAG_INT32: arg.v_int32 = (int32_t)bval_as_i64(val); break;
        case GI_TYPE_TAG_UINT32:
        case GI_TYPE_TAG_UNICHAR: arg.v_uint32 = (uint32_t)bval_as_u64(val); break;
        case GI_TYPE_TAG_INT64: arg.v_int64 = bval_as_i64(val); break;
        case GI_TYPE_TAG_UINT64: arg.v_uint64 = bval_as_u64(val); break;
        case GI_TYPE_TAG_FLOAT: arg.v_float = (float)bval_as_f64(val); break;
        case GI_TYPE_TAG_DOUBLE: arg.v_double = bval_as_f64(val); break;
        case GI_TYPE_TAG_GTYPE: arg.v_size = (size_t)bval_as_u64(val); break;
        case GI_TYPE_TAG_UTF8:
        case GI_TYPE_TAG_FILENAME: {
            size_t offset = gi_field_info_get_offset(finfo);
            char** slot = (char**)((uint8_t*)mem + offset);
            g_free(*slot);
            *slot = (val->tag == GI_BVAL_STRING && val->str_val) ? g_strdup(val->str_val) : NULL;
            ok = true;
            break;
        }
        case GI_TYPE_TAG_INTERFACE: {
            GIBaseInfo* iface = gi_type_info_get_interface(tinfo);
            if (iface && (GI_IS_ENUM_INFO(iface) || GI_IS_FLAGS_INFO(iface))) {
                arg.v_int = (int)bval_as_i64(val);
            } else if (iface && (GI_IS_STRUCT_INFO(iface) || GI_IS_UNION_INFO(iface)) &&
                       !gi_type_info_is_pointer(tinfo)) {
                size_t offset = gi_field_info_get_offset(finfo);
                size_t fsz = GI_IS_STRUCT_INFO(iface)
                    ? gi_struct_info_get_size(GI_STRUCT_INFO(iface))
                    : gi_union_info_get_size(GI_UNION_INFO(iface));
                if (val->ptr_val && fsz > 0) {
                    memcpy((uint8_t*)mem + offset, val->ptr_val, fsz);
                }
                ok = true;
            } else if (iface && (GI_IS_STRUCT_INFO(iface) || GI_IS_UNION_INFO(iface)) &&
                       gi_type_info_is_pointer(tinfo)) {
                size_t offset = gi_field_info_get_offset(finfo);
                *(void**)((uint8_t*)mem + offset) =
                    (val->tag == GI_BVAL_NULL || val->tag == GI_BVAL_VOID) ? NULL : val->ptr_val;
                ok = true;
            } else {
                arg.v_pointer = (val->tag == GI_BVAL_NULL || val->tag == GI_BVAL_VOID) ? NULL : val->ptr_val;
            }
            if (iface) gi_base_info_unref(iface);
            break;
        }
        default:
            arg.v_pointer = val->ptr_val;
            break;
    }
    if (!ok) {
        ok = gi_field_info_set_field(finfo, mem, &arg) != FALSE;
        if (!ok) {
            set_err(out_err, "gi_field_info_set_field failed");
        }
    }
    gi_base_info_unref(GI_BASE_INFO(tinfo));
    gi_base_info_unref(GI_BASE_INFO(finfo));
    gi_base_info_unref(info);
    return ok;
}

void* gi_bridge_struct_copy(const char* ns, const char* struct_name, const void* src, uint64_t* out_gtype) {
    if (out_gtype) *out_gtype = 0;
    if (!ns || !struct_name || !src) return NULL;
    GIBaseInfo* info = gi_repository_find_by_name(get_repo(), ns, struct_name);
    if (!info) return NULL;

    size_t sz = 0;
    GType gt = G_TYPE_INVALID;
    if (GI_IS_STRUCT_INFO(info)) {
        sz = gi_struct_info_get_size(GI_STRUCT_INFO(info));
        gt = gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(info));
    } else if (GI_IS_UNION_INFO(info)) {
        sz = gi_union_info_get_size(GI_UNION_INFO(info));
        gt = gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(info));
    }
    gi_base_info_unref(info);

    if (gt != G_TYPE_INVALID && gt != G_TYPE_NONE && g_type_is_a(gt, G_TYPE_BOXED)) {
        if (out_gtype) *out_gtype = (uint64_t)gt;
        return g_boxed_copy(gt, src);
    }
    if (sz == 0) return NULL;
    void* dst = g_malloc0(sz);
    if (!dst) return NULL;
    memcpy(dst, src, sz);
    if (out_gtype) *out_gtype = 0;
    return dst;
}

bool gi_bridge_struct_field_is_embedded_struct(const char* ns, const char* struct_name, const char* field_name) {
    if (!ns || !struct_name || !field_name) return false;
    GIBaseInfo* info = gi_repository_find_by_name(get_repo(), ns, struct_name);
    if (!info || (!GI_IS_STRUCT_INFO(info) && !GI_IS_UNION_INFO(info))) {
        if (info) gi_base_info_unref(info);
        return false;
    }
    GIFieldInfo* finfo = find_struct_or_union_field(info, field_name);
    bool res = false;
    if (finfo) {
        GITypeInfo* tinfo = gi_field_info_get_type_info(finfo);
        if (gi_type_info_get_tag(tinfo) == GI_TYPE_TAG_INTERFACE && !gi_type_info_is_pointer(tinfo)) {
            GIBaseInfo* iface = gi_type_info_get_interface(tinfo);
            if (iface && (GI_IS_STRUCT_INFO(iface) || GI_IS_UNION_INFO(iface))) res = true;
            if (iface) gi_base_info_unref(iface);
        }
        gi_base_info_unref(GI_BASE_INFO(tinfo));
        gi_base_info_unref(GI_BASE_INFO(finfo));
    }
    gi_base_info_unref(info);
    return res;
}

void* gi_bridge_struct_alloc_zero(const char* ns, const char* struct_name, uint64_t* out_gtype) {
    if (out_gtype) *out_gtype = 0;
    if (!ns || !struct_name) return NULL;
    GIBaseInfo* info = gi_repository_find_by_name(get_repo(), ns, struct_name);
    if (!info) return NULL;

    size_t sz = 0;
    GType gt = G_TYPE_INVALID;
    if (GI_IS_STRUCT_INFO(info)) {
        sz = gi_struct_info_get_size(GI_STRUCT_INFO(info));
        gt = gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(info));
    } else if (GI_IS_UNION_INFO(info)) {
        sz = gi_union_info_get_size(GI_UNION_INFO(info));
        gt = gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(info));
    }
    gi_base_info_unref(info);

    if (sz == 0) return NULL;
    void* raw = g_malloc0(sz);
    if (!raw) return NULL;
    if (gt == G_TYPE_VALUE) {
        /* An uninitialized GValue must stay zeroed (never call g_boxed_copy on G_TYPE_INVALID) */
        if (out_gtype) *out_gtype = (uint64_t)gt;
        return raw;
    }
    if (gt != G_TYPE_INVALID && gt != G_TYPE_NONE && g_type_is_a(gt, G_TYPE_BOXED)) {
        void* boxed = g_boxed_copy(gt, raw);
        g_free(raw);
        if (out_gtype) *out_gtype = (uint64_t)gt;
        return boxed;
    }
    if (out_gtype) *out_gtype = 0;
    return raw;
}

void* gi_bridge_boxed_copy(uint64_t gtype, void* ptr) {
    if (!ptr || gtype == G_TYPE_INVALID || gtype == G_TYPE_NONE) return ptr;
    GType gt = (GType)gtype;
    if (gt == G_TYPE_VARIANT) {
        return g_variant_ref_sink((GVariant*)ptr);
    }
    if (gt == G_TYPE_VALUE) {
        GValue* copy = g_new0(GValue, 1);
        if (G_IS_VALUE((const GValue*)ptr)) {
            g_value_init(copy, G_VALUE_TYPE((const GValue*)ptr));
            g_value_copy((const GValue*)ptr, copy);
        }
        return copy;
    }
    if (g_type_is_a(gt, G_TYPE_BOXED)) {
        return g_boxed_copy(gt, ptr);
    }
    return ptr;
}

void gi_bridge_boxed_free(uint64_t gtype, void* ptr) {
    if (!ptr || gtype == G_TYPE_INVALID || gtype == G_TYPE_NONE) return;
    GType gt = (GType)gtype;
    if (gt == G_TYPE_VARIANT) {
        g_variant_unref((GVariant*)ptr);
    } else if (gt == G_TYPE_VALUE) {
        GValue* gv = (GValue*)ptr;
        if (G_IS_VALUE(gv)) g_value_unset(gv);
        g_free(gv);
    } else if (g_type_is_a(gt, G_TYPE_BOXED)) {
        g_boxed_free(gt, ptr);
    }
}

/* ---------------- GObject.Value (GValue) Full Helpers ---------------- */

static bool bval_to_gvalue(const GiBridgeVal* v, GType target_type, GValue* out_gv);
static void gvalue_to_bval_ex(const GValue* gv, GiBridgeVal* out, bool borrowed);

static bool gvalue_is_initialized(const GValue* gv) {
    return gv != NULL && G_VALUE_TYPE(gv) != G_TYPE_INVALID;
}

static bool gvalue_is_abstract_enum_or_flags(const GValue* gv) {
    if (!gv) return false;
    GType t = G_VALUE_TYPE(gv);
    return t == G_TYPE_ENUM || t == G_TYPE_FLAGS;
}

void* gi_bridge_gvalue_new(void) {
    return g_new0(GValue, 1);
}

void gi_bridge_gvalue_init(void* gv_ptr, uint64_t gtype) {
    if (!gv_ptr || gtype == G_TYPE_INVALID || gtype == G_TYPE_NONE) return;
    GValue* gv = (GValue*)gv_ptr;
    if (gvalue_is_initialized(gv)) {
        gi_bridge_gvalue_unset(gv_ptr);
    }
    g_value_init(gv, (GType)gtype);
}

void gi_bridge_gvalue_init_from_instance(void* gv_ptr, void* instance) {
    if (!gv_ptr || !instance) return;
    GValue* gv = (GValue*)gv_ptr;
    if (gvalue_is_initialized(gv)) {
        gi_bridge_gvalue_unset(gv_ptr);
    }
    g_value_init_from_instance(gv, instance);
}

uint64_t gi_bridge_gvalue_get_gtype(void* gv_ptr) {
    if (!gvalue_is_initialized((const GValue*)gv_ptr)) return (uint64_t)G_TYPE_INVALID;
    return (uint64_t)G_VALUE_TYPE((const GValue*)gv_ptr);
}

void gi_bridge_gvalue_reset(void* gv_ptr) {
    GValue* gv = (GValue*)gv_ptr;
    if (!gvalue_is_initialized(gv)) return;
    if (gvalue_is_abstract_enum_or_flags(gv)) {
        gv->data[0].v_long = 0;
        return;
    }
    g_value_reset(gv);
}

void gi_bridge_gvalue_unset(void* gv_ptr) {
    GValue* gv = (GValue*)gv_ptr;
    if (!gvalue_is_initialized(gv)) return;
    if (gvalue_is_abstract_enum_or_flags(gv)) {
        memset(gv, 0, sizeof(GValue));
        return;
    }
    g_value_unset(gv);
}

bool gi_bridge_gvalue_copy(void* src_ptr, void* dest_ptr, char** out_err) {
    const GValue* src = (const GValue*)src_ptr;
    GValue* dst = (GValue*)dest_ptr;
    if (!gvalue_is_initialized(src) || !gvalue_is_initialized(dst)) {
        set_err(out_err, "GValue is not initialized");
        return false;
    }
    GType st = G_VALUE_TYPE(src);
    GType dt = G_VALUE_TYPE(dst);
    if (!g_value_type_compatible(st, dt)) {
        char* msg = g_strdup_printf("GValue types %s and %s are not compatible",
                                    g_type_name(st), g_type_name(dt));
        set_err(out_err, msg);
        g_free(msg);
        return false;
    }
    if (gvalue_is_abstract_enum_or_flags(src) || gvalue_is_abstract_enum_or_flags(dst)) {
        dst->data[0].v_long = src->data[0].v_long;
        return true;
    }
    g_value_copy(src, dst);
    return true;
}

bool gi_bridge_gvalue_set(void* gv_ptr, const GiBridgeVal* val, char** out_err) {
    GValue* gv = (GValue*)gv_ptr;
    if (!gvalue_is_initialized(gv)) {
        set_err(out_err, "GValue is not initialized");
        return false;
    }
    GType t = G_VALUE_TYPE(gv);
    if (t == G_TYPE_ENUM) {
        gv->data[0].v_long = (glong)bval_as_i64(val);
        return true;
    }
    if (t == G_TYPE_FLAGS) {
        gv->data[0].v_ulong = (gulong)bval_as_u64(val);
        return true;
    }
    GValue tmp = G_VALUE_INIT;
    if (!bval_to_gvalue(val, t, &tmp)) {
        char* msg = g_strdup_printf("Cannot set GValue of type %s", g_type_name(t));
        set_err(out_err, msg);
        g_free(msg);
        return false;
    }
    g_value_copy(&tmp, gv);
    g_value_unset(&tmp);
    return true;
}

bool gi_bridge_gvalue_get(void* gv_ptr, GiBridgeVal* out_val, char** out_err) {
    if (!gv_ptr || !out_val) {
        set_err(out_err, "invalid GValue");
        return false;
    }
    if (!gvalue_is_initialized((const GValue*)gv_ptr)) {
        memset(out_val, 0, sizeof(*out_val));
        out_val->tag = GI_BVAL_VOID;
        return true;
    }
    gvalue_to_bval_ex((const GValue*)gv_ptr, out_val, false);
    return true;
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

bool gi_bridge_object_get_parent(const char* ns, const char* obj_name,
                                 char** out_parent_ns, char** out_parent_name,
                                 uint64_t* out_parent_gtype) {
    if (out_parent_ns) *out_parent_ns = NULL;
    if (out_parent_name) *out_parent_name = NULL;
    if (out_parent_gtype) *out_parent_gtype = G_TYPE_INVALID;
    if (!ns || !obj_name) return false;

    GIBaseInfo* info = gi_repository_find_by_name(get_repo(), ns, obj_name);
    if (!info) return false;
    bool found = false;
    if (GI_IS_OBJECT_INFO(info)) {
        GIObjectInfo* parent = gi_object_info_get_parent(GI_OBJECT_INFO(info));
        if (parent) {
            const char* pns = gi_base_info_get_namespace(GI_BASE_INFO(parent));
            const char* pname = gi_base_info_get_name(GI_BASE_INFO(parent));
            GType pgt = gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(parent));
            if (out_parent_ns && pns) *out_parent_ns = g_strdup(pns);
            if (out_parent_name && pname) *out_parent_name = g_strdup(pname);
            if (out_parent_gtype) *out_parent_gtype = (uint64_t)pgt;
            gi_base_info_unref(GI_BASE_INFO(parent));
            found = true;
        }
    }
    gi_base_info_unref(info);
    return found;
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

void gi_bridge_object_list_vfuncs(const char* ns, const char* obj_name,
                                  GiBridgeVFuncVisitor cb, void* userdata) {
    if (!ns || !obj_name || !cb) return;
    GIBaseInfo* info = gi_repository_find_by_name(get_repo(), ns, obj_name);
    if (!info) return;
    if (GI_IS_OBJECT_INFO(info)) {
        GIObjectInfo* oinfo = GI_OBJECT_INFO(info);
        unsigned int n = gi_object_info_get_n_vfuncs(oinfo);
        for (unsigned int i = 0; i < n; ++i) {
            GIVFuncInfo* vf = gi_object_info_get_vfunc(oinfo, i);
            if (!vf) continue;
            const char* name = gi_base_info_get_name(GI_BASE_INFO(vf));
            if (name) cb(name, userdata);
            gi_base_info_unref(GI_BASE_INFO(vf));
        }
    } else if (GI_IS_INTERFACE_INFO(info)) {
        GIInterfaceInfo* iinfo = GI_INTERFACE_INFO(info);
        unsigned int n = gi_interface_info_get_n_vfuncs(iinfo);
        for (unsigned int i = 0; i < n; ++i) {
            GIVFuncInfo* vf = gi_interface_info_get_vfunc(iinfo, i);
            if (!vf) continue;
            const char* name = gi_base_info_get_name(GI_BASE_INFO(vf));
            if (name) cb(name, userdata);
            gi_base_info_unref(GI_BASE_INFO(vf));
        }
    }
    gi_base_info_unref(info);
}

bool gi_bridge_invoke_vfunc(const char* ns,
                            const char* owner_name,
                            const char* vfunc_name,
                            uint64_t implementor_gtype,
                            void* instance_ptr,
                            const GiBridgeVal* in_vals,
                            size_t in_count,
                            GiBridgeVal* out_vals,
                            size_t max_out,
                            size_t* out_count,
                            GiBridgeVal* out_ret,
                            GiBridgeGError* out_gerr) {
    if (out_count) *out_count = 0;
    if (out_ret) memset(out_ret, 0, sizeof(*out_ret));
    if (out_gerr) memset(out_gerr, 0, sizeof(*out_gerr));
    if (!ns || !owner_name || !vfunc_name || !instance_ptr) {
        set_bridge_gerr(out_gerr, NULL, "invalid arguments to gi_bridge_invoke_vfunc");
        return false;
    }

    GIBaseInfo* owner = gi_repository_find_by_name(get_repo(), ns, owner_name);
    if (!owner) {
        set_bridge_gerr(out_gerr, NULL, "vfunc owner type not found");
        return false;
    }
    GIVFuncInfo* vf = NULL;
    if (GI_IS_OBJECT_INFO(owner)) {
        vf = gi_object_info_find_vfunc_using_interfaces(GI_OBJECT_INFO(owner), vfunc_name, NULL);
    } else if (GI_IS_INTERFACE_INFO(owner)) {
        vf = gi_interface_info_find_vfunc(GI_INTERFACE_INFO(owner), vfunc_name);
    }
    gi_base_info_unref(owner);
    if (!vf) {
        char* msg = g_strdup_printf("vfunc '%s' not found on %s.%s", vfunc_name, ns, owner_name);
        set_bridge_gerr(out_gerr, NULL, msg);
        g_free(msg);
        return false;
    }

    GICallableInfo* callable = GI_CALLABLE_INFO(vf);
    unsigned int raw_n_args = gi_callable_info_get_n_args(callable);
    if (raw_n_args > 30) raw_n_args = 30;

    GIArgument in_gi[32];
    GIArgument out_gi[32];
    GIArgument out_storage[32];
    memset(in_gi, 0, sizeof(in_gi));
    memset(out_gi, 0, sizeof(out_gi));
    memset(out_storage, 0, sizeof(out_storage));

    GiCompiledArg cargs[32];
    memset(cargs, 0, sizeof(cargs));
    in_gi[0].v_pointer = instance_ptr;
    size_t n_in = 1;
    size_t n_out = 0;

    for (unsigned int i = 0; i < raw_n_args; ++i) {
        GiCompiledArg* ca = &cargs[i];
        ca->len_arg_idx = -1;
        ca->closure_arg_idx = -1;
        ca->destroy_arg_idx = -1;
        ca->in_slot = -1;
        ca->out_slot = -1;
        GIArgInfo* ainfo = gi_callable_info_get_arg(callable, i);
        ca->dir = gi_arg_info_get_direction(ainfo);
        ca->transfer = gi_arg_info_get_ownership_transfer(ainfo);
        GITypeInfo* tinfo = gi_arg_info_get_type_info(ainfo);
        classify_type_info(tinfo, &ca->tag, &ca->iface_kind, &ca->iface_gtype,
                           &ca->iface_full_name, &ca->elem_tag, NULL);
        if (ca->dir == GI_DIRECTION_IN || ca->dir == GI_DIRECTION_INOUT) {
            ca->in_slot = (int8_t)(n_in++);
        }
        if (ca->dir == GI_DIRECTION_OUT || ca->dir == GI_DIRECTION_INOUT) {
            ca->out_slot = (int8_t)(n_out++);
        }
        gi_base_info_unref(GI_BASE_INFO(tinfo));
        gi_base_info_unref(GI_BASE_INFO(ainfo));
    }

    size_t js_idx = 0;
    for (unsigned int i = 0; i < raw_n_args; ++i) {
        const GiCompiledArg* ca = &cargs[i];
        if (ca->in_slot >= 0) {
            const GiBridgeVal* jv = (js_idx < in_count) ? &in_vals[js_idx++] : NULL;
            compiled_val_to_gi_arg(jv, ca, &in_gi[ca->in_slot]);
        }
        if (ca->out_slot >= 0) {
            if (ca->dir == GI_DIRECTION_INOUT && ca->in_slot >= 0) {
                out_storage[ca->out_slot] = in_gi[ca->in_slot];
                in_gi[ca->in_slot].v_pointer = &out_storage[ca->out_slot];
            }
            out_gi[ca->out_slot].v_pointer = &out_storage[ca->out_slot];
        }
    }

    GType impl_gt = (implementor_gtype != 0 && implementor_gtype != G_TYPE_INVALID)
        ? (GType)implementor_gtype
        : G_OBJECT_TYPE(instance_ptr);
    if (impl_gt != G_OBJECT_TYPE(instance_ptr)) {
        GError* addr_err = NULL;
        gpointer addr = gi_vfunc_info_get_address(vf, impl_gt, &addr_err);
        if (addr_err) g_error_free(addr_err);
        if (!addr) {
            impl_gt = G_OBJECT_TYPE(instance_ptr);
        }
    }

    GIArgument ret_arg;
    ret_arg.v_uint64 = 0;
    GError* gerr = NULL;
    gboolean ok = gi_vfunc_info_invoke(
        vf,
        impl_gt,
        in_gi, n_in,
        n_out > 0 ? out_gi : NULL, n_out,
        &ret_arg,
        &gerr);

    if (!ok) {
        set_bridge_gerr(out_gerr, gerr, "gi_vfunc_info_invoke failed");
        if (gerr) g_error_free(gerr);
        for (unsigned int i = 0; i < raw_n_args; ++i) g_free(cargs[i].iface_full_name);
        gi_base_info_unref(GI_BASE_INFO(vf));
        return false;
    }

    if (out_ret) {
        GITypeInfo* rtype = gi_callable_info_get_return_type(callable);
        GITransfer rtransfer = gi_callable_info_get_caller_owns(callable);
        GITypeTag rtag;
        GiIfaceKind rikind;
        GType rigtype;
        char* rifull = NULL;
        GITypeTag relem;
        classify_type_info(rtype, &rtag, &rikind, &rigtype, &rifull, &relem, NULL);
        compiled_gi_arg_to_bval(&ret_arg, rtag, rtransfer, rikind, rigtype, rifull, relem, 0, out_ret);
        g_free(rifull);
        gi_base_info_unref(GI_BASE_INFO(rtype));
    }

    if (n_out > 0 && out_vals && max_out > 0) {
        size_t written = 0;
        for (unsigned int i = 0; i < raw_n_args && written < max_out; ++i) {
            const GiCompiledArg* ca = &cargs[i];
            if (ca->out_slot >= 0) {
                compiled_gi_arg_to_bval(&out_storage[ca->out_slot],
                                        ca->tag, ca->transfer, ca->iface_kind,
                                        ca->iface_gtype, ca->iface_full_name, ca->elem_tag, 0,
                                        &out_vals[written++]);
            }
        }
        if (out_count) *out_count = written;
    }

    for (unsigned int i = 0; i < raw_n_args; ++i) g_free(cargs[i].iface_full_name);
    gi_base_info_unref(GI_BASE_INFO(vf));
    return true;
}

void gi_bridge_enum_list_methods(const char* ns, const char* enum_name,
                                 GiBridgeMemberVisitor cb, void* userdata) {
    if (!ns || !enum_name || !cb) return;
    GIBaseInfo* info = gi_repository_find_by_name(get_repo(), ns, enum_name);
    if (!info || (!GI_IS_ENUM_INFO(info) && !GI_IS_FLAGS_INFO(info))) {
        if (info) gi_base_info_unref(info);
        return;
    }
    GIEnumInfo* einfo = GI_ENUM_INFO(info);
    unsigned int n = gi_enum_info_get_n_methods(einfo);
    for (unsigned int i = 0; i < n; ++i) {
        GIFunctionInfo* m = gi_enum_info_get_method(einfo, i);
        if (!m) continue;
        const char* mn = gi_base_info_get_name(GI_BASE_INFO(m));
        if (mn) {
            cb(mn, false, false, userdata);
        }
        gi_base_info_unref(GI_BASE_INFO(m));
    }
    gi_base_info_unref(info);
}

uint64_t gi_bridge_get_owner_gtype(const char* ns, const char* owner_name) {
    if (!ns || !owner_name) return 0;
    GIBaseInfo* info = gi_repository_find_by_name(get_repo(), ns, owner_name);
    if (!info) return 0;
    GType gt = G_TYPE_INVALID;
    if (GI_IS_REGISTERED_TYPE_INFO(info)) {
        gt = gi_registered_type_info_get_g_type(GI_REGISTERED_TYPE_INFO(info));
    }
    gi_base_info_unref(info);
    return (gt == G_TYPE_INVALID || gt == G_TYPE_NONE) ? 0 : (uint64_t)gt;
}

void gi_bridge_object_list_fields(const char* ns, const char* obj_name,
                                  GiBridgeFieldVisitor cb, void* userdata) {
    if (!ns || !obj_name || !cb) return;
    GIBaseInfo* info = gi_repository_find_by_name(get_repo(), ns, obj_name);
    if (!info || !GI_IS_OBJECT_INFO(info)) {
        if (info) gi_base_info_unref(info);
        return;
    }
    GIObjectInfo* cur = GI_OBJECT_INFO(info);
    while (cur) {
        unsigned int nf = gi_object_info_get_n_fields(cur);
        for (unsigned int i = 0; i < nf; ++i) {
            GIFieldInfo* f = gi_object_info_get_field(cur, i);
            if (!f) continue;
            const char* fn = gi_base_info_get_name(GI_BASE_INFO(f));
            GIFieldInfoFlags fl = gi_field_info_get_flags(f);
            if (fn) {
                cb(fn, (fl & GI_FIELD_IS_READABLE) != 0, (fl & GI_FIELD_IS_WRITABLE) != 0, userdata);
            }
            gi_base_info_unref(GI_BASE_INFO(f));
        }
        GIObjectInfo* parent = gi_object_info_get_parent(cur);
        gi_base_info_unref(GI_BASE_INFO(cur));
        cur = parent;
    }
}

bool gi_bridge_object_get_field(const char* ns, const char* obj_name,
                                void* instance_ptr, const char* field_name,
                                GiBridgeVal* out_val, char** out_err) {
    if (out_val) memset(out_val, 0, sizeof(*out_val));
    if (!ns || !obj_name || !instance_ptr || !field_name || !out_val) {
        set_err(out_err, "invalid arguments to object_get_field");
        return false;
    }
    GIBaseInfo* info = gi_repository_find_by_name(get_repo(), ns, obj_name);
    if (!info || !GI_IS_OBJECT_INFO(info)) {
        if (info) gi_base_info_unref(info);
        set_err(out_err, "object info not found");
        return false;
    }
    GIFieldInfo* found = NULL;
    GIObjectInfo* cur = GI_OBJECT_INFO(info);
    while (cur && !found) {
        unsigned int nf = gi_object_info_get_n_fields(cur);
        for (unsigned int i = 0; i < nf; ++i) {
            GIFieldInfo* f = gi_object_info_get_field(cur, i);
            if (!f) continue;
            const char* fn = gi_base_info_get_name(GI_BASE_INFO(f));
            if (fn && strcmp(fn, field_name) == 0) {
                found = f;
                break;
            }
            gi_base_info_unref(GI_BASE_INFO(f));
        }
        GIObjectInfo* parent = gi_object_info_get_parent(cur);
        gi_base_info_unref(GI_BASE_INFO(cur));
        cur = parent;
    }
    if (cur) gi_base_info_unref(GI_BASE_INFO(cur));
    if (!found) {
        set_err(out_err, "object field not found");
        return false;
    }
    GITypeInfo* tinfo = gi_field_info_get_type_info(found);
    GITypeTag tag = gi_type_info_get_tag(tinfo);
    bool is_complex = false;
    if (tag == GI_TYPE_TAG_ARRAY || tag == GI_TYPE_TAG_GLIST || tag == GI_TYPE_TAG_GSLIST ||
        tag == GI_TYPE_TAG_GHASH || tag == GI_TYPE_TAG_ERROR || tag == GI_TYPE_TAG_VOID) {
        is_complex = true;
    } else if (tag == GI_TYPE_TAG_INTERFACE) {
        GIBaseInfo* iface = gi_type_info_get_interface(tinfo);
        if (!iface || (!GI_IS_ENUM_INFO(iface) && !GI_IS_FLAGS_INFO(iface))) {
            is_complex = true;
        }
        if (iface) gi_base_info_unref(iface);
    }
    if (is_complex) {
        gi_base_info_unref(GI_BASE_INFO(tinfo));
        gi_base_info_unref(GI_BASE_INFO(found));
        char* msg = g_strdup_printf("Unable to introspect field %s of complex type", field_name);
        set_err(out_err, msg);
        g_free(msg);
        return false;
    }
    GIArgument arg;
    memset(&arg, 0, sizeof(arg));
    bool ok = gi_field_info_get_field(found, instance_ptr, &arg) != FALSE;
    if (ok) {
        gi_arg_to_bridge_val(&arg, tinfo, GI_TRANSFER_NOTHING, out_val);
    } else {
        set_err(out_err, "gi_field_info_get_field failed");
    }
    gi_base_info_unref(GI_BASE_INFO(tinfo));
    gi_base_info_unref(GI_BASE_INFO(found));
    return ok;
}

void gi_bridge_object_list_properties(uint64_t gtype, GiBridgePropVisitor cb, void* userdata) {
    if (!cb || gtype == G_TYPE_INVALID || gtype == G_TYPE_NONE) return;
    if (!G_TYPE_IS_CLASSED((GType)gtype) || !g_type_is_a((GType)gtype, G_TYPE_OBJECT)) return;
    GObjectClass* klass = g_type_class_ref((GType)gtype);
    if (!klass) return;
    GIBaseInfo* obj_info = gi_repository_find_by_gtype(get_repo(), (GType)gtype);
    guint n_props = 0;
    GParamSpec** specs = g_object_class_list_properties(klass, &n_props);
    for (guint i = 0; i < n_props; ++i) {
        /* Skip non-introspectable boxed properties omitted from GIR (introspectable="0"),
           e.g. Regress.FooObject:hidden, while keeping introspected boxed properties like
           GIMarshallingTests.PropertiesObject:some-boxed-glist. */
        if (obj_info && GI_IS_OBJECT_INFO(obj_info) &&
            specs[i]->owner_type == (GType)gtype &&
            G_TYPE_FUNDAMENTAL(specs[i]->value_type) == G_TYPE_BOXED) {
            GIObjectInfo* oi = GI_OBJECT_INFO(obj_info);
            unsigned int n_gi_props = gi_object_info_get_n_properties(oi);
            bool found_in_gir = false;
            bool is_void_type = false;
            for (unsigned int pi = 0; pi < n_gi_props; ++pi) {
                GIPropertyInfo* pinfo = gi_object_info_get_property(oi, pi);
                if (!pinfo) continue;
                const char* piname = gi_base_info_get_name(GI_BASE_INFO(pinfo));
                if (piname && strcmp(piname, specs[i]->name) == 0) {
                    found_in_gir = true;
                    GITypeInfo* pti = gi_property_info_get_type_info(pinfo);
                    if (pti && gi_type_info_get_tag(pti) == GI_TYPE_TAG_VOID) {
                        is_void_type = true;
                    }
                    if (pti) gi_base_info_unref(GI_BASE_INFO(pti));
                    gi_base_info_unref(GI_BASE_INFO(pinfo));
                    break;
                }
                gi_base_info_unref(GI_BASE_INFO(pinfo));
            }
            if (is_void_type) continue;
            if (!found_in_gir) {
                GIBaseInfo* bi = gi_repository_find_by_gtype(get_repo(), specs[i]->value_type);
                if (!bi) continue;
                gi_base_info_unref(bi);
            }
        }
        bool readable = (specs[i]->flags & G_PARAM_READABLE) != 0;
        bool writable = (specs[i]->flags & G_PARAM_WRITABLE) != 0 &&
                        (specs[i]->flags & G_PARAM_CONSTRUCT_ONLY) == 0;
        cb(specs[i]->name, readable, writable, userdata);
    }
    if (obj_info) gi_base_info_unref(obj_info);
    g_free(specs);
    g_type_class_unref(klass);
}

bool gi_bridge_find_gtype_info(uint64_t gtype, char** out_ns, char** out_name) {
    /* 1. First walk concrete ancestor classes up to (excluding) GObject, so internal
          non-introspected subclasses (e.g., GtkGizmo -> GtkWidget) resolve to their
          concrete introspected superclass rather than an implemented GInterface
          such as GtkAccessible or GtkBuildable. */
    GType cur = (GType)gtype;
    while (cur != G_TYPE_INVALID && cur != 0 && cur != G_TYPE_OBJECT) {
        GIBaseInfo* info = gi_repository_find_by_gtype(get_repo(), cur);
        if (info) {
            if (out_ns) *out_ns = g_strdup(gi_base_info_get_namespace(info));
            if (out_name) *out_name = g_strdup(gi_base_info_get_name(info));
            gi_base_info_unref(info);
            return true;
        }
        cur = g_type_parent(cur);
    }
    /* 2. For direct GObject subclasses with no concrete GI superclass (e.g.,
          GLocalFile -> GObject implementing GFile), check implemented GInterfaces. */
    cur = (GType)gtype;
    while (cur != G_TYPE_INVALID && cur != 0) {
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
    /* 3. Finally fall back to GObject.Object if it is a GObject. */
    if (g_type_is_a((GType)gtype, G_TYPE_OBJECT)) {
        GIBaseInfo* info = gi_repository_find_by_gtype(get_repo(), G_TYPE_OBJECT);
        if (info) {
            if (out_ns) *out_ns = g_strdup(gi_base_info_get_namespace(info));
            if (out_name) *out_name = g_strdup(gi_base_info_get_name(info));
            gi_base_info_unref(info);
            return true;
        }
    }
    return false;
}

static bool bval_to_gvalue(const GiBridgeVal* v, GType target_type, GValue* out_gv) {
    memset(out_gv, 0, sizeof(*out_gv));
    g_value_init(out_gv, target_type);
    if (target_type == G_TYPE_CHAR) {
        g_value_set_schar(out_gv, (gint8)bval_as_i64(v));
    } else if (target_type == G_TYPE_UCHAR) {
        g_value_set_uchar(out_gv, (guchar)bval_as_u64(v));
    } else if (target_type == G_TYPE_BOOLEAN) {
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
    } else if (g_type_is_a(target_type, G_TYPE_PARAM)) {
        g_value_set_param(out_gv, (v && v->ptr_val) ? (GParamSpec*)v->ptr_val : NULL);
    } else if (g_type_is_a(target_type, G_TYPE_OBJECT) || G_TYPE_IS_INTERFACE(target_type)) {
        g_value_set_object(out_gv, (v && v->tag == GI_BVAL_GOBJECT) ? v->ptr_val : NULL);
    } else if (target_type == G_TYPE_VARIANT) {
        g_value_set_variant(out_gv, (v && v->ptr_val) ? (GVariant*)v->ptr_val : NULL);
    } else if (target_type == G_TYPE_GTYPE) {
        g_value_set_gtype(out_gv, (GType)bval_as_u64(v));
    } else if (target_type == G_TYPE_VALUE) {
        if (v && v->tag == GI_BVAL_BOXED && v->gtype_val == (uint64_t)G_TYPE_VALUE && v->ptr_val) {
            g_value_set_boxed(out_gv, v->ptr_val);
        } else if (v && v->tag != GI_BVAL_NULL && v->tag != GI_BVAL_VOID) {
            GValue inner = G_VALUE_INIT;
            bval_to_auto_gvalue(v, &inner);
            g_value_set_boxed(out_gv, &inner);
            if (gvalue_is_initialized(&inner)) g_value_unset(&inner);
        } else {
            g_value_set_boxed(out_gv, NULL);
        }
    } else if (target_type == G_TYPE_ERROR) {
        if (v && v->tag == GI_BVAL_GERROR) {
            GQuark domain = (GQuark)(v->u64_val >> 32);
            gint code = (gint)(uint32_t)(v->u64_val & 0xFFFFFFFFu);
            const char* msg = v->str_val ? v->str_val : "";
            g_value_take_boxed(out_gv, g_error_new_literal(domain, code, msg));
        } else if (v && v->tag == GI_BVAL_BOXED && v->ptr_val) {
            g_value_set_boxed(out_gv, v->ptr_val);
        } else {
            g_value_set_boxed(out_gv, NULL);
        }
    } else if (target_type == G_TYPE_STRV) {
        if (!v || v->tag == GI_BVAL_NULL || v->tag == GI_BVAL_VOID) {
            g_value_set_boxed(out_gv, NULL);
        } else if (v->tag == GI_BVAL_STRV) {
            g_value_set_boxed(out_gv, v->ptr_val);
        } else if (v->tag == GI_BVAL_LIST) {
            const GiBridgeVal* items = (const GiBridgeVal*)v->ptr_val;
            char** sv = g_new0(char*, v->len + 1);
            for (size_t i = 0; i < v->len; ++i) {
                sv[i] = (items[i].tag == GI_BVAL_STRING && items[i].str_val)
                    ? g_strdup(items[i].str_val)
                    : g_strdup("");
            }
            g_value_take_boxed(out_gv, sv);
        } else {
            g_value_set_boxed(out_gv, NULL);
        }
    } else if (target_type == G_TYPE_BYTE_ARRAY) {
        if (!v || v->tag == GI_BVAL_NULL || v->tag == GI_BVAL_VOID) {
            g_value_set_boxed(out_gv, NULL);
        } else if (v->tag == GI_BVAL_BYTES) {
            GByteArray* ba = g_byte_array_sized_new((guint)v->len);
            if (v->ptr_val && v->len > 0) {
                g_byte_array_append(ba, (const guint8*)v->ptr_val, (guint)v->len);
            }
            g_value_take_boxed(out_gv, ba);
        } else if (v->tag == GI_BVAL_LIST) {
            const GiBridgeVal* items = (const GiBridgeVal*)v->ptr_val;
            GByteArray* ba = g_byte_array_sized_new((guint)v->len);
            for (size_t i = 0; i < v->len; ++i) {
                guint8 b = (guint8)(bval_as_i64(&items[i]) & 0xff);
                g_byte_array_append(ba, &b, 1);
            }
            g_value_take_boxed(out_gv, ba);
        } else if (v->tag == GI_BVAL_STRING && v->str_val) {
            size_t slen = v->len ? v->len : strlen(v->str_val);
            GByteArray* ba = g_byte_array_sized_new((guint)slen);
            if (slen > 0) {
                g_byte_array_append(ba, (const guint8*)v->str_val, (guint)slen);
            }
            g_value_take_boxed(out_gv, ba);
        } else if (v->tag == GI_BVAL_BOXED && v->ptr_val) {
            g_value_set_boxed(out_gv, v->ptr_val);
        } else {
            g_value_set_boxed(out_gv, NULL);
        }
    } else if (g_type_is_a(target_type, G_TYPE_BOXED)) {
        g_value_set_boxed(out_gv, (v && v->ptr_val) ? v->ptr_val : NULL);
    } else if (target_type == G_TYPE_POINTER || target_type == (GType)gi_bridge_gtype_jsobject()) {
        g_value_set_pointer(out_gv, v ? v->ptr_val : NULL);
    } else if (G_TYPE_IS_INSTANTIATABLE(target_type) && G_TYPE_IS_VALUE_TYPE(target_type)) {
        g_value_set_instance(out_gv, (v && v->ptr_val) ? v->ptr_val : NULL);
    } else {
        g_value_unset(out_gv);
        return false;
    }
    return true;
}

static void gvalue_to_bval_ex(const GValue* gv, GiBridgeVal* out, bool borrowed) {
    out->tag = GI_BVAL_VOID;
    out->owned = false;
    out->str_val = NULL;
    out->ptr_val = NULL;
    out->len = 0;
    out->gtype_val = 0;

    if (!gv || !gvalue_is_initialized(gv)) {
        return;
    }
    if (G_VALUE_TYPE(gv) == G_TYPE_ENUM) {
        out->tag = GI_BVAL_INT64;
        out->i64_val = (int64_t)gv->data[0].v_long;
        return;
    }
    if (G_VALUE_TYPE(gv) == G_TYPE_FLAGS) {
        out->tag = GI_BVAL_UINT64;
        out->u64_val = (uint64_t)gv->data[0].v_ulong;
        return;
    }
    GType t = G_VALUE_TYPE(gv);
    switch (G_TYPE_FUNDAMENTAL(t)) {
        case G_TYPE_CHAR:
            out->tag = GI_BVAL_INT64;
            out->i64_val = g_value_get_schar(gv);
            return;
        case G_TYPE_UCHAR:
            out->tag = GI_BVAL_UINT64;
            out->u64_val = g_value_get_uchar(gv);
            return;
        case G_TYPE_BOOLEAN:
            out->tag = GI_BVAL_BOOL;
            out->i64_val = g_value_get_boolean(gv) ? 1 : 0;
            return;
        case G_TYPE_INT:
            out->tag = GI_BVAL_INT64;
            out->i64_val = g_value_get_int(gv);
            return;
        case G_TYPE_UINT:
            out->tag = GI_BVAL_UINT64;
            out->u64_val = g_value_get_uint(gv);
            return;
        case G_TYPE_LONG: {
            int64_t lv = (int64_t)g_value_get_long(gv);
            warn_unsafe_i64(lv);
            out->tag = GI_BVAL_INT64;
            out->i64_val = lv;
            return;
        }
        case G_TYPE_ULONG: {
            uint64_t uv = (uint64_t)g_value_get_ulong(gv);
            warn_unsafe_u64(uv);
            out->tag = GI_BVAL_UINT64;
            out->u64_val = uv;
            return;
        }
        case G_TYPE_INT64: {
            int64_t v64 = g_value_get_int64(gv);
            warn_unsafe_i64(v64);
            out->tag = GI_BVAL_INT64;
            out->i64_val = v64;
            return;
        }
        case G_TYPE_UINT64: {
            uint64_t u64 = g_value_get_uint64(gv);
            warn_unsafe_u64(u64);
            out->tag = GI_BVAL_UINT64;
            out->u64_val = u64;
            return;
        }
        case G_TYPE_FLOAT: {
            double d = (double)g_value_get_float(gv);
            out->tag = GI_BVAL_DOUBLE;
            out->f64_val = isnan(d) ? NAN : d;
            return;
        }
        case G_TYPE_DOUBLE: {
            double d = g_value_get_double(gv);
            out->tag = GI_BVAL_DOUBLE;
            out->f64_val = isnan(d) ? NAN : d;
            return;
        }
        case G_TYPE_STRING: {
            const char* s = g_value_get_string(gv);
            if (!s) {
                out->tag = GI_BVAL_NULL;
            } else {
                out->tag = GI_BVAL_STRING;
                if (borrowed) {
                    out->str_val = (char*)s;
                    out->len = strlen(s);
                    out->owned = false;
                } else {
                    out->str_val = g_strdup(s);
                    out->len = strlen(out->str_val);
                    out->owned = true;
                }
            }
            return;
        }
        case G_TYPE_ENUM:
            out->tag = GI_BVAL_INT64;
            out->i64_val = g_value_get_enum(gv);
            return;
        case G_TYPE_FLAGS:
            out->tag = GI_BVAL_UINT64;
            out->u64_val = g_value_get_flags(gv);
            return;
        case G_TYPE_PARAM: {
            GParamSpec* ps = g_value_get_param(gv);
            if (!ps) {
                out->tag = GI_BVAL_NULL;
            } else {
                out->tag = GI_BVAL_PSPEC;
                out->ptr_val = borrowed ? (void*)ps : (void*)g_param_spec_ref(ps);
                out->owned = !borrowed;
            }
            return;
        }
        case G_TYPE_OBJECT:
        case G_TYPE_INTERFACE: {
            GObject* o = (G_TYPE_FUNDAMENTAL(t) == G_TYPE_OBJECT)
                ? g_value_get_object(gv)
                : (GObject*)g_value_peek_pointer(gv);
            if (!o) {
                out->tag = GI_BVAL_NULL;
            } else if (G_IS_OBJECT(o)) {
                out->tag = GI_BVAL_GOBJECT;
                out->ptr_val = borrowed ? (void*)o : (void*)g_object_ref(o);
                out->gtype_val = (uint64_t)G_OBJECT_TYPE(o);
                out->owned = !borrowed;
            } else {
                out->tag = GI_BVAL_POINTER;
                out->ptr_val = (void*)o;
                out->gtype_val = (uint64_t)t;
            }
            return;
        }
        case G_TYPE_VARIANT: {
            GVariant* var = g_value_get_variant(gv);
            if (!var) {
                out->tag = GI_BVAL_NULL;
            } else {
                out->tag = GI_BVAL_BOXED;
                out->ptr_val = borrowed ? (void*)var : (void*)g_variant_ref_sink(var);
                out->gtype_val = (uint64_t)G_TYPE_VARIANT;
                out->owned = !borrowed;
            }
            return;
        }
        case G_TYPE_BOXED: {
            if (t == G_TYPE_GTYPE) {
                out->tag = GI_BVAL_GTYPE;
                out->gtype_val = (uint64_t)g_value_get_gtype(gv);
                return;
            }
            if (t == G_TYPE_ERROR) {
                const GError* ge = (const GError*)g_value_get_boxed(gv);
                if (!ge) {
                    out->tag = GI_BVAL_NULL;
                } else {
                    out->tag = GI_BVAL_GERROR;
                    out->u64_val = ((uint64_t)ge->domain << 32) | (uint64_t)(uint32_t)ge->code;
                    out->str_val = g_strdup(ge->message ? ge->message : "");
                    out->len = strlen(out->str_val);
                    out->owned = true;
                }
                return;
            }
            if (t == G_TYPE_STRV) {
                const char* const* sv = (const char* const*)g_value_get_boxed(gv);
                out->tag = GI_BVAL_STRV;
                if (sv) {
                    out->ptr_val = (void*)g_strdupv((char**)sv);
                    out->owned = true;
                } else {
                    out->ptr_val = NULL;
                    out->owned = false;
                }
                return;
            }
            if (t == G_TYPE_BYTE_ARRAY) {
                GByteArray* ba = (GByteArray*)g_value_get_boxed(gv);
                if (!ba) {
                    out->tag = GI_BVAL_NULL;
                } else {
                    out->tag = GI_BVAL_BYTES;
                    out->len = ba->len;
                    out->ptr_val = ba->len ? g_memdup2(ba->data, ba->len) : NULL;
                    out->owned = (out->ptr_val != NULL);
                }
                return;
            }
            if (t == G_TYPE_VALUE) {
                const GValue* inner = (const GValue*)g_value_get_boxed(gv);
                if (!inner || !gvalue_is_initialized(inner)) {
                    out->tag = GI_BVAL_NULL;
                } else {
                    gvalue_to_bval_ex(inner, out, borrowed);
                }
                return;
            }
            void* p = borrowed ? g_value_get_boxed(gv) : g_value_dup_boxed(gv);
            if (!p) {
                out->tag = GI_BVAL_NULL;
            } else {
                out->tag = GI_BVAL_BOXED;
                out->ptr_val = p;
                out->gtype_val = (uint64_t)t;
                out->owned = !borrowed;
            }
            return;
        }
        default:
            if (t == G_TYPE_GTYPE) {
                out->tag = GI_BVAL_GTYPE;
                out->gtype_val = (uint64_t)g_value_get_gtype(gv);
            } else if (t == (GType)gi_bridge_gtype_jsobject()) {
                out->tag = GI_BVAL_POINTER;
                out->ptr_val = g_value_get_pointer(gv);
                out->gtype_val = (uint64_t)t;
            } else if (G_TYPE_IS_INSTANTIATABLE(t) && G_TYPE_IS_VALUE_TYPE(t)) {
                void* p = g_value_peek_pointer(gv);
                if (!p) {
                    out->tag = GI_BVAL_NULL;
                } else {
                    out->tag = GI_BVAL_GOBJECT;
                    out->ptr_val = p;
                    out->gtype_val = (uint64_t)t;
                    out->owned = false;
                }
            } else {
                out->tag = GI_BVAL_POINTER;
                out->ptr_val = g_value_peek_pointer(gv);
            }
            return;
    }
}

static inline void gvalue_to_bval(const GValue* gv, GiBridgeVal* out) {
    gvalue_to_bval_ex(gv, out, false);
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
    if (G_TYPE_IS_ABSTRACT(gt)) {
        char* msg = g_strdup_printf("Cannot instantiate abstract type %s", g_type_name(gt));
        set_err(out_err, msg);
        g_free(msg);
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
    /* For GInitiallyUnowned (including GTK 4 widgets AND GtkWindow/GtkApplicationWindow
       whose init already sunk the floating ref for GTK's toplevel list), always call
       g_object_ref_sink so the JS wrapper owns a real reference with zero double-unref. */
    if (G_IS_INITIALLY_UNOWNED(obj) || g_object_is_floating(obj)) {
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

static GiBridgeToggleFn g_bridge_toggle_cb = NULL;

static void bridge_toggle_notify(gpointer data, GObject* object, gboolean is_last_ref) {
    GiBridgeToggleFn cb = __atomic_load_n(&g_bridge_toggle_cb, __ATOMIC_ACQUIRE);
    if (cb) {
        cb(data, object, is_last_ref != FALSE);
    }
}

void* gi_bridge_gobject_attach_toggle_ref(void* obj,
                                          bool take_existing_ref,
                                          GiBridgeToggleFn cb,
                                          void* userdata) {
    if (!obj || !G_IS_OBJECT(obj) || !cb) return NULL;
    GObject* gobj = G_OBJECT(obj);
    if (!take_existing_ref) {
        g_object_ref_sink(gobj);
    } else if (g_object_is_floating(gobj)) {
        g_object_ref_sink(gobj);
    }
    __atomic_store_n(&g_bridge_toggle_cb, cb, __ATOMIC_RELEASE);
    g_object_add_toggle_ref(gobj, bridge_toggle_notify, userdata);
    g_object_unref(gobj);
    return userdata;
}

void gi_bridge_gobject_detach_toggle_ref(void* obj, void* toggle_handle) {
    if (!obj || !toggle_handle) return;
    g_object_remove_toggle_ref(G_OBJECT(obj), bridge_toggle_notify, toggle_handle);
}

uint32_t gi_bridge_gobject_ref_count(void* obj) {
    if (!obj || !G_IS_OBJECT(obj)) return 0;
    return g_atomic_int_get(&((GObject*)obj)->ref_count);
}

uint64_t gi_bridge_gobject_get_type(void* obj) {
    if (!obj) return G_TYPE_INVALID;
    return (uint64_t)G_OBJECT_TYPE(obj);
}

const char* gi_bridge_gtype_name(uint64_t gtype) {
    return g_type_name((GType)gtype);
}

uint64_t gi_bridge_gtype_from_name(const char* name) {
    return name ? (uint64_t)g_type_from_name(name) : (uint64_t)G_TYPE_INVALID;
}

bool gi_bridge_gtype_is_a(uint64_t gtype, uint64_t is_a) {
    return g_type_is_a((GType)gtype, (GType)is_a);
}

uint64_t gi_bridge_gtype_invalid(void) { return (uint64_t)G_TYPE_INVALID; }
uint64_t gi_bridge_gtype_none(void) { return (uint64_t)G_TYPE_NONE; }
uint64_t gi_bridge_gtype_interface(void) { return (uint64_t)G_TYPE_INTERFACE; }
uint64_t gi_bridge_gtype_char(void) { return (uint64_t)G_TYPE_CHAR; }
uint64_t gi_bridge_gtype_uchar(void) { return (uint64_t)G_TYPE_UCHAR; }
uint64_t gi_bridge_gtype_boolean(void) { return (uint64_t)G_TYPE_BOOLEAN; }
uint64_t gi_bridge_gtype_int(void) { return (uint64_t)G_TYPE_INT; }
uint64_t gi_bridge_gtype_uint(void) { return (uint64_t)G_TYPE_UINT; }
uint64_t gi_bridge_gtype_long(void) { return (uint64_t)G_TYPE_LONG; }
uint64_t gi_bridge_gtype_ulong(void) { return (uint64_t)G_TYPE_ULONG; }
uint64_t gi_bridge_gtype_int64(void) { return (uint64_t)G_TYPE_INT64; }
uint64_t gi_bridge_gtype_uint64(void) { return (uint64_t)G_TYPE_UINT64; }
uint64_t gi_bridge_gtype_enum(void) { return (uint64_t)G_TYPE_ENUM; }
uint64_t gi_bridge_gtype_flags(void) { return (uint64_t)G_TYPE_FLAGS; }
uint64_t gi_bridge_gtype_float(void) { return (uint64_t)G_TYPE_FLOAT; }
uint64_t gi_bridge_gtype_double(void) { return (uint64_t)G_TYPE_DOUBLE; }
uint64_t gi_bridge_gtype_string(void) { return (uint64_t)G_TYPE_STRING; }
uint64_t gi_bridge_gtype_pointer(void) { return (uint64_t)G_TYPE_POINTER; }
uint64_t gi_bridge_gtype_boxed(void) { return (uint64_t)G_TYPE_BOXED; }
uint64_t gi_bridge_gtype_param(void) { return (uint64_t)G_TYPE_PARAM; }
uint64_t gi_bridge_gtype_object(void) { return (uint64_t)G_TYPE_OBJECT; }
uint64_t gi_bridge_gtype_gtype(void) { return (uint64_t)G_TYPE_GTYPE; }
uint64_t gi_bridge_gtype_variant(void) { return (uint64_t)G_TYPE_VARIANT; }
uint64_t gi_bridge_gtype_bytes(void) { return (uint64_t)G_TYPE_BYTES; }
uint64_t gi_bridge_gtype_value(void) { return (uint64_t)G_TYPE_VALUE; }
uint64_t gi_bridge_gtype_strv(void) { return (uint64_t)G_TYPE_STRV; }

/* ---------------- GParamSpec Inspection Helpers ---------------- */

bool gi_bridge_gobject_prop_accessors(uint64_t gtype,
                                      const char* prop_name,
                                      char** out_getter,
                                      char** out_setter) {
    if (out_getter) *out_getter = NULL;
    if (out_setter) *out_setter = NULL;
    if (!prop_name || gtype == G_TYPE_INVALID || gtype == G_TYPE_NONE) return false;

    char* cname = canonicalize_prop_name(prop_name);
    GIRepository* repo = get_repo();
    GType cur = (GType)gtype;
    bool found = false;
    while (cur != G_TYPE_INVALID && cur != 0 && !found) {
        GIBaseInfo* info = gi_repository_find_by_gtype(repo, cur);
        if (info) {
            unsigned int n = 0;
            bool is_obj = GI_IS_OBJECT_INFO(info);
            bool is_iface = GI_IS_INTERFACE_INFO(info);
            if (is_obj) n = gi_object_info_get_n_properties(GI_OBJECT_INFO(info));
            else if (is_iface) n = gi_interface_info_get_n_properties(GI_INTERFACE_INFO(info));
            for (unsigned int i = 0; i < n; ++i) {
                GIPropertyInfo* pi = is_obj
                    ? gi_object_info_get_property(GI_OBJECT_INFO(info), i)
                    : gi_interface_info_get_property(GI_INTERFACE_INFO(info), i);
                if (!pi) continue;
                const char* pname = gi_base_info_get_name(GI_BASE_INFO(pi));
                char* pcname = pname ? canonicalize_prop_name(pname) : NULL;
                if (pcname && strcmp(pcname, cname) == 0) {
                    GIFunctionInfo* gf = gi_property_info_get_getter(pi);
                    if (gf) {
                        const char* gn = gi_base_info_get_name(GI_BASE_INFO(gf));
                        if (gn && out_getter) *out_getter = g_strdup(gn);
                        gi_base_info_unref(GI_BASE_INFO(gf));
                    }
                    GIFunctionInfo* sf = gi_property_info_get_setter(pi);
                    if (sf) {
                        const char* sn = gi_base_info_get_name(GI_BASE_INFO(sf));
                        if (sn && out_setter) *out_setter = g_strdup(sn);
                        gi_base_info_unref(GI_BASE_INFO(sf));
                    }
                    found = (out_getter && *out_getter) || (out_setter && *out_setter);
                    g_free(pcname);
                    gi_base_info_unref(GI_BASE_INFO(pi));
                    break;
                }
                g_free(pcname);
                gi_base_info_unref(GI_BASE_INFO(pi));
            }
            gi_base_info_unref(info);
        }
        cur = g_type_parent(cur);
    }
    g_free(cname);
    return found;
}

void* gi_bridge_gobject_find_raw_pspec(uint64_t gtype, const char* prop_name) {
    if (!prop_name || gtype == G_TYPE_INVALID || gtype == G_TYPE_NONE) return NULL;
    GType gt = (GType)gtype;
    char* cname = canonicalize_prop_name(prop_name);
    GParamSpec* ps = NULL;
    if (G_TYPE_IS_CLASSED(gt) && g_type_is_a(gt, G_TYPE_OBJECT)) {
        GObjectClass* klass = g_type_class_ref(gt);
        if (klass) {
            ps = g_object_class_find_property(klass, cname);
            if (ps) g_param_spec_ref(ps);
            g_type_class_unref(klass);
        }
    } else if (G_TYPE_IS_INTERFACE(gt)) {
        gpointer iface = g_type_default_interface_ref(gt);
        if (iface) {
            ps = g_object_interface_find_property(iface, cname);
            if (ps) g_param_spec_ref(ps);
            g_type_default_interface_unref(iface);
        }
    }
    g_free(cname);
    return ps;
}

size_t gi_bridge_gobject_list_raw_pspecs(uint64_t gtype, void*** out_pspecs) {
    if (out_pspecs) *out_pspecs = NULL;
    if (!out_pspecs || gtype == G_TYPE_INVALID || gtype == G_TYPE_NONE) return 0;
    GType gt = (GType)gtype;
    guint n_props = 0;
    GParamSpec** specs = NULL;
    if (G_TYPE_IS_CLASSED(gt) && g_type_is_a(gt, G_TYPE_OBJECT)) {
        GObjectClass* klass = g_type_class_ref(gt);
        if (klass) {
            specs = g_object_class_list_properties(klass, &n_props);
            g_type_class_unref(klass);
        }
    } else if (G_TYPE_IS_INTERFACE(gt)) {
        gpointer iface = g_type_default_interface_ref(gt);
        if (iface) {
            specs = g_object_interface_list_properties(iface, &n_props);
            g_type_default_interface_unref(iface);
        }
    }
    if (!specs || n_props == 0) {
        g_free(specs);
        return 0;
    }
    for (guint i = 0; i < n_props; ++i) {
        if (specs[i]) g_param_spec_ref(specs[i]);
    }
    *out_pspecs = (void**)specs;
    return (size_t)n_props;
}

void gi_bridge_free_ptr_array(void* ptr) {
    g_free(ptr);
}

void gi_bridge_pspec_ref(void* pspec) {
    if (pspec) g_param_spec_ref((GParamSpec*)pspec);
}

void gi_bridge_pspec_unref(void* pspec) {
    if (pspec) g_param_spec_unref((GParamSpec*)pspec);
}

const char* gi_bridge_pspec_get_name(void* pspec) {
    return pspec ? g_param_spec_get_name((GParamSpec*)pspec) : "";
}

const char* gi_bridge_pspec_get_nick(void* pspec) {
    return pspec ? g_param_spec_get_nick((GParamSpec*)pspec) : "";
}

const char* gi_bridge_pspec_get_blurb(void* pspec) {
    return pspec ? g_param_spec_get_blurb((GParamSpec*)pspec) : "";
}

uint32_t gi_bridge_pspec_get_flags(void* pspec) {
    return pspec ? (uint32_t)((GParamSpec*)pspec)->flags : 0;
}

uint64_t gi_bridge_pspec_get_value_type(void* pspec) {
    return pspec ? (uint64_t)((GParamSpec*)pspec)->value_type : (uint64_t)G_TYPE_INVALID;
}

uint64_t gi_bridge_pspec_get_owner_type(void* pspec) {
    return pspec ? (uint64_t)((GParamSpec*)pspec)->owner_type : (uint64_t)G_TYPE_INVALID;
}

bool gi_bridge_pspec_get_default_value(void* pspec, GiBridgeVal* out_val) {
    if (!pspec || !out_val) return false;
    const GValue* def = g_param_spec_get_default_value((GParamSpec*)pspec);
    if (!def || !G_IS_VALUE(def)) {
        memset(out_val, 0, sizeof(*out_val));
        out_val->tag = GI_BVAL_NULL;
        return true;
    }
    gvalue_to_bval(def, out_val);
    return true;
}

bool gi_bridge_gobject_get_property_gvalue(void* obj, const char* prop_name,
                                           void* gvalue_ptr, char** out_err) {
    if (!obj || !G_IS_OBJECT(obj) || !prop_name || !gvalue_ptr) {
        set_err(out_err, "invalid arguments to gobject_get_property_gvalue");
        return false;
    }
    char* cname = canonicalize_prop_name(prop_name);
    GValue* gv = (GValue*)gvalue_ptr;
    if (!G_IS_VALUE(gv)) {
        GParamSpec* ps = g_object_class_find_property(G_OBJECT_GET_CLASS(obj), cname);
        if (!ps) {
            char* msg = g_strdup_printf("GObject property not found: %s", cname);
            set_err(out_err, msg);
            g_free(msg);
            g_free(cname);
            return false;
        }
        g_value_init(gv, ps->value_type);
    }
    g_object_get_property(G_OBJECT(obj), cname, gv);
    g_free(cname);
    return true;
}

bool gi_bridge_gobject_set_property_gvalue(void* obj, const char* prop_name,
                                           void* gvalue_ptr, char** out_err) {
    if (!obj || !G_IS_OBJECT(obj) || !prop_name || !gvalue_ptr) {
        set_err(out_err, "invalid arguments to gobject_set_property_gvalue");
        return false;
    }
    char* cname = canonicalize_prop_name(prop_name);
    g_object_set_property(G_OBJECT(obj), cname, (const GValue*)gvalue_ptr);
    g_free(cname);
    return true;
}

/* ---------------- Fast Direct GParamSpec Property Accessors ---------------- */

typedef struct {
    GParamSpec* pspec;
    GParamSpec* target_pspec;
    GType owner_type;
    GType value_type;
    guint param_id;
    GParamFlags flags;
    GQuark name_quark;
} GiCachedPropSpec;

static GHashTable* pspec_cache(void) {
    static GHashTable* cache = NULL;
    if (!cache) {
        cache = g_hash_table_new(g_str_hash, g_str_equal);
    }
    return cache;
}

void* gi_bridge_gobject_find_pspec(uint64_t gtype, const char* kebab_name) {
    if (!kebab_name || gtype == G_TYPE_INVALID || gtype == G_TYPE_NONE) return NULL;
    char key_buf[256];
    int n = snprintf(key_buf, sizeof(key_buf), "%lx|%s", (unsigned long)gtype, kebab_name);
    GHashTable* cache = pspec_cache();
    if (n > 0 && (size_t)n < sizeof(key_buf)) {
        void* cached = g_hash_table_lookup(cache, key_buf);
        if (cached) return cached;
    }

    if (!G_TYPE_IS_CLASSED((GType)gtype) || !g_type_is_a((GType)gtype, G_TYPE_OBJECT)) return NULL;
    GObjectClass* klass = g_type_class_ref((GType)gtype);
    if (!klass) return NULL;
    GParamSpec* ps = g_object_class_find_property(klass, kebab_name);
    GiCachedPropSpec* cps = NULL;
    if (ps) {
        g_param_spec_ref(ps);
        GParamSpec* target = g_param_spec_get_redirect_target(ps);
        if (!target) target = ps;
        cps = g_new0(GiCachedPropSpec, 1);
        cps->pspec = ps;
        cps->target_pspec = target;
        cps->owner_type = ps->owner_type;
        cps->value_type = target->value_type;
        cps->param_id = ps->param_id;
        cps->flags = target->flags;
        cps->name_quark = g_quark_from_string(ps->name);
        if (n > 0 && (size_t)n < sizeof(key_buf)) {
            g_hash_table_insert(cache, g_strdup(key_buf), cps);
        }
    }
    g_type_class_unref(klass);
    return cps;
}

/* ---------------- ABI v3 Direct Fast-Path Helpers ---------------- */

GiBridgeFastI64Fn0 gi_bridge_get_fast_i64_0_fn_ptr(const char* ns, const char* func_name) {
    if (!ns || !func_name) return NULL;
    const GiCompiledFunc* cfn = gi_bridge_compile_function(ns, NULL, func_name);
    if (!cfn || cfn->is_method || cfn->is_ctor || cfn->throws ||
        cfn->n_in_gi != 0 || cfn->n_out_gi != 0 || cfn->ret_tag != GI_TYPE_TAG_INT64) {
        return NULL;
    }
    if (cfn->has_invoker && cfn->invoker.native_address != NULL) {
        return (GiBridgeFastI64Fn0)cfn->invoker.native_address;
    }
    return NULL;
}

void* gi_bridge_get_fast_void_method_0_fn_ptr(const char* ns,
                                              const char* owner_name,
                                              const char* func_name) {
    if (!ns || !owner_name || !func_name) return NULL;
    const GiCompiledFunc* cfn = gi_bridge_compile_function(ns, owner_name, func_name);
    if (!cfn || !cfn->is_method || cfn->is_ctor || cfn->throws || cfn->instance_transfer_full ||
        cfn->n_args != 0 || cfn->n_in_gi != 1 || cfn->n_out_gi != 0 ||
        cfn->ret_tag != GI_TYPE_TAG_VOID) {
        return NULL;
    }
    if (cfn->has_invoker && cfn->invoker.native_address != NULL) {
        return cfn->invoker.native_address;
    }
    return NULL;
}

void gi_bridge_invoke_fast_void_method_0(void* native_ptr, void* fn_ptr) {
    if (G_LIKELY(native_ptr && fn_ptr)) {
        ((void (*)(void*))fn_ptr)(native_ptr);
    }
}

void gi_bridge_gaction_activate_null(void* obj, void* unused) {
    (void)unused;
    if (G_LIKELY(obj != NULL)) {
        g_action_activate(G_ACTION(obj), NULL);
    }
}

uint64_t gi_bridge_pspec_value_type(void* pspec_ptr) {
    if (!pspec_ptr) return (uint64_t)G_TYPE_INVALID;
    GiCachedPropSpec* cps = (GiCachedPropSpec*)pspec_ptr;
    return (uint64_t)cps->value_type;
}

static inline void fast_set_gvalue_direct(GObject* gobj, GiCachedPropSpec* cps, GValue* gv, bool need_validate) {
    GObjectClass* klass = G_OBJECT_GET_CLASS(gobj);
    if (G_LIKELY(G_TYPE_FROM_CLASS(klass) == cps->owner_type &&
                 (cps->flags & G_PARAM_WRITABLE) != 0 &&
                 klass->set_property != NULL)) {
        if (need_validate) {
            g_param_value_validate(cps->target_pspec, gv);
        }
        static guint notify_sig_id = 0;
        if (G_UNLIKELY(notify_sig_id == 0)) {
            notify_sig_id = g_signal_lookup("notify", G_TYPE_OBJECT);
        }
        if ((cps->flags & G_PARAM_EXPLICIT_NOTIFY) ||
            !g_signal_has_handler_pending(gobj, notify_sig_id, cps->name_quark, TRUE)) {
            klass->set_property(gobj, cps->param_id, gv, cps->target_pspec);
        } else {
            g_object_freeze_notify(gobj);
            klass->set_property(gobj, cps->param_id, gv, cps->target_pspec);
            g_object_notify_by_pspec(gobj, cps->pspec);
            g_object_thaw_notify(gobj);
        }
    } else {
        g_object_set_property(gobj, cps->pspec->name, gv);
    }
}

bool gi_bridge_gobject_get_bool_fast(void* obj, void* pspec_ptr) {
    if (G_UNLIKELY(!obj || !pspec_ptr)) return false;
    GiCachedPropSpec* cps = (GiCachedPropSpec*)pspec_ptr;
    GObject* gobj = (GObject*)obj;
    GObjectClass* klass = G_OBJECT_GET_CLASS(gobj);
    GValue gv = G_VALUE_INIT;
    g_value_init(&gv, G_TYPE_BOOLEAN);
    if (G_LIKELY(G_TYPE_FROM_CLASS(klass) == cps->owner_type && klass->get_property != NULL)) {
        klass->get_property(gobj, cps->param_id, &gv, cps->target_pspec);
    } else {
        g_object_get_property(gobj, cps->pspec->name, &gv);
    }
    return g_value_get_boolean(&gv) != FALSE;
}

void gi_bridge_gobject_set_bool_fast(void* obj, bool value, void* pspec_ptr) {
    if (G_UNLIKELY(!obj || !pspec_ptr)) return;
    GiCachedPropSpec* cps = (GiCachedPropSpec*)pspec_ptr;
    if (G_UNLIKELY((cps->flags & G_PARAM_CONSTRUCT_ONLY) != 0)) return;
    GValue gv = G_VALUE_INIT;
    g_value_init(&gv, G_TYPE_BOOLEAN);
    g_value_set_boolean(&gv, value ? TRUE : FALSE);
    fast_set_gvalue_direct((GObject*)obj, cps, &gv, false);
}

int32_t gi_bridge_gobject_get_i32_fast(void* obj, void* pspec_ptr) {
    if (G_UNLIKELY(!obj || !pspec_ptr)) return 0;
    GiCachedPropSpec* cps = (GiCachedPropSpec*)pspec_ptr;
    GObject* gobj = (GObject*)obj;
    GObjectClass* klass = G_OBJECT_GET_CLASS(gobj);
    GValue gv = G_VALUE_INIT;
    g_value_init(&gv, cps->value_type);
    if (G_LIKELY(G_TYPE_FROM_CLASS(klass) == cps->owner_type && klass->get_property != NULL)) {
        klass->get_property(gobj, cps->param_id, &gv, cps->target_pspec);
    } else {
        g_object_get_property(gobj, cps->pspec->name, &gv);
    }
    if (cps->value_type == G_TYPE_INT) return g_value_get_int(&gv);
    if (g_type_is_a(cps->value_type, G_TYPE_ENUM)) return g_value_get_enum(&gv);
    return (int32_t)g_value_get_int(&gv);
}

void gi_bridge_gobject_set_i32_fast(void* obj, int32_t value, void* pspec_ptr) {
    if (G_UNLIKELY(!obj || !pspec_ptr)) return;
    GiCachedPropSpec* cps = (GiCachedPropSpec*)pspec_ptr;
    if (G_UNLIKELY((cps->flags & G_PARAM_CONSTRUCT_ONLY) != 0)) return;
    GValue gv = G_VALUE_INIT;
    g_value_init(&gv, cps->value_type);
    if (cps->value_type == G_TYPE_INT) {
        g_value_set_int(&gv, value);
    } else if (g_type_is_a(cps->value_type, G_TYPE_ENUM)) {
        g_value_set_enum(&gv, value);
    } else {
        return;
    }
    fast_set_gvalue_direct((GObject*)obj, cps, &gv, true);
}

double gi_bridge_gobject_get_f64_fast(void* obj, void* pspec_ptr) {
    if (G_UNLIKELY(!obj || !pspec_ptr)) return 0.0;
    GiCachedPropSpec* cps = (GiCachedPropSpec*)pspec_ptr;
    GObject* gobj = (GObject*)obj;
    GObjectClass* klass = G_OBJECT_GET_CLASS(gobj);
    GValue gv = G_VALUE_INIT;
    g_value_init(&gv, cps->value_type);
    if (G_LIKELY(G_TYPE_FROM_CLASS(klass) == cps->owner_type && klass->get_property != NULL)) {
        klass->get_property(gobj, cps->param_id, &gv, cps->target_pspec);
    } else {
        g_object_get_property(gobj, cps->pspec->name, &gv);
    }
    return (cps->value_type == G_TYPE_FLOAT)
        ? (double)g_value_get_float(&gv)
        : g_value_get_double(&gv);
}

void gi_bridge_gobject_set_f64_fast(void* obj, double value, void* pspec_ptr) {
    if (G_UNLIKELY(!obj || !pspec_ptr)) return;
    GiCachedPropSpec* cps = (GiCachedPropSpec*)pspec_ptr;
    if (G_UNLIKELY((cps->flags & G_PARAM_CONSTRUCT_ONLY) != 0)) return;
    GValue gv = G_VALUE_INIT;
    g_value_init(&gv, cps->value_type);
    if (cps->value_type == G_TYPE_FLOAT) {
        g_value_set_float(&gv, (gfloat)value);
    } else {
        g_value_set_double(&gv, value);
    }
    fast_set_gvalue_direct((GObject*)obj, cps, &gv, true);
}

bool gi_bridge_gobject_get_property_pspec(void* obj, void* pspec_ptr,
                                          GiBridgeVal* out_val, char** out_err) {
    if (!obj || !pspec_ptr || !out_val) {
        set_err(out_err, "invalid GObject or GParamSpec");
        return false;
    }
    GiCachedPropSpec* cps = (GiCachedPropSpec*)pspec_ptr;
    GObject* gobj = (GObject*)obj;
    GObjectClass* klass = G_OBJECT_GET_CLASS(gobj);
    GValue gv = G_VALUE_INIT;
    g_value_init(&gv, cps->value_type);

    if (G_TYPE_FROM_CLASS(klass) == cps->owner_type &&
        (cps->flags & G_PARAM_READABLE) != 0 &&
        klass->get_property != NULL) {
        klass->get_property(gobj, cps->param_id, &gv, cps->target_pspec);
    } else {
        g_object_get_property(gobj, cps->pspec->name, &gv);
    }

    gvalue_to_bval(&gv, out_val);
    g_value_unset(&gv);
    return true;
}

bool gi_bridge_gobject_set_property_pspec(void* obj, void* pspec_ptr,
                                          const GiBridgeVal* val, char** out_err) {
    if (!obj || !pspec_ptr || !val) {
        set_err(out_err, "invalid GObject or GParamSpec");
        return false;
    }
    GiCachedPropSpec* cps = (GiCachedPropSpec*)pspec_ptr;
    if ((cps->flags & G_PARAM_CONSTRUCT_ONLY) != 0) {
        g_log("GLib-GObject", G_LOG_LEVEL_CRITICAL,
              "construct property \"%s\" for object '%s' can't be set after construction",
              cps->pspec->name, G_OBJECT_TYPE_NAME(obj));
        return true;
    }
    if ((cps->flags & G_PARAM_WRITABLE) == 0) {
        char* msg = g_strdup_printf("TypeError: Property %s is not writable", cps->pspec->name);
        set_err(out_err, msg);
        g_free(msg);
        return false;
    }
    if (cps->value_type == G_TYPE_INT64) {
        if ((val->tag == GI_BVAL_UINT64 && val->u64_val > (uint64_t)INT64_MAX) ||
            (val->tag == GI_BVAL_DOUBLE &&
             (isnan(val->f64_val) || val->f64_val >= 9223372036854775808.0 || val->f64_val < -9223372036854775808.0))) {
            char* msg = g_strdup_printf("Value is out of range for gint64 property %s", cps->pspec->name);
            set_err(out_err, msg);
            g_free(msg);
            return false;
        }
    } else if (cps->value_type == G_TYPE_UINT64) {
        if ((val->tag == GI_BVAL_INT64 && val->i64_val < 0) ||
            (val->tag == GI_BVAL_DOUBLE &&
             (isnan(val->f64_val) || val->f64_val < 0.0 || val->f64_val >= 18446744073709551616.0))) {
            char* msg = g_strdup_printf("Value is out of range for guint64 property %s", cps->pspec->name);
            set_err(out_err, msg);
            g_free(msg);
            return false;
        }
    }
    GValue gv = G_VALUE_INIT;
    if (!bval_to_gvalue(val, cps->value_type, &gv)) {
        char* msg = g_strdup_printf("Cannot convert JS value to GType %s for property %s",
                                    g_type_name(cps->value_type), cps->pspec->name);
        set_err(out_err, msg);
        g_free(msg);
        return false;
    }

    GObject* gobj = (GObject*)obj;
    GObjectClass* klass = G_OBJECT_GET_CLASS(gobj);
    if (G_TYPE_FROM_CLASS(klass) == cps->owner_type &&
        (cps->flags & G_PARAM_WRITABLE) != 0 &&
        klass->set_property != NULL) {
        g_param_value_validate(cps->target_pspec, &gv);
        static guint notify_sig_id = 0;
        if (G_UNLIKELY(notify_sig_id == 0)) {
            notify_sig_id = g_signal_lookup("notify", G_TYPE_OBJECT);
        }
        if ((cps->flags & G_PARAM_EXPLICIT_NOTIFY) ||
            !g_signal_has_handler_pending(gobj, notify_sig_id, cps->name_quark, TRUE)) {
            klass->set_property(gobj, cps->param_id, &gv, cps->target_pspec);
        } else {
            g_object_freeze_notify(gobj);
            klass->set_property(gobj, cps->param_id, &gv, cps->target_pspec);
            g_object_notify_by_pspec(gobj, cps->pspec);
            g_object_thaw_notify(gobj);
        }
    } else {
        g_object_set_property(gobj, cps->pspec->name, &gv);
    }

    g_value_unset(&gv);
    return true;
}

bool gi_bridge_gobject_get_property(void* obj, const char* prop_name,
                                    GiBridgeVal* out_val, char** out_err) {
    if (!obj || !G_IS_OBJECT(obj) || !prop_name || !out_val) {
        set_err(out_err, "invalid GObject or property name");
        return false;
    }
    char* cname = canonicalize_prop_name(prop_name);
    void* cps = gi_bridge_gobject_find_pspec((uint64_t)G_OBJECT_TYPE(obj), cname);
    if (!cps) {
        char* msg = g_strdup_printf("GObject property not found: %s", cname);
        set_err(out_err, msg);
        g_free(msg);
        g_free(cname);
        return false;
    }
    bool ok = gi_bridge_gobject_get_property_pspec(obj, cps, out_val, out_err);
    g_free(cname);
    return ok;
}

bool gi_bridge_gobject_set_property(void* obj, const char* prop_name,
                                    const GiBridgeVal* val, char** out_err) {
    if (!obj || !G_IS_OBJECT(obj) || !prop_name || !val) {
        set_err(out_err, "invalid GObject or property value");
        return false;
    }
    char* cname = canonicalize_prop_name(prop_name);
    void* cps = gi_bridge_gobject_find_pspec((uint64_t)G_OBJECT_TYPE(obj), cname);
    if (!cps) {
        char* msg = g_strdup_printf("GObject property not found: %s", cname);
        set_err(out_err, msg);
        g_free(msg);
        g_free(cname);
        return false;
    }
    bool ok = gi_bridge_gobject_set_property_pspec(obj, cps, val, out_err);
    g_free(cname);
    return ok;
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
    GITypeInfo* arg_types[16];
    int8_t arg_len_idx[16];
    bool arg_is_len[16];
    bool param_static_scope[16];
    uint8_t n_arg_types;
} BridgeSignalClosure;

static GISignalInfo* find_signal_info_for_gtype(GType gtype, const char* detailed_signal) {
    if (!detailed_signal) return NULL;
    char* sig_copy = g_strdup(detailed_signal);
    char* sep = strstr(sig_copy, "::");
    if (sep) *sep = '\0';
    for (char* p = sig_copy; *p; ++p) {
        if (*p == '_') *p = '-';
    }
    GIRepository* repo = get_repo();
    GType cur = gtype;
    GISignalInfo* found = NULL;
    while (cur != G_TYPE_INVALID && cur != 0 && !found) {
        GIBaseInfo* info = gi_repository_find_by_gtype(repo, cur);
        if (info && GI_IS_OBJECT_INFO(info)) {
            GIObjectInfo* oi = GI_OBJECT_INFO(info);
            unsigned int ns = gi_object_info_get_n_signals(oi);
            for (unsigned int i = 0; i < ns; ++i) {
                GISignalInfo* si = gi_object_info_get_signal(oi, i);
                if (!si) continue;
                const char* nm = gi_base_info_get_name(GI_BASE_INFO(si));
                if (nm) {
                    char* cnm = canonicalize_prop_name(nm);
                    bool eq = (strcmp(cnm, sig_copy) == 0);
                    g_free(cnm);
                    if (eq) {
                        found = si;
                        break;
                    }
                }
                gi_base_info_unref(GI_BASE_INFO(si));
            }
        }
        if (info) gi_base_info_unref(info);
        if (!found) {
            guint n_ifaces = 0;
            GType* ifaces = g_type_interfaces(cur, &n_ifaces);
            for (guint j = 0; j < n_ifaces && !found; ++j) {
                GIBaseInfo* ii = gi_repository_find_by_gtype(repo, ifaces[j]);
                if (ii && GI_IS_INTERFACE_INFO(ii)) {
                    GIInterfaceInfo* ifi = GI_INTERFACE_INFO(ii);
                    unsigned int ns = gi_interface_info_get_n_signals(ifi);
                    for (unsigned int i = 0; i < ns; ++i) {
                        GISignalInfo* si = gi_interface_info_get_signal(ifi, i);
                        if (!si) continue;
                        const char* nm = gi_base_info_get_name(GI_BASE_INFO(si));
                        if (nm) {
                            char* cnm = canonicalize_prop_name(nm);
                            bool eq = (strcmp(cnm, sig_copy) == 0);
                            g_free(cnm);
                            if (eq) {
                                found = si;
                                break;
                            }
                        }
                        gi_base_info_unref(GI_BASE_INFO(si));
                    }
                }
                if (ii) gi_base_info_unref(ii);
            }
            g_free(ifaces);
        }
        cur = g_type_parent(cur);
    }
    g_free(sig_copy);
    return found;
}

static void bridge_signal_marshal(GClosure* closure,
                                  GValue* return_value,
                                  guint n_param_values,
                                  const GValue* param_values,
                                  gpointer invocation_hint,
                                  gpointer marshal_data) {
    BridgeSignalClosure* bc = (BridgeSignalClosure*)closure;
    if (!bc->cb) return;

    GiBridgeVal params[16];
    bool need_clear[16];
    memset(need_clear, 0, sizeof(need_clear));
    guint n = n_param_values < 16 ? n_param_values : 16;
    guint out_n = 0;
    for (guint i = 0; i < n; ++i) {
        if (i >= 1 && (i - 1) < bc->n_arg_types && bc->arg_is_len[i - 1]) {
            continue;
        }
        guint slot = out_n++;
        bool handled = false;
        if (i >= 1 && (i - 1) < bc->n_arg_types && bc->arg_types[i - 1] != NULL) {
            GITypeInfo* ti = bc->arg_types[i - 1];
            GITypeTag tag = gi_type_info_get_tag(ti);
            if (tag == GI_TYPE_TAG_ARRAY || tag == GI_TYPE_TAG_GHASH ||
                tag == GI_TYPE_TAG_GLIST || tag == GI_TYPE_TAG_GSLIST) {
                GIArgument ga;
                memset(&ga, 0, sizeof(ga));
                ga.v_pointer = G_VALUE_HOLDS_BOXED(&param_values[i])
                    ? g_value_get_boxed(&param_values[i])
                    : g_value_peek_pointer(&param_values[i]);
                GIArrayType arr_type = (tag == GI_TYPE_TAG_ARRAY)
                    ? gi_type_info_get_array_type(ti)
                    : GI_ARRAY_TYPE_C;
                bool is_zt = (tag == GI_TYPE_TAG_ARRAY)
                    ? (gi_type_info_is_zero_terminated(ti) != FALSE)
                    : false;
                size_t fsz_tmp = 0;
                ssize_t fsz = (tag == GI_TYPE_TAG_ARRAY && gi_type_info_get_array_fixed_size(ti, &fsz_tmp))
                    ? (ssize_t)fsz_tmp
                    : -1;
                size_t arr_len = 0;
                int8_t lidx = bc->arg_len_idx[i - 1];
                if (lidx >= 0 && (guint)(lidx + 1) < n) {
                    const GValue* lgv = &param_values[lidx + 1];
                    switch (G_TYPE_FUNDAMENTAL(G_VALUE_TYPE(lgv))) {
                        case G_TYPE_INT: arr_len = g_value_get_int(lgv) > 0 ? (size_t)g_value_get_int(lgv) : 0; break;
                        case G_TYPE_UINT: arr_len = (size_t)g_value_get_uint(lgv); break;
                        case G_TYPE_LONG: arr_len = g_value_get_long(lgv) > 0 ? (size_t)g_value_get_long(lgv) : 0; break;
                        case G_TYPE_ULONG: arr_len = (size_t)g_value_get_ulong(lgv); break;
                        case G_TYPE_INT64: arr_len = g_value_get_int64(lgv) > 0 ? (size_t)g_value_get_int64(lgv) : 0; break;
                        case G_TYPE_UINT64: arr_len = (size_t)g_value_get_uint64(lgv); break;
                        default: break;
                    }
                }
                GITypeInfo* elem_ti = gi_type_info_get_param_type(ti, 0);
                GITypeInfo* val_ti = (tag == GI_TYPE_TAG_GHASH) ? gi_type_info_get_param_type(ti, 1) : NULL;
                collection_arg_to_bval(&ga, tag, GI_TRANSFER_NOTHING, arr_type, is_zt, fsz, elem_ti, val_ti, arr_len, &params[slot]);
                if (elem_ti) gi_base_info_unref(GI_BASE_INFO(elem_ti));
                if (val_ti) gi_base_info_unref(GI_BASE_INFO(val_ti));
                need_clear[slot] = true;
                handled = true;
            }
        }
        if (!handled) {
            /* Borrow directly from GValue for the duration of bc->cb (zero ref/strdup churn). */
            gvalue_to_bval_ex(&param_values[i], &params[slot], true);
            if (i >= 1 && (i - 1) < 16 && bc->param_static_scope[i - 1] &&
                params[slot].tag == GI_BVAL_BOXED) {
                /* Signal static-scope boxed arg: pass by reference without copying! */
                params[slot].len = 1;
            }
        }
    }

    bool has_ret = (return_value != NULL && gvalue_is_initialized(return_value));
    GiBridgeVal ret;
    memset(&ret, 0, sizeof(ret));
    if (has_ret) {
        ret.tag = GI_BVAL_VOID;
        ret.gtype_val = (uint64_t)G_VALUE_TYPE(return_value);
    }
    bc->cb(bc->userdata, params, out_n, has_ret ? &ret : NULL);

    for (guint i = 0; i < out_n; ++i) {
        if (need_clear[i]) gi_bridge_val_clear(&params[i]);
    }

    if (has_ret && ret.tag != GI_BVAL_VOID) {
        GValue tmp = G_VALUE_INIT;
        if (bval_to_gvalue(&ret, G_VALUE_TYPE(return_value), &tmp)) {
            g_value_copy(&tmp, return_value);
            g_value_unset(&tmp);
        }
    }

    if (has_ret && (ret.owned || (ret.tag == GI_BVAL_BOXED && ret.str_val))) {
        gi_bridge_val_clear(&ret);
    }
}

static void bridge_signal_invalidate(gpointer data, GClosure* closure) {
    BridgeSignalClosure* bc = (BridgeSignalClosure*)closure;
    for (uint8_t i = 0; i < bc->n_arg_types; ++i) {
        if (bc->arg_types[i]) {
            gi_base_info_unref(GI_BASE_INFO(bc->arg_types[i]));
            bc->arg_types[i] = NULL;
        }
    }
    bc->n_arg_types = 0;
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
    bc->n_arg_types = 0;
    for (int a = 0; a < 16; ++a) {
        bc->arg_types[a] = NULL;
        bc->arg_len_idx[a] = -1;
        bc->arg_is_len[a] = false;
        bc->param_static_scope[a] = false;
    }
    GSignalQuery sq;
    g_signal_query(sig_id, &sq);
    for (guint a = 0; a < sq.n_params && a < 16; ++a) {
        if ((sq.param_types[a] & G_SIGNAL_TYPE_STATIC_SCOPE) != 0) {
            bc->param_static_scope[a] = true;
        }
    }
    GISignalInfo* sinfo = find_signal_info_for_gtype(G_OBJECT_TYPE(obj), detailed_signal);
    if (sinfo) {
        GICallableInfo* ci = GI_CALLABLE_INFO(sinfo);
        unsigned int nargs = gi_callable_info_get_n_args(ci);
        if (nargs > 15) nargs = 15;
        bc->n_arg_types = (uint8_t)nargs;
        for (unsigned int a = 0; a < nargs; ++a) {
            GIArgInfo* ai = gi_callable_info_get_arg(ci, a);
            bc->arg_types[a] = ai ? gi_arg_info_get_type_info(ai) : NULL;
            if (bc->arg_types[a] && gi_type_info_get_tag(bc->arg_types[a]) == GI_TYPE_TAG_ARRAY) {
                unsigned int lidx = 0;
                if (gi_type_info_get_array_length_index(bc->arg_types[a], &lidx) && lidx < nargs) {
                    bc->arg_len_idx[a] = (int8_t)lidx;
                }
            }
            if (ai) gi_base_info_unref(GI_BASE_INFO(ai));
        }
        for (unsigned int a = 0; a < nargs; ++a) {
            if (bc->arg_len_idx[a] >= 0 && (unsigned int)bc->arg_len_idx[a] < nargs) {
                bc->arg_is_len[bc->arg_len_idx[a]] = true;
            }
        }
        gi_base_info_unref(GI_BASE_INFO(sinfo));
    }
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

bool gi_bridge_signal_handler_is_connected(void* obj, uint64_t handler_id) {
    if (!obj || !G_IS_OBJECT(obj) || handler_id == 0) return false;
    return g_signal_handler_is_connected(obj, (gulong)handler_id) != FALSE;
}

typedef struct {
    guint sig_id;
    GQuark detail;
    GSignalQuery query;
} GiCachedSignal;

static GHashTable* signal_emit_cache(void) {
    static GHashTable* cache = NULL;
    if (!cache) {
        cache = g_hash_table_new(g_str_hash, g_str_equal);
    }
    return cache;
}

static const GiCachedSignal* lookup_cached_signal(GType gtype, const char* detailed_signal) {
    char key_buf[256];
    int n = snprintf(key_buf, sizeof(key_buf), "%lx|%s",
                     (unsigned long)gtype, detailed_signal);
    GHashTable* cache = signal_emit_cache();
    if (n > 0 && (size_t)n < sizeof(key_buf)) {
        GiCachedSignal* cached = g_hash_table_lookup(cache, key_buf);
        if (cached) return cached;
    }

    guint sig_id = 0;
    GQuark detail = 0;
    if (!g_signal_parse_name(detailed_signal, gtype, &sig_id, &detail, TRUE)) {
        return NULL;
    }

    GiCachedSignal* entry = g_new0(GiCachedSignal, 1);
    entry->sig_id = sig_id;
    entry->detail = detail;
    g_signal_query(sig_id, &entry->query);

    if (n > 0 && (size_t)n < sizeof(key_buf)) {
        g_hash_table_insert(cache, g_strdup(key_buf), entry);
    }
    return entry;
}

bool gi_bridge_signal_emit(void* obj, const char* detailed_signal,
                           const GiBridgeVal* args, size_t n_args,
                           GiBridgeVal* out_ret, char** out_err) {
    if (out_ret) memset(out_ret, 0, sizeof(*out_ret));
    if (!obj || !detailed_signal) {
        set_err(out_err, "invalid arguments to signal_emit");
        return false;
    }
    GType gtype = G_OBJECT_TYPE(obj);
    const GiCachedSignal* csig = lookup_cached_signal(gtype, detailed_signal);
    if (!csig) {
        char* msg = g_strdup_printf("Signal not found: %s on %s",
                                    detailed_signal, g_type_name(gtype));
        set_err(out_err, msg);
        g_free(msg);
        return false;
    }

    GValue params[17];
    guint n_expected = csig->query.n_params < 16 ? csig->query.n_params : 16;
    memset(params, 0, sizeof(GValue) * (n_expected + 1));
    g_value_init(&params[0], gtype);
    g_value_set_object(&params[0], obj);

    for (guint i = 0; i < n_expected; ++i) {
        bool is_static_scope = (csig->query.param_types[i] & G_SIGNAL_TYPE_STATIC_SCOPE) != 0;
        GType ptype = csig->query.param_types[i] & ~G_SIGNAL_TYPE_STATIC_SCOPE;
        if (i < n_args) {
            if (is_static_scope && g_type_is_a(ptype, G_TYPE_BOXED) &&
                args[i].tag == GI_BVAL_BOXED && args[i].ptr_val) {
                g_value_init(&params[i + 1], ptype);
                g_value_set_static_boxed(&params[i + 1], args[i].ptr_val);
            } else if (!bval_to_gvalue(&args[i], ptype, &params[i + 1])) {
                g_value_init(&params[i + 1], ptype);
            }
        } else {
            g_value_init(&params[i + 1], ptype);
        }
    }

    GValue ret_gv = G_VALUE_INIT;
    GType rtype = csig->query.return_type & ~G_SIGNAL_TYPE_STATIC_SCOPE;
    bool has_ret = (rtype != G_TYPE_NONE && rtype != G_TYPE_INVALID);
    if (has_ret) {
        g_value_init(&ret_gv, rtype);
    }

    g_signal_emitv(params, csig->sig_id, csig->detail, has_ret ? &ret_gv : NULL);

    if (has_ret && out_ret) {
        gvalue_to_bval(&ret_gv, out_ret);
    }
    if (has_ret) g_value_unset(&ret_gv);
    for (guint i = 0; i <= n_expected; ++i) {
        g_value_unset(&params[i]);
    }
    return true;
}

void* gi_bridge_closure_new(GiBridgeSignalFn cb, void* userdata, GiBridgeDestroyFn destroy_cb) {
    if (!cb) return NULL;
    GClosure* closure = g_closure_new_simple(sizeof(BridgeSignalClosure), NULL);
    BridgeSignalClosure* bc = (BridgeSignalClosure*)closure;
    bc->cb = cb;
    bc->userdata = userdata;
    bc->destroy_cb = destroy_cb;
    g_closure_set_marshal(closure, bridge_signal_marshal);
    g_closure_add_invalidate_notifier(closure, NULL, bridge_signal_invalidate);
    g_closure_ref(closure);
    g_closure_sink(closure);
    return (void*)closure;
}

bool gi_bridge_signal_query_types(void* obj, const char* detailed_signal,
                                  uint64_t* out_param_types, size_t max_params,
                                  size_t* out_n_params, uint64_t* out_return_type) {
    if (out_n_params) *out_n_params = 0;
    if (out_return_type) *out_return_type = (uint64_t)G_TYPE_NONE;
    if (!obj || !G_IS_OBJECT(obj) || !detailed_signal) return false;
    const GiCachedSignal* csig = lookup_cached_signal(G_OBJECT_TYPE(obj), detailed_signal);
    if (!csig) return false;
    size_t n = csig->query.n_params;
    if (out_n_params) *out_n_params = n;
    if (out_param_types) {
        size_t copy_n = n < max_params ? n : max_params;
        for (size_t i = 0; i < copy_n; ++i) {
            out_param_types[i] = (uint64_t)(csig->query.param_types[i] & ~G_SIGNAL_TYPE_STATIC_SCOPE);
        }
    }
    if (out_return_type) {
        *out_return_type = (uint64_t)(csig->query.return_type & ~G_SIGNAL_TYPE_STATIC_SCOPE);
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
    guint flags;
    guint accumulator;
    GiBridgeSignalFn class_handler;
    void* class_userdata;
    GiBridgeDestroyFn class_destroy;
} StoredSignalSpec;

typedef struct {
    char* name;
    GIVFuncInfo* vfunc_info;
    GType iface_gtype; /* G_TYPE_INVALID for class vfunc, or interface GType */
    size_t offset;
    ffi_cif cif;
    ffi_closure* closure;
    void* native_fn;
    GiBridgeVFuncFn cb;
    void* userdata;
    GiBridgeDestroyFn destroy_cb;
    bool throws;
    uint8_t n_args;
    GiCompiledArg args[32];
    GITypeTag ret_tag;
    bool ret_is_pointer;
    GITransfer ret_transfer;
    GiIfaceKind ret_iface_kind;
    GType ret_iface_gtype;
    char* ret_iface_full_name;
    GITypeTag ret_elem_tag;
} StoredVFunc;

typedef struct {
    StoredPropSpec* props;
    size_t n_props;
    StoredSignalSpec* signals;
    size_t n_signals;
    StoredVFunc* vfuncs;
    size_t n_vfuncs;
    /* Optional GTK 4 Widget template metadata */
    bool has_template;
    char* css_name;
    char* template_resource;
    uint8_t* template_bytes;
    size_t template_len;
    char** children;
    size_t n_children;
    char** internal_children;
    size_t n_internal_children;
    GType registered_type;
    void (*parent_dispose)(GObject* obj);
} DynamicTypeData;

typedef void (*GtkWidgetClassSetCssNameFn)(void* klass, const char* name);
typedef void (*GtkWidgetClassSetTemplateFn)(void* klass, GBytes* bytes);
typedef void (*GtkWidgetClassSetTemplateFromResourceFn)(void* klass, const char* resource_name);
typedef void (*GtkWidgetClassBindTemplateChildFullFn)(void* klass, const char* name, gboolean internal_child, gssize struct_offset);
typedef void (*GtkWidgetInitTemplateFn)(void* widget);
typedef void (*GtkWidgetDisposeTemplateFn)(void* widget, GType widget_type);
typedef GObject* (*GtkWidgetGetTemplateChildFn)(void* widget, GType widget_type, const char* name);
typedef void* (*GtkClosureExpressionNewFn)(GType value_type, GClosure* closure, guint n_params, void** params);
typedef void (*GtkExpressionUnrefFn)(void* expr);

static GHashTable* dyn_type_data_table(void) {
    static GHashTable* tbl = NULL;
    if (!tbl) {
        tbl = g_hash_table_new(g_direct_hash, g_direct_equal);
    }
    return tbl;
}

static GQuark dyn_disposed_quark(void) {
    static GQuark q = 0;
    if (!q) q = g_quark_from_static_string("gjs-v8-dyn-disposed");
    return q;
}

static void dyn_dispose_template(GObject* obj) {
    g_object_set_qdata(obj, dyn_disposed_quark(), GINT_TO_POINTER(1));
    GType t = G_OBJECT_TYPE(obj);
    GObjectClass* parent_cls = NULL;
    /* Walk up from concrete type to dispose any template and find the real non-dyn parent dispose */
    for (GType cur = t; cur != G_TYPE_INVALID && cur != G_TYPE_OBJECT; cur = g_type_parent(cur)) {
        DynamicTypeData* data = g_hash_table_lookup(dyn_type_data_table(), (gpointer)cur);
        if (data) {
            if (data->has_template) {
                GtkWidgetDisposeTemplateFn dispose_fn =
                    (GtkWidgetDisposeTemplateFn)dlsym(RTLD_DEFAULT, "gtk_widget_dispose_template");
                if (dispose_fn) {
                    dispose_fn(obj, cur);
                }
            }
            if (data->parent_dispose && data->parent_dispose != dyn_dispose_template) {
                data->parent_dispose(obj);
                return;
            }
        }
    }
    parent_cls = g_type_class_peek_parent(G_OBJECT_GET_CLASS(obj));
    while (parent_cls && parent_cls->dispose == dyn_dispose_template) {
        parent_cls = g_type_class_peek_parent(parent_cls);
    }
    if (parent_cls && parent_cls->dispose) {
        parent_cls->dispose(obj);
    }
}

static void dyn_instance_init(GTypeInstance* instance, gpointer g_class) {
    GType this_type = G_TYPE_FROM_CLASS(g_class);
    DynamicTypeData* data = g_hash_table_lookup(dyn_type_data_table(), (gpointer)this_type);
    if (data && data->has_template) {
        GtkWidgetInitTemplateFn init_fn =
            (GtkWidgetInitTemplateFn)dlsym(RTLD_DEFAULT, "gtk_widget_init_template");
        if (init_fn) {
            init_fn(instance);
        }
    }
}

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

static GiBridgeDynPropGetFn g_dyn_prop_get_fn = NULL;
static GiBridgeDynPropSetFn g_dyn_prop_set_fn = NULL;

void gi_bridge_set_dyn_prop_hooks(GiBridgeDynPropGetFn get_fn, GiBridgeDynPropSetFn set_fn) {
    g_dyn_prop_get_fn = get_fn;
    g_dyn_prop_set_fn = set_fn;
}

static void dyn_get_property(GObject* obj, guint prop_id, GValue* value, GParamSpec* pspec) {
    if (g_dyn_prop_get_fn && pspec && pspec->name) {
        GiBridgeVal bval;
        memset(&bval, 0, sizeof(bval));
        bool handled = false;
        if (g_dyn_prop_get_fn((void*)obj, pspec->name, &bval, &handled) && handled) {
            GValue tmp = G_VALUE_INIT;
            if (bval_to_gvalue(&bval, pspec->value_type, &tmp)) {
                g_value_copy(&tmp, value);
                g_value_unset(&tmp);
            }
            if (bval.owned) {
                gi_bridge_val_clear(&bval);
            }
            return;
        }
        if (handled) {
            return;
        }
    }
    GHashTable* tbl = get_or_create_prop_table(obj);
    GValue* stored = g_hash_table_lookup(tbl, GUINT_TO_POINTER(prop_id));
    if (stored) {
        g_value_copy(stored, value);
    } else {
        g_param_value_set_default(pspec, value);
    }
}

static void dyn_set_property(GObject* obj, guint prop_id, const GValue* value, GParamSpec* pspec) {
    if (g_object_get_qdata(obj, dyn_disposed_quark()) != NULL) {
        g_log("Gjs", G_LOG_LEVEL_WARNING,
              "Ignoring attempt to set property %s on disposed object %s",
              (pspec && pspec->name) ? pspec->name : "",
              G_OBJECT_TYPE_NAME(obj));
        return;
    }
    if (g_dyn_prop_set_fn && pspec && pspec->name) {
        GiBridgeVal bval;
        memset(&bval, 0, sizeof(bval));
        gvalue_to_bval_ex(value, &bval, true);
        bool handled = false;
        g_dyn_prop_set_fn((void*)obj, pspec->name, &bval, &handled);
        if (bval.owned) {
            gi_bridge_val_clear(&bval);
        }
        if (handled) {
            return;
        }
    }
    if (pspec->value_type == G_TYPE_INT64) {
        warn_unsafe_i64(g_value_get_int64(value));
    } else if (pspec->value_type == G_TYPE_UINT64) {
        warn_unsafe_u64(g_value_get_uint64(value));
    }
    GHashTable* tbl = get_or_create_prop_table(obj);
    GValue* copy = g_new0(GValue, 1);
    g_value_init(copy, pspec->value_type);
    g_value_copy(value, copy);
    g_hash_table_replace(tbl, GUINT_TO_POINTER(prop_id), copy);
}

static void dyn_class_init(gpointer g_class, gpointer class_data) {
    GObjectClass* obj_class = G_OBJECT_CLASS(g_class);
    DynamicTypeData* data = (DynamicTypeData*)class_data;
    if (data->n_props > 0) {
        obj_class->get_property = dyn_get_property;
        obj_class->set_property = dyn_set_property;
    }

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
        } else if (sp->value_gtype == G_TYPE_INT64) {
            ps = g_param_spec_int64(sp->name, sp->nick, sp->blurb,
                                    sp->min_i64, sp->max_i64, sp->default_i64, sp->flags);
        } else if (sp->value_gtype == G_TYPE_UINT64) {
            ps = g_param_spec_uint64(sp->name, sp->nick, sp->blurb,
                                     (guint64)sp->min_i64, (guint64)sp->max_i64, (guint64)sp->default_i64,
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
        } else if (sp->value_gtype == G_TYPE_POINTER) {
            ps = g_param_spec_pointer(sp->name, sp->nick, sp->blurb, sp->flags);
        } else if (sp->value_gtype == G_TYPE_VARIANT) {
            ps = g_param_spec_variant(sp->name, sp->nick, sp->blurb,
                                      G_VARIANT_TYPE_ANY, NULL, sp->flags);
        } else if (g_type_is_a(sp->value_gtype, G_TYPE_ENUM)) {
            ps = g_param_spec_enum(sp->name, sp->nick, sp->blurb,
                                   sp->value_gtype, (gint)sp->default_i64, sp->flags);
        } else if (g_type_is_a(sp->value_gtype, G_TYPE_FLAGS)) {
            ps = g_param_spec_flags(sp->name, sp->nick, sp->blurb,
                                    sp->value_gtype, (guint)sp->default_i64, sp->flags);
        } else if (g_type_is_a(sp->value_gtype, G_TYPE_OBJECT)) {
            ps = g_param_spec_object(sp->name, sp->nick, sp->blurb,
                                     sp->value_gtype, sp->flags);
        } else if (g_type_is_a(sp->value_gtype, G_TYPE_BOXED)) {
            ps = g_param_spec_boxed(sp->name, sp->nick, sp->blurb,
                                    sp->value_gtype, sp->flags);
        }
        if (ps) {
            g_object_class_install_property(obj_class, (guint)(i + 1), ps);
        }
    }

    GType this_type = G_TYPE_FROM_CLASS(g_class);
    data->registered_type = this_type;
    g_hash_table_insert(dyn_type_data_table(), (gpointer)this_type, data);

    if (data->css_name && data->css_name[0]) {
        GtkWidgetClassSetCssNameFn set_css =
            (GtkWidgetClassSetCssNameFn)dlsym(RTLD_DEFAULT, "gtk_widget_class_set_css_name");
        if (set_css) {
            set_css(g_class, data->css_name);
        }
    }

    if (data->has_template) {
        if (data->template_resource && data->template_resource[0]) {
            GtkWidgetClassSetTemplateFromResourceFn set_res =
                (GtkWidgetClassSetTemplateFromResourceFn)dlsym(
                    RTLD_DEFAULT, "gtk_widget_class_set_template_from_resource");
            if (set_res) {
                set_res(g_class, data->template_resource);
            }
        } else if (data->template_bytes && data->template_len > 0) {
            GtkWidgetClassSetTemplateFn set_tmpl =
                (GtkWidgetClassSetTemplateFn)dlsym(RTLD_DEFAULT, "gtk_widget_class_set_template");
            if (set_tmpl) {
                GBytes* bytes = g_bytes_new(data->template_bytes, data->template_len);
                set_tmpl(g_class, bytes);
                g_bytes_unref(bytes);
            }
        }

        GtkWidgetClassBindTemplateChildFullFn bind_child =
            (GtkWidgetClassBindTemplateChildFullFn)dlsym(
                RTLD_DEFAULT, "gtk_widget_class_bind_template_child_full");
        if (bind_child) {
            for (size_t i = 0; i < data->n_children; ++i) {
                if (data->children[i]) {
                    bind_child(g_class, data->children[i], FALSE, 0);
                }
            }
            for (size_t i = 0; i < data->n_internal_children; ++i) {
                if (data->internal_children[i]) {
                    bind_child(g_class, data->internal_children[i], TRUE, 0);
                }
            }
        }
    }

    if (obj_class->dispose != dyn_dispose_template) {
        data->parent_dispose = obj_class->dispose;
        obj_class->dispose = dyn_dispose_template;
    } else {
        data->parent_dispose = NULL;
    }

    for (size_t i = 0; i < data->n_signals; ++i) {
        StoredSignalSpec* ss = &data->signals[i];
        GSignalFlags sflags = ss->flags ? (GSignalFlags)ss->flags : G_SIGNAL_RUN_FIRST;
        GSignalAccumulator accum = NULL;
        if (ss->accumulator == 1) {
            accum = g_signal_accumulator_first_wins;
        } else if (ss->accumulator == 2) {
            accum = g_signal_accumulator_true_handled;
        }
        GClosure* class_closure = NULL;
        if (ss->class_handler) {
            BridgeSignalClosure* bc =
                (BridgeSignalClosure*)g_closure_new_simple(sizeof(BridgeSignalClosure), NULL);
            bc->cb = ss->class_handler;
            bc->userdata = ss->class_userdata;
            bc->destroy_cb = ss->class_destroy;
            g_closure_set_marshal(&bc->base, bridge_signal_marshal);
            g_closure_add_invalidate_notifier(&bc->base, NULL, bridge_signal_invalidate);
            class_closure = &bc->base;
        }
        g_signal_newv(ss->name,
                      this_type,
                      sflags,
                      class_closure,
                      accum,
                      NULL,
                      NULL,
                      ss->return_gtype,
                      ss->n_params,
                      ss->n_params > 0 ? ss->param_gtypes : NULL);
    }

    /* Install overridden GObjectClass vfunc_* libffi closures */
    for (size_t i = 0; i < data->n_vfuncs; ++i) {
        StoredVFunc* svf = &data->vfuncs[i];
        if (svf->iface_gtype == G_TYPE_INVALID && svf->native_fn != NULL && svf->offset > 0) {
            *(void**)((uint8_t*)g_class + svf->offset) = svf->native_fn;
        }
    }
}

static void ffi_arg_to_gi_argument(void* raw_arg_ptr, const GiCompiledArg* ca, GIArgument* out) {
    memset(out, 0, sizeof(*out));
    if (!raw_arg_ptr) return;
    switch (ca->tag) {
        case GI_TYPE_TAG_BOOLEAN: out->v_boolean = (*(gboolean*)raw_arg_ptr) != 0; break;
        case GI_TYPE_TAG_INT8: out->v_int8 = *(int8_t*)raw_arg_ptr; break;
        case GI_TYPE_TAG_UINT8: out->v_uint8 = *(uint8_t*)raw_arg_ptr; break;
        case GI_TYPE_TAG_INT16: out->v_int16 = *(int16_t*)raw_arg_ptr; break;
        case GI_TYPE_TAG_UINT16: out->v_uint16 = *(uint16_t*)raw_arg_ptr; break;
        case GI_TYPE_TAG_INT32: out->v_int32 = *(int32_t*)raw_arg_ptr; break;
        case GI_TYPE_TAG_UINT32:
        case GI_TYPE_TAG_UNICHAR: out->v_uint32 = *(uint32_t*)raw_arg_ptr; break;
        case GI_TYPE_TAG_INT64: out->v_int64 = *(int64_t*)raw_arg_ptr; break;
        case GI_TYPE_TAG_UINT64: out->v_uint64 = *(uint64_t*)raw_arg_ptr; break;
        case GI_TYPE_TAG_FLOAT: out->v_float = *(float*)raw_arg_ptr; break;
        case GI_TYPE_TAG_DOUBLE: out->v_double = *(double*)raw_arg_ptr; break;
        case GI_TYPE_TAG_GTYPE: out->v_size = *(size_t*)raw_arg_ptr; break;
        case GI_TYPE_TAG_UTF8:
        case GI_TYPE_TAG_FILENAME: out->v_string = *(char**)raw_arg_ptr; break;
        case GI_TYPE_TAG_INTERFACE:
            if (ca->iface_kind == GI_IFACE_ENUM) {
                out->v_int = *(int*)raw_arg_ptr;
            } else {
                out->v_pointer = *(void**)raw_arg_ptr;
            }
            break;
        default:
            out->v_pointer = *(void**)raw_arg_ptr;
            break;
    }
}

static void write_bval_to_c_ptr(void* dest_ptr, const GiBridgeVal* v, const GiCompiledArg* ca) {
    if (!dest_ptr) return;
    switch (ca->tag) {
        case GI_TYPE_TAG_BOOLEAN: *(gboolean*)dest_ptr = bval_as_i64(v) != 0 ? TRUE : FALSE; break;
        case GI_TYPE_TAG_INT8: *(int8_t*)dest_ptr = (int8_t)bval_as_i64(v); break;
        case GI_TYPE_TAG_UINT8: *(uint8_t*)dest_ptr = (uint8_t)bval_as_u64(v); break;
        case GI_TYPE_TAG_INT16: *(int16_t*)dest_ptr = (int16_t)bval_as_i64(v); break;
        case GI_TYPE_TAG_UINT16: *(uint16_t*)dest_ptr = (uint16_t)bval_as_u64(v); break;
        case GI_TYPE_TAG_INT32: *(int32_t*)dest_ptr = (int32_t)bval_as_i64(v); break;
        case GI_TYPE_TAG_UINT32:
        case GI_TYPE_TAG_UNICHAR: *(uint32_t*)dest_ptr = (uint32_t)bval_as_u64(v); break;
        case GI_TYPE_TAG_INT64: *(int64_t*)dest_ptr = bval_as_i64(v); break;
        case GI_TYPE_TAG_UINT64: *(uint64_t*)dest_ptr = bval_as_u64(v); break;
        case GI_TYPE_TAG_FLOAT: *(float*)dest_ptr = (float)bval_as_f64(v); break;
        case GI_TYPE_TAG_DOUBLE: *(double*)dest_ptr = bval_as_f64(v); break;
        case GI_TYPE_TAG_GTYPE: *(GType*)dest_ptr = (GType)bval_as_u64(v); break;
        case GI_TYPE_TAG_UTF8:
        case GI_TYPE_TAG_FILENAME:
            *(char**)dest_ptr = (v && v->tag == GI_BVAL_STRING && v->str_val) ? g_strdup(v->str_val) : NULL;
            break;
        case GI_TYPE_TAG_INTERFACE:
            if (ca->iface_kind == GI_IFACE_ENUM) {
                *(int*)dest_ptr = (int)bval_as_i64(v);
            } else if (ca->iface_kind == GI_IFACE_OBJECT) {
                void* p = (v && v->tag == GI_BVAL_GOBJECT) ? v->ptr_val : NULL;
                if (p && ca->transfer == GI_TRANSFER_EVERYTHING) g_object_ref(p);
                *(void**)dest_ptr = p;
            } else {
                *(void**)dest_ptr = (v && v->tag != GI_BVAL_NULL && v->tag != GI_BVAL_VOID) ? v->ptr_val : NULL;
            }
            break;
        default:
            *(void**)dest_ptr = (v && v->tag != GI_BVAL_NULL && v->tag != GI_BVAL_VOID) ? v->ptr_val : NULL;
            break;
    }
}

uint32_t gi_bridge_js_error_quark(void) {
    return (uint32_t)g_quark_from_static_string("gjs-js-error-quark");
}

static void bridge_vfunc_ffi_callback(ffi_cif* cif, void* ret, void** ffi_args, void* user_data) {
    (void)cif;
    StoredVFunc* svf = (StoredVFunc*)user_data;
    if (!svf || !svf->cb) return;

    void* instance_ptr = (ffi_args && ffi_args[0]) ? *(void**)ffi_args[0] : NULL;

    GiBridgeVal in_bvals[32];
    size_t n_in_js = 0;
    for (uint8_t i = 0; i < svf->n_args && n_in_js < 32; ++i) {
        const GiCompiledArg* ca = &svf->args[i];
        if (ca->is_len_arg || ca->is_closure_arg || ca->is_destroy_arg) continue;
        if (ca->dir == GI_DIRECTION_IN || ca->dir == GI_DIRECTION_INOUT) {
            void* raw = ffi_args[i + 1];
            if (ca->dir == GI_DIRECTION_INOUT && raw) {
                raw = *(void**)raw;
            }
            GIArgument gi_arg;
            ffi_arg_to_gi_argument(raw, ca, &gi_arg);
            if (ca->tag == GI_TYPE_TAG_ARRAY || ca->tag == GI_TYPE_TAG_GLIST ||
                ca->tag == GI_TYPE_TAG_GSLIST || ca->tag == GI_TYPE_TAG_GHASH) {
                size_t arr_len = 0;
                if (ca->len_arg_idx >= 0) {
                    const GiCompiledArg* lca = &svf->args[ca->len_arg_idx];
                    void* lraw = ffi_args[ca->len_arg_idx + 1];
                    if (lca->dir == GI_DIRECTION_INOUT && lraw) lraw = *(void**)lraw;
                    GIArgument la;
                    ffi_arg_to_gi_argument(lraw, lca, &la);
                    arr_len = get_gi_len_arg(&la, lca->tag);
                }
                collection_arg_to_bval(&gi_arg, ca->tag, GI_TRANSFER_NOTHING,
                                       ca->array_type, ca->is_zero_terminated,
                                       ca->fixed_size, ca->elem_type_info,
                                       ca->val_type_info, arr_len, &in_bvals[n_in_js++]);
            } else {
                compiled_gi_arg_to_bval(&gi_arg, ca->tag, GI_TRANSFER_NOTHING, ca->iface_kind,
                                        ca->iface_gtype, ca->iface_full_name, ca->elem_tag, 0,
                                        &in_bvals[n_in_js++]);
            }
        }
    }

    GiBridgeVal out_ret;
    memset(&out_ret, 0, sizeof(out_ret));
    GiBridgeVal out_vals[16];
    memset(out_vals, 0, sizeof(out_vals));
    size_t out_count = 0;
    GiBridgeGError gerr;
    memset(&gerr, 0, sizeof(gerr));

    bool ok = svf->cb(svf->userdata, instance_ptr,
                      n_in_js > 0 ? in_bvals : NULL, n_in_js,
                      &out_ret, out_vals, 16, &out_count, &gerr);

    for (size_t k = 0; k < n_in_js; ++k) {
        gi_bridge_val_clear(&in_bvals[k]);
    }

    if (!ok) {
        if (svf->throws && ffi_args[1 + svf->n_args]) {
            GError** gerr_out = *(GError***)ffi_args[1 + svf->n_args];
            if (gerr_out) {
                GQuark q = gerr.domain != 0 ? (GQuark)gerr.domain : (GQuark)gi_bridge_js_error_quark();
                *gerr_out = g_error_new_literal(q, gerr.code, gerr.message ? gerr.message : "JS vfunc error");
            }
        }
        gi_bridge_gerror_clear(&gerr);
        if (ret && svf->ret_tag != GI_TYPE_TAG_VOID) {
            memset(ret, 0, sizeof(ffi_arg));
        }
        gi_bridge_val_clear(&out_ret);
        for (size_t k = 0; k < out_count; ++k) gi_bridge_val_clear(&out_vals[k]);
        return;
    }
    gi_bridge_gerror_clear(&gerr);

    /* Write back OUT / INOUT parameters (and zero any missing out slots to prevent uninitialized UAF) */
    size_t n_out_params = 0;
    for (uint8_t i = 0; i < svf->n_args; ++i) {
        const GiCompiledArg* ca = &svf->args[i];
        if (ca->is_len_arg || ca->is_closure_arg || ca->is_destroy_arg) continue;
        if (ca->dir == GI_DIRECTION_OUT || ca->dir == GI_DIRECTION_INOUT) {
            n_out_params++;
        }
    }

    GiBridgeVal zero_val;
    memset(&zero_val, 0, sizeof(zero_val));
    zero_val.tag = GI_BVAL_NULL;

    if (svf->ret_tag != GI_TYPE_TAG_VOID && n_out_params > 0) {
        if (out_count == 0) {
            g_log("Gjs", G_LOG_LEVEL_CRITICAL,
                  "JS ERROR: Error: Function vfunc_%s() must return an Array",
                  svf->name ? svf->name : "");
        }
        /* Non-void vfunc returning [retVal, out0, out1, ...] */
        if (out_count > 0) {
            gi_bridge_val_clear(&out_ret);
            out_ret = out_vals[0];
            memset(&out_vals[0], 0, sizeof(out_vals[0]));
        }
        size_t out_idx = 1;
        for (uint8_t i = 0; i < svf->n_args; ++i) {
            const GiCompiledArg* ca = &svf->args[i];
            if (ca->is_len_arg || ca->is_closure_arg || ca->is_destroy_arg) continue;
            if (ca->dir == GI_DIRECTION_OUT || ca->dir == GI_DIRECTION_INOUT) {
                void* dest = ffi_args[i + 1] ? *(void**)ffi_args[i + 1] : NULL;
                const GiBridgeVal* src = (out_idx < out_count) ? &out_vals[out_idx++] : &zero_val;
                write_bval_to_c_ptr(dest, src, ca);
            }
        }
    } else if (svf->ret_tag == GI_TYPE_TAG_VOID && n_out_params == 1) {
        /* Void vfunc with single OUT/INOUT param returns that value directly in out_ret */
        for (uint8_t i = 0; i < svf->n_args; ++i) {
            const GiCompiledArg* ca = &svf->args[i];
            if (ca->is_len_arg || ca->is_closure_arg || ca->is_destroy_arg) continue;
            if (ca->dir == GI_DIRECTION_OUT || ca->dir == GI_DIRECTION_INOUT) {
                void* dest = ffi_args[i + 1] ? *(void**)ffi_args[i + 1] : NULL;
                const GiBridgeVal* src = (out_ret.tag != GI_BVAL_VOID)
                    ? &out_ret
                    : (out_count > 0 ? &out_vals[0] : &zero_val);
                if (out_ret.tag == GI_BVAL_VOID && out_count == 0) {
                    if (ca->tag == GI_TYPE_TAG_ARRAY && ca->elem_tag == GI_TYPE_TAG_FLOAT) {
                        g_log("Gjs", G_LOG_LEVEL_CRITICAL,
                              "JS ERROR: Error: Expected type gfloat for Argument 'out' but got type 'undefined'");
                    } else if (ca->tag == GI_TYPE_TAG_INTERFACE && ca->iface_kind == GI_IFACE_ENUM) {
                        bool is_flags = (ca->iface_gtype != G_TYPE_INVALID &&
                            g_type_is_a(ca->iface_gtype, G_TYPE_FLAGS)) ||
                            (ca->iface_full_name && strstr(ca->iface_full_name, "Flags") != NULL) ||
                            (svf->name && strstr(svf->name, "flags") != NULL);
                        g_log("Gjs", G_LOG_LEVEL_CRITICAL,
                              "JS ERROR: Error: Expected type %s for Argument 'out' but got type 'undefined'",
                              is_flags ? "Flags" : "Enum");
                    }
                }
                if (ca->caller_allocates && ca->iface_kind == GI_IFACE_STRUCT &&
                    ca->iface_gtype == G_TYPE_VALUE && dest) {
                    if (src && src->tag == GI_BVAL_BOXED && src->gtype_val == (uint64_t)G_TYPE_VALUE && src->ptr_val) {
                        const GValue* sv = (const GValue*)src->ptr_val;
                        if (G_IS_VALUE(sv)) {
                            g_value_init((GValue*)dest, G_VALUE_TYPE(sv));
                            g_value_copy(sv, (GValue*)dest);
                        }
                    } else if (src && src->tag != GI_BVAL_VOID && src->tag != GI_BVAL_NULL) {
                        bval_to_auto_gvalue(src, (GValue*)dest);
                    }
                } else if (ca->tag == GI_TYPE_TAG_ARRAY && dest) {
                    if (out_count > 0) {
                        GiBridgeVal list_bv;
                        memset(&list_bv, 0, sizeof(list_bv));
                        list_bv.tag = GI_BVAL_LIST;
                        list_bv.ptr_val = out_vals;
                        list_bv.len = out_count;
                        GiCompiledArg tmp_ca = *ca;
                        tmp_ca.transfer = GI_TRANSFER_EVERYTHING;
                        TempCleanup dummy_clean[4];
                        size_t dummy_nc = 0;
                        size_t col_len = 0;
                        void* arr_ptr = bval_to_c_collection(&list_bv, &tmp_ca, &col_len, dummy_clean, &dummy_nc, 4);
                        *(void**)dest = arr_ptr;
                        if (ca->len_arg_idx >= 0 && ffi_args[ca->len_arg_idx + 1]) {
                            void* ldest = *(void**)ffi_args[ca->len_arg_idx + 1];
                            GiBridgeVal lbv;
                            memset(&lbv, 0, sizeof(lbv));
                            lbv.tag = GI_BVAL_UINT64;
                            lbv.u64_val = (uint64_t)col_len;
                            write_bval_to_c_ptr(ldest, &lbv, &svf->args[ca->len_arg_idx]);
                        }
                    } else {
                        *(void**)dest = NULL;
                    }
                } else {
                    write_bval_to_c_ptr(dest, src, ca);
                }
                break;
            }
        }
    } else if (n_out_params > 0) {
        if (n_out_params > 1 && out_count == 0) {
            g_log("Gjs", G_LOG_LEVEL_CRITICAL,
                  "JS ERROR: Error: Function vfunc_%s() must return an Array",
                  svf->name ? svf->name : "");
        }
        size_t out_idx = 0;
        for (uint8_t i = 0; i < svf->n_args; ++i) {
            const GiCompiledArg* ca = &svf->args[i];
            if (ca->is_len_arg || ca->is_closure_arg || ca->is_destroy_arg) continue;
            if (ca->dir == GI_DIRECTION_OUT || ca->dir == GI_DIRECTION_INOUT) {
                void* dest = ffi_args[i + 1] ? *(void**)ffi_args[i + 1] : NULL;
                const GiBridgeVal* src = (out_idx < out_count) ? &out_vals[out_idx++] : &zero_val;
                write_bval_to_c_ptr(dest, src, ca);
            }
        }
    }

    /* Write return value using libffi x86_64 width rules */
    if (ret && svf->ret_tag != GI_TYPE_TAG_VOID) {
        if (out_ret.tag == GI_BVAL_VOID && out_count == 0 &&
            svf->ret_tag == GI_TYPE_TAG_INTERFACE && svf->ret_iface_kind == GI_IFACE_ENUM) {
            bool is_flags = (svf->ret_iface_gtype != G_TYPE_INVALID &&
                g_type_is_a(svf->ret_iface_gtype, G_TYPE_FLAGS)) ||
                (svf->ret_iface_full_name && strstr(svf->ret_iface_full_name, "Flags") != NULL) ||
                (svf->name && strstr(svf->name, "flags") != NULL);
            g_log("Gjs", G_LOG_LEVEL_CRITICAL,
                  "JS ERROR: Error: Expected type %s for Return value but got type 'undefined'",
                  is_flags ? "Flags" : "Enum");
        }
        switch (svf->ret_tag) {
            case GI_TYPE_TAG_BOOLEAN:
                *(ffi_arg*)ret = (bval_as_i64(&out_ret) != 0) ? 1 : 0;
                break;
            case GI_TYPE_TAG_INT8:
            case GI_TYPE_TAG_INT16:
            case GI_TYPE_TAG_INT32:
            case GI_TYPE_TAG_INT64:
                *(ffi_sarg*)ret = (ffi_sarg)bval_as_i64(&out_ret);
                break;
            case GI_TYPE_TAG_UINT8:
            case GI_TYPE_TAG_UINT16:
            case GI_TYPE_TAG_UINT32:
            case GI_TYPE_TAG_UINT64:
            case GI_TYPE_TAG_UNICHAR:
                *(ffi_arg*)ret = (ffi_arg)bval_as_u64(&out_ret);
                break;
            case GI_TYPE_TAG_FLOAT:
                *(float*)ret = (float)bval_as_f64(&out_ret);
                break;
            case GI_TYPE_TAG_DOUBLE:
                *(double*)ret = bval_as_f64(&out_ret);
                break;
            case GI_TYPE_TAG_GTYPE:
                *(ffi_arg*)ret = (ffi_arg)bval_as_u64(&out_ret);
                break;
            case GI_TYPE_TAG_UTF8:
            case GI_TYPE_TAG_FILENAME:
                *(void**)ret = (out_ret.tag == GI_BVAL_STRING && out_ret.str_val)
                    ? (void*)g_strdup(out_ret.str_val)
                    : NULL;
                break;
            case GI_TYPE_TAG_INTERFACE:
                if (svf->ret_iface_kind == GI_IFACE_ENUM) {
                    *(ffi_sarg*)ret = (ffi_sarg)bval_as_i64(&out_ret);
                } else if (svf->ret_iface_kind == GI_IFACE_OBJECT) {
                    void* p = (out_ret.tag == GI_BVAL_GOBJECT) ? out_ret.ptr_val : NULL;
                    if (p && svf->ret_transfer == GI_TRANSFER_EVERYTHING) {
                        g_object_ref(p);
                    }
                    *(void**)ret = p;
                } else if (svf->ret_iface_kind == GI_IFACE_VARIANT) {
                    void* p = (out_ret.tag == GI_BVAL_BOXED) ? out_ret.ptr_val : NULL;
                    if (p && svf->ret_transfer == GI_TRANSFER_EVERYTHING) {
                        g_variant_ref_sink((GVariant*)p);
                    }
                    *(void**)ret = p;
                } else if (svf->ret_iface_kind == GI_IFACE_STRUCT) {
                    void* p = (out_ret.tag == GI_BVAL_BOXED) ? out_ret.ptr_val : NULL;
                    if (p && svf->ret_transfer == GI_TRANSFER_EVERYTHING &&
                        svf->ret_iface_gtype != G_TYPE_INVALID &&
                        svf->ret_iface_gtype != G_TYPE_NONE &&
                        g_type_is_a(svf->ret_iface_gtype, G_TYPE_BOXED)) {
                        p = g_boxed_copy(svf->ret_iface_gtype, p);
                    }
                    *(void**)ret = p;
                } else {
                    *(void**)ret = (out_ret.tag != GI_BVAL_NULL && out_ret.tag != GI_BVAL_VOID)
                        ? out_ret.ptr_val : NULL;
                }
                break;
            default:
                *(void**)ret = (out_ret.tag != GI_BVAL_NULL && out_ret.tag != GI_BVAL_VOID)
                    ? out_ret.ptr_val : NULL;
                break;
        }
    }

    gi_bridge_val_clear(&out_ret);
    for (size_t k = 0; k < out_count; ++k) gi_bridge_val_clear(&out_vals[k]);
}

static bool resolve_vfunc_for_type(GType parent_gtype,
                                   const uint64_t* iface_gtypes,
                                   size_t n_ifaces,
                                   const char* vfunc_name,
                                   GIVFuncInfo** out_vf,
                                   GType* out_iface_gtype,
                                   size_t* out_offset) {
    *out_vf = NULL;
    *out_iface_gtype = G_TYPE_INVALID;
    *out_offset = 0;
    GIRepository* repo = get_repo();

    /* 1. Search implemented interfaces first (explicit Implements array) */
    for (size_t i = 0; i < n_ifaces; ++i) {
        GType igt = (GType)iface_gtypes[i];
        if (igt == G_TYPE_INVALID || !G_TYPE_IS_INTERFACE(igt)) continue;
        GIBaseInfo* info = gi_repository_find_by_gtype(repo, igt);
        if (!info) continue;
        if (GI_IS_INTERFACE_INFO(info)) {
            GIVFuncInfo* vf = gi_interface_info_find_vfunc(GI_INTERFACE_INFO(info), vfunc_name);
            if (vf) {
                size_t off = 0;
                GIStructInfo* if_struct = gi_interface_info_get_iface_struct(GI_INTERFACE_INFO(info));
                if (if_struct) {
                    GIFieldInfo* fld = gi_struct_info_find_field(if_struct, vfunc_name);
                    if (fld) {
                        off = gi_field_info_get_offset(fld);
                        gi_base_info_unref(GI_BASE_INFO(fld));
                    }
                    gi_base_info_unref(GI_BASE_INFO(if_struct));
                }
                if (off == 0) {
                    size_t vo = gi_vfunc_info_get_offset(vf);
                    if (vo != 0xFFFF) off = vo;
                }
                gi_base_info_unref(info);
                if (off > 0) {
                    *out_vf = vf;
                    *out_iface_gtype = igt;
                    *out_offset = off;
                    return true;
                }
                gi_base_info_unref(GI_BASE_INFO(vf));
                continue;
            }
        }
        gi_base_info_unref(info);
    }

    /* 2. Walk concrete ancestor classes up to GObject */
    for (GType cur = parent_gtype; cur != G_TYPE_INVALID && cur != 0; cur = g_type_parent(cur)) {
        GIBaseInfo* info = gi_repository_find_by_gtype(repo, cur);
        if (info && GI_IS_OBJECT_INFO(info)) {
            GIVFuncInfo* vf = gi_object_info_find_vfunc(GI_OBJECT_INFO(info), vfunc_name);
            if (vf) {
                size_t off = 0;
                GIStructInfo* cls_struct = gi_object_info_get_class_struct(GI_OBJECT_INFO(info));
                if (cls_struct) {
                    GIFieldInfo* fld = gi_struct_info_find_field(cls_struct, vfunc_name);
                    if (fld) {
                        off = gi_field_info_get_offset(fld);
                        gi_base_info_unref(GI_BASE_INFO(fld));
                    }
                    gi_base_info_unref(GI_BASE_INFO(cls_struct));
                }
                if (off == 0) {
                    size_t vo = gi_vfunc_info_get_offset(vf);
                    if (vo != 0xFFFF) off = vo;
                }
                gi_base_info_unref(info);
                if (off > 0) {
                    *out_vf = vf;
                    *out_iface_gtype = G_TYPE_INVALID;
                    *out_offset = off;
                    return true;
                }
                gi_base_info_unref(GI_BASE_INFO(vf));
                continue;
            }
        }
        if (info) gi_base_info_unref(info);
    }

    /* 3. Do NOT silently override parent-implemented interface vfuncs when the subclass
          omitted that interface from `Implements`; callers check parent interfaces to produce
          the exact GNOME GJS error message. */
    return false;
}

static bool find_parent_iface_for_vfunc(GType parent_gtype,
                                        const char* vfunc_name,
                                        char** out_iface_full_name) {
    GIRepository* repo = get_repo();
    guint n_parent_ifaces = 0;
    GType* parent_ifaces = g_type_interfaces(parent_gtype, &n_parent_ifaces);
    bool found = false;
    for (guint i = 0; i < n_parent_ifaces && !found; ++i) {
        GType igt = parent_ifaces[i];
        GIBaseInfo* info = gi_repository_find_by_gtype(repo, igt);
        if (info && GI_IS_INTERFACE_INFO(info)) {
            GIVFuncInfo* vf = gi_interface_info_find_vfunc(GI_INTERFACE_INFO(info), vfunc_name);
            if (vf) {
                if (out_iface_full_name) {
                    const char* ins = gi_base_info_get_namespace(info);
                    const char* iname = gi_base_info_get_name(info);
                    *out_iface_full_name = g_strdup_printf("%s.%s", ins ? ins : "", iname ? iname : "");
                }
                gi_base_info_unref(GI_BASE_INFO(vf));
                found = true;
            }
        }
        if (info) gi_base_info_unref(info);
    }
    g_free(parent_ifaces);
    return found;
}

bool gi_bridge_gtype_is_vfunc_static(uint64_t parent_gtype,
                                     const uint64_t* iface_gtypes,
                                     size_t n_ifaces,
                                     const char* vfunc_name,
                                     bool* out_exists,
                                     bool* out_is_static) {
    if (out_exists) *out_exists = false;
    if (out_is_static) *out_is_static = false;
    if (!vfunc_name) return false;
    GIVFuncInfo* vf = NULL;
    GType vf_iface = G_TYPE_INVALID;
    size_t vf_off = 0;
    if (resolve_vfunc_for_type((GType)parent_gtype, iface_gtypes, n_ifaces, vfunc_name,
                               &vf, &vf_iface, &vf_off)) {
        if (out_exists) *out_exists = true;
        bool is_meth = gi_callable_info_is_method(GI_CALLABLE_INFO(vf)) != FALSE;
        if (out_is_static) *out_is_static = !is_meth;
        gi_base_info_unref(GI_BASE_INFO(vf));
        return true;
    }
    /* Also check static callback fields on parent ObjectClass struct (e.g. vfunc_static_name) */
    GIRepository* repo = get_repo();
    for (GType cur = (GType)parent_gtype; cur != G_TYPE_INVALID && cur != 0; cur = g_type_parent(cur)) {
        GIBaseInfo* info = gi_repository_find_by_gtype(repo, cur);
        if (info && GI_IS_OBJECT_INFO(info)) {
            GIStructInfo* cls_struct = gi_object_info_get_class_struct(GI_OBJECT_INFO(info));
            if (cls_struct) {
                GIFieldInfo* fld = gi_struct_info_find_field(cls_struct, vfunc_name);
                if (fld) {
                    GITypeInfo* ft = gi_field_info_get_type_info(fld);
                    GIBaseInfo* fi = (ft && gi_type_info_get_tag(ft) == GI_TYPE_TAG_INTERFACE)
                        ? gi_type_info_get_interface(ft) : NULL;
                    bool is_cb = fi && GI_IS_CALLBACK_INFO(fi);
                    if (fi) gi_base_info_unref(fi);
                    if (ft) gi_base_info_unref(GI_BASE_INFO(ft));
                    gi_base_info_unref(GI_BASE_INFO(fld));
                    gi_base_info_unref(GI_BASE_INFO(cls_struct));
                    gi_base_info_unref(info);
                    if (is_cb) {
                        if (out_exists) *out_exists = true;
                        if (out_is_static) *out_is_static = true;
                        return true;
                    }
                    return false;
                }
                gi_base_info_unref(GI_BASE_INFO(cls_struct));
            }
        }
        if (info) gi_base_info_unref(info);
    }
    return false;
}

static void dyn_iface_vfunc_init(gpointer g_iface, gpointer iface_data) {
    DynamicTypeData* data = (DynamicTypeData*)iface_data;
    if (!data || !g_iface) return;
    GType this_iface = G_TYPE_FROM_INTERFACE(g_iface);
    for (size_t i = 0; i < data->n_vfuncs; ++i) {
        StoredVFunc* svf = &data->vfuncs[i];
        if (svf->iface_gtype == this_iface && svf->native_fn != NULL && svf->offset > 0) {
            *(void**)((uint8_t*)g_iface + svf->offset) = svf->native_fn;
        }
    }
}

uint64_t gi_bridge_register_gtype_ex(const char* type_name,
                                     uint64_t parent_gtype,
                                     const GiBridgePropDef* props,
                                     size_t n_props,
                                     const GiBridgeSignalDef* signals,
                                     size_t n_signals,
                                     const uint64_t* iface_gtypes,
                                     size_t n_ifaces,
                                     const GiBridgeTemplateDef* tmpl,
                                     char** out_err) {
    return gi_bridge_register_gtype_vfuncs(type_name, parent_gtype, 0, props, n_props,
                                           signals, n_signals, iface_gtypes, n_ifaces,
                                           tmpl, NULL, 0, out_err);
}

uint64_t gi_bridge_register_gtype_vfuncs(const char* type_name,
                                         uint64_t parent_gtype,
                                         uint32_t type_flags,
                                         const GiBridgePropDef* props,
                                         size_t n_props,
                                         const GiBridgeSignalDef* signals,
                                         size_t n_signals,
                                         const uint64_t* iface_gtypes,
                                         size_t n_ifaces,
                                         const GiBridgeTemplateDef* tmpl,
                                         const GiBridgeVFuncDef* vfuncs,
                                         size_t n_vfuncs,
                                         char** out_err) {
    if (!type_name || !type_name[0]) {
        set_err(out_err, "GTypeName cannot be empty");
        return G_TYPE_INVALID;
    }

    GType parent = (parent_gtype != 0 && parent_gtype != G_TYPE_INVALID)
        ? (GType)parent_gtype
        : G_TYPE_OBJECT;

    if (G_TYPE_IS_FINAL(parent)) {
        set_err(out_err, "Cannot inherit from a final type");
        return G_TYPE_INVALID;
    }

    GType existing = g_type_from_name(type_name);
    if (existing != G_TYPE_INVALID) {
        return (uint64_t)existing;
    }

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
            data->signals[i].flags = signals[i].flags;
            data->signals[i].accumulator = signals[i].accumulator;
            data->signals[i].class_handler = (GiBridgeSignalFn)signals[i].class_handler;
            data->signals[i].class_userdata = signals[i].class_userdata;
            data->signals[i].class_destroy = (GiBridgeDestroyFn)signals[i].class_destroy;
            if (signals[i].n_params > 0) {
                data->signals[i].param_gtypes = g_new0(GType, signals[i].n_params);
                for (uint32_t j = 0; j < signals[i].n_params; ++j) {
                    data->signals[i].param_gtypes[j] = (GType)signals[i].param_gtypes[j];
                }
            }
        }
    }

    if (tmpl) {
        if (tmpl->css_name && tmpl->css_name[0]) {
            data->css_name = g_strdup(tmpl->css_name);
        }
        if (tmpl->template_resource && tmpl->template_resource[0]) {
            data->has_template = true;
            data->template_resource = g_strdup(tmpl->template_resource);
        } else if (tmpl->template_bytes && tmpl->template_len > 0) {
            data->has_template = true;
            data->template_bytes = g_malloc(tmpl->template_len);
            memcpy(data->template_bytes, tmpl->template_bytes, tmpl->template_len);
            data->template_len = tmpl->template_len;
        }
        if (tmpl->children && tmpl->n_children > 0) {
            data->n_children = tmpl->n_children;
            data->children = g_new0(char*, tmpl->n_children);
            for (size_t i = 0; i < tmpl->n_children; ++i) {
                data->children[i] = g_strdup(tmpl->children[i]);
            }
        }
        if (tmpl->internal_children && tmpl->n_internal_children > 0) {
            data->n_internal_children = tmpl->n_internal_children;
            data->internal_children = g_new0(char*, tmpl->n_internal_children);
            for (size_t i = 0; i < tmpl->n_internal_children; ++i) {
                data->internal_children[i] = g_strdup(tmpl->internal_children[i]);
            }
        }
    }

    /* Compile and prepare libffi closures for overridden vfunc_* methods */
    if (vfuncs && n_vfuncs > 0) {
        data->vfuncs = g_new0(StoredVFunc, n_vfuncs);
        size_t compiled_n = 0;
        for (size_t i = 0; i < n_vfuncs; ++i) {
            const GiBridgeVFuncDef* vd = &vfuncs[i];
            if (!vd->name || !vd->cb) {
                if (vd->destroy_cb && vd->userdata) vd->destroy_cb(vd->userdata);
                continue;
            }
            GIVFuncInfo* vf = NULL;
            GType vf_iface = G_TYPE_INVALID;
            size_t vf_offset = 0;
            if (!resolve_vfunc_for_type(parent, iface_gtypes, n_ifaces, vd->name,
                                        &vf, &vf_iface, &vf_offset)) {
                if (vd->destroy_cb && vd->userdata) vd->destroy_cb(vd->userdata);
                char* p_iface_name = NULL;
                if (find_parent_iface_for_vfunc(parent, vd->name, &p_iface_name)) {
                    char* msg = g_strdup_printf(
                        "%s does not implement %s, add %s to your implements array",
                        type_name, p_iface_name, p_iface_name);
                    set_err(out_err, msg);
                    g_free(msg);
                    g_free(p_iface_name);
                } else {
                    char* msg = g_strdup_printf(
                        "Could not find definition of virtual function %s",
                        vd->name);
                    set_err(out_err, msg);
                    g_free(msg);
                }
                return G_TYPE_INVALID;
            }
            /* Reject unsupported async callback vfuncs like Gio.AsyncInitable.init_async */
            {
                GICallableInfo* vc = GI_CALLABLE_INFO(vf);
                unsigned int vn = gi_callable_info_get_n_args(vc);
                for (unsigned int a = 0; a < vn; ++a) {
                    GIArgInfo* ai = gi_callable_info_get_arg(vc, a);
                    GITypeInfo* ti = gi_arg_info_get_type_info(ai);
                    bool is_async = false;
                    GiIfaceKind ik = GI_IFACE_OTHER;
                    GITypeTag tt = GI_TYPE_TAG_VOID;
                    GType dummy_gt = G_TYPE_INVALID;
                    char* dummy_fn = NULL;
                    GITypeTag dummy_et = GI_TYPE_TAG_VOID;
                    classify_type_info(ti, &tt, &ik, &dummy_gt, &dummy_fn, &dummy_et, &is_async);
                    if (dummy_fn) g_free(dummy_fn);
                    gi_base_info_unref(GI_BASE_INFO(ti));
                    gi_base_info_unref(GI_BASE_INFO(ai));
                    if (is_async || ik == GI_IFACE_CALLBACK) {
                        if (vd->destroy_cb && vd->userdata) vd->destroy_cb(vd->userdata);
                        gi_base_info_unref(GI_BASE_INFO(vf));
                        char* msg = g_strdup_printf(
                            "Unsupported callback argument in vfunc_%s on %s",
                            vd->name, type_name);
                        set_err(out_err, msg);
                        g_free(msg);
                        return G_TYPE_INVALID;
                    }
                }
            }
            StoredVFunc* svf = &data->vfuncs[compiled_n];
            svf->name = g_strdup(vd->name);
            svf->vfunc_info = vf;
            svf->iface_gtype = vf_iface;
            svf->offset = vf_offset;
            svf->cb = vd->cb;
            svf->userdata = vd->userdata;
            svf->destroy_cb = vd->destroy_cb;

            GICallableInfo* callable = GI_CALLABLE_INFO(vf);
            svf->throws = gi_callable_info_can_throw_gerror(callable) != FALSE;
            GITypeInfo* rtype = gi_callable_info_get_return_type(callable);
            svf->ret_transfer = gi_callable_info_get_caller_owns(callable);
            classify_type_info(rtype, &svf->ret_tag, &svf->ret_iface_kind,
                               &svf->ret_iface_gtype, &svf->ret_iface_full_name,
                               &svf->ret_elem_tag, NULL);
            gi_base_info_unref(GI_BASE_INFO(rtype));

            unsigned int raw_n = gi_callable_info_get_n_args(callable);
            if (raw_n > 30) raw_n = 30;
            svf->n_args = (uint8_t)raw_n;
            for (unsigned int a = 0; a < raw_n; ++a) {
                GiCompiledArg* ca = &svf->args[a];
                ca->len_arg_idx = -1;
                ca->closure_arg_idx = -1;
                ca->destroy_arg_idx = -1;
                GIArgInfo* ainfo = gi_callable_info_get_arg(callable, a);
                ca->dir = gi_arg_info_get_direction(ainfo);
                ca->transfer = gi_arg_info_get_ownership_transfer(ainfo);
                ca->caller_allocates = gi_arg_info_is_caller_allocates(ainfo) != FALSE;
                ca->fixed_size = -1;
                GITypeInfo* atinfo = gi_arg_info_get_type_info(ainfo);
                classify_type_info(atinfo, &ca->tag, &ca->iface_kind, &ca->iface_gtype,
                                   &ca->iface_full_name, &ca->elem_tag, NULL);
                if (ca->tag == GI_TYPE_TAG_ARRAY) {
                    ca->array_type = gi_type_info_get_array_type(atinfo);
                    ca->is_zero_terminated = gi_type_info_is_zero_terminated(atinfo) != FALSE;
                    size_t fsz = 0;
                    ca->fixed_size = gi_type_info_get_array_fixed_size(atinfo, &fsz) ? (ssize_t)fsz : -1;
                    ca->elem_type_info = gi_type_info_get_param_type(atinfo, 0);
                    unsigned int lidx = 0;
                    if (gi_type_info_get_array_length_index(atinfo, &lidx) && lidx < raw_n) {
                        ca->len_arg_idx = (int8_t)lidx;
                    }
                } else if (ca->tag == GI_TYPE_TAG_GLIST || ca->tag == GI_TYPE_TAG_GSLIST) {
                    ca->elem_type_info = gi_type_info_get_param_type(atinfo, 0);
                    if (ca->elem_type_info) ca->elem_tag = gi_type_info_get_tag(ca->elem_type_info);
                } else if (ca->tag == GI_TYPE_TAG_GHASH) {
                    ca->elem_type_info = gi_type_info_get_param_type(atinfo, 0);
                    ca->val_type_info = gi_type_info_get_param_type(atinfo, 1);
                }
                gi_base_info_unref(GI_BASE_INFO(atinfo));
                gi_base_info_unref(GI_BASE_INFO(ainfo));
            }
            for (unsigned int a = 0; a < raw_n; ++a) {
                if (svf->args[a].len_arg_idx >= 0) {
                    svf->args[svf->args[a].len_arg_idx].is_len_arg = true;
                }
            }

            svf->closure = gi_callable_info_create_closure(
                callable, &svf->cif, bridge_vfunc_ffi_callback, svf);
            if (svf->closure) {
                svf->native_fn = (void*)gi_callable_info_get_closure_native_address(callable, svf->closure);
                compiled_n++;
            } else {
                if (vd->destroy_cb && vd->userdata) vd->destroy_cb(vd->userdata);
                gi_base_info_unref(GI_BASE_INFO(vf));
                g_free(svf->name);
                memset(svf, 0, sizeof(*svf));
            }
        }
        data->n_vfuncs = compiled_n;
    }

    GTypeInfo tinfo;
    memset(&tinfo, 0, sizeof(tinfo));
    tinfo.class_size = (guint16)q.class_size;
    tinfo.class_init = dyn_class_init;
    tinfo.class_data = data;
    tinfo.instance_size = (guint16)q.instance_size;
    if (data->has_template) {
        tinfo.instance_init = dyn_instance_init;
    }

    GType registered = g_type_register_static(parent, type_name, &tinfo, (GTypeFlags)type_flags);
    if (registered == G_TYPE_INVALID) {
        set_err(out_err, "g_type_register_static failed");
        return G_TYPE_INVALID;
    }

    /* Register implemented interfaces with dyn_iface_vfunc_init so interface vfuncs install cleanly */
    GHashTable* added_ifaces = g_hash_table_new(g_direct_hash, g_direct_equal);
    if (iface_gtypes && n_ifaces > 0) {
        GInterfaceInfo iface_info;
        memset(&iface_info, 0, sizeof(iface_info));
        iface_info.interface_init = dyn_iface_vfunc_init;
        iface_info.interface_data = data;
        for (size_t i = 0; i < n_ifaces; ++i) {
            GType igt = (GType)iface_gtypes[i];
            if (igt != G_TYPE_INVALID && G_TYPE_IS_INTERFACE(igt) &&
                !g_hash_table_contains(added_ifaces, (gpointer)igt)) {
                g_hash_table_add(added_ifaces, (gpointer)igt);
                g_type_add_interface_static(registered, igt, &iface_info);
            }
        }
    }
    /* Also attach any parent-implemented interfaces whose vfuncs were overridden on this subclass */
    for (size_t i = 0; i < data->n_vfuncs; ++i) {
        GType igt = data->vfuncs[i].iface_gtype;
        if (igt != G_TYPE_INVALID && G_TYPE_IS_INTERFACE(igt) &&
            !g_hash_table_contains(added_ifaces, (gpointer)igt)) {
            g_hash_table_add(added_ifaces, (gpointer)igt);
            GInterfaceInfo iface_info;
            memset(&iface_info, 0, sizeof(iface_info));
            iface_info.interface_init = dyn_iface_vfunc_init;
            iface_info.interface_data = data;
            g_type_add_interface_static(registered, igt, &iface_info);
        }
    }
    g_hash_table_destroy(added_ifaces);

    return (uint64_t)registered;
}

uint64_t gi_bridge_register_gtype(const char* type_name,
                                  uint64_t parent_gtype,
                                  const GiBridgePropDef* props,
                                  size_t n_props,
                                  const GiBridgeSignalDef* signals,
                                  size_t n_signals,
                                  const uint64_t* iface_gtypes,
                                  size_t n_ifaces,
                                  char** out_err) {
    return gi_bridge_register_gtype_vfuncs(type_name, parent_gtype, 0, props, n_props,
                                           signals, n_signals, iface_gtypes, n_ifaces,
                                           NULL, NULL, 0, out_err);
}

typedef struct {
    GiBridgeBindTransformFn to_cb;
    void* to_ud;
    GiBridgeDestroyFn to_destroy;
    GiBridgeBindTransformFn from_cb;
    void* from_ud;
    GiBridgeDestroyFn from_destroy;
} BridgeBindData;

static gboolean bridge_bind_transform_to(GBinding* binding,
                                         const GValue* from_value,
                                         GValue* to_value,
                                         gpointer user_data) {
    BridgeBindData* bd = (BridgeBindData*)user_data;
    if (!bd || !bd->to_cb) {
        return g_value_transform(from_value, to_value);
    }
    GiBridgeVal fv;
    memset(&fv, 0, sizeof(fv));
    gvalue_to_bval_ex(from_value, &fv, true);
    GiBridgeVal tv;
    memset(&tv, 0, sizeof(tv));
    bool ok = bd->to_cb(bd->to_ud, (void*)binding, &fv, &tv);
    if (fv.owned) gi_bridge_val_clear(&fv);
    if (!ok) {
        if (tv.owned) gi_bridge_val_clear(&tv);
        return FALSE;
    }
    GValue tmp = G_VALUE_INIT;
    gboolean res = FALSE;
    if (bval_to_gvalue(&tv, G_VALUE_TYPE(to_value), &tmp)) {
        g_value_copy(&tmp, to_value);
        g_value_unset(&tmp);
        res = TRUE;
    }
    if (tv.owned) gi_bridge_val_clear(&tv);
    return res;
}

static gboolean bridge_bind_transform_from(GBinding* binding,
                                           const GValue* from_value,
                                           GValue* to_value,
                                           gpointer user_data) {
    BridgeBindData* bd = (BridgeBindData*)user_data;
    if (!bd || !bd->from_cb) {
        return g_value_transform(from_value, to_value);
    }
    GiBridgeVal fv;
    memset(&fv, 0, sizeof(fv));
    gvalue_to_bval_ex(from_value, &fv, true);
    GiBridgeVal tv;
    memset(&tv, 0, sizeof(tv));
    bool ok = bd->from_cb(bd->from_ud, (void*)binding, &fv, &tv);
    if (fv.owned) gi_bridge_val_clear(&fv);
    if (!ok) {
        if (tv.owned) gi_bridge_val_clear(&tv);
        return FALSE;
    }
    GValue tmp = G_VALUE_INIT;
    gboolean res = FALSE;
    if (bval_to_gvalue(&tv, G_VALUE_TYPE(to_value), &tmp)) {
        g_value_copy(&tmp, to_value);
        g_value_unset(&tmp);
        res = TRUE;
    }
    if (tv.owned) gi_bridge_val_clear(&tv);
    return res;
}

static void bridge_bind_data_destroy(gpointer data) {
    BridgeBindData* bd = (BridgeBindData*)data;
    if (!bd) return;
    if (bd->to_destroy && bd->to_ud) bd->to_destroy(bd->to_ud);
    if (bd->from_destroy && bd->from_ud) bd->from_destroy(bd->from_ud);
    g_free(bd);
}

void* gi_bridge_bind_property_full(void* source,
                                   const char* source_prop,
                                   void* target,
                                   const char* target_prop,
                                   uint32_t flags,
                                   GiBridgeBindTransformFn to_cb,
                                   void* to_ud,
                                   GiBridgeDestroyFn to_destroy,
                                   GiBridgeBindTransformFn from_cb,
                                   void* from_ud,
                                   GiBridgeDestroyFn from_destroy) {
    if (!source || !G_IS_OBJECT(source) || !target || !G_IS_OBJECT(target) ||
        !source_prop || !target_prop) {
        if (to_destroy && to_ud) to_destroy(to_ud);
        if (from_destroy && from_ud) from_destroy(from_ud);
        return NULL;
    }
    BridgeBindData* bd = g_new0(BridgeBindData, 1);
    bd->to_cb = to_cb;
    bd->to_ud = to_ud;
    bd->to_destroy = to_destroy;
    bd->from_cb = from_cb;
    bd->from_ud = from_ud;
    bd->from_destroy = from_destroy;
    char* sp = canonicalize_prop_name(source_prop);
    char* tp = canonicalize_prop_name(target_prop);
    GBinding* binding = g_object_bind_property_full(
        G_OBJECT(source), sp,
        G_OBJECT(target), tp,
        (GBindingFlags)flags,
        to_cb ? bridge_bind_transform_to : NULL,
        from_cb ? bridge_bind_transform_from : NULL,
        bd,
        bridge_bind_data_destroy);
    g_free(sp);
    g_free(tp);
    return (void*)binding;
}

void gi_bridge_binding_group_bind_full(void* group,
                                       const char* source_prop,
                                       void* target,
                                       const char* target_prop,
                                       uint32_t flags,
                                       GiBridgeBindTransformFn to_cb,
                                       void* to_ud,
                                       GiBridgeDestroyFn to_destroy,
                                       GiBridgeBindTransformFn from_cb,
                                       void* from_ud,
                                       GiBridgeDestroyFn from_destroy) {
    if (!group || !G_IS_BINDING_GROUP(group) || !target || !G_IS_OBJECT(target) ||
        !source_prop || !target_prop) {
        if (to_destroy && to_ud) to_destroy(to_ud);
        if (from_destroy && from_ud) from_destroy(from_ud);
        return;
    }
    BridgeBindData* bd = g_new0(BridgeBindData, 1);
    bd->to_cb = to_cb;
    bd->to_ud = to_ud;
    bd->to_destroy = to_destroy;
    bd->from_cb = from_cb;
    bd->from_ud = from_ud;
    bd->from_destroy = from_destroy;
    char* sp = canonicalize_prop_name(source_prop);
    char* tp = canonicalize_prop_name(target_prop);
    g_binding_group_bind_full(
        G_BINDING_GROUP(group), sp,
        G_OBJECT(target), tp,
        (GBindingFlags)flags,
        to_cb ? bridge_bind_transform_to : NULL,
        from_cb ? bridge_bind_transform_from : NULL,
        bd,
        bridge_bind_data_destroy);
    g_free(sp);
    g_free(tp);
}

static GParamSpec* create_pspec_from_stored(const StoredPropSpec* sp) {
    if (sp->value_gtype == G_TYPE_INT) {
        return g_param_spec_int(sp->name, sp->nick, sp->blurb,
                                (gint)sp->min_i64, (gint)sp->max_i64, (gint)sp->default_i64,
                                sp->flags);
    } else if (sp->value_gtype == G_TYPE_UINT) {
        return g_param_spec_uint(sp->name, sp->nick, sp->blurb,
                                 (guint)sp->min_i64, (guint)sp->max_i64, (guint)sp->default_i64,
                                 sp->flags);
    } else if (sp->value_gtype == G_TYPE_INT64) {
        return g_param_spec_int64(sp->name, sp->nick, sp->blurb,
                                  sp->min_i64, sp->max_i64, sp->default_i64, sp->flags);
    } else if (sp->value_gtype == G_TYPE_UINT64) {
        return g_param_spec_uint64(sp->name, sp->nick, sp->blurb,
                                   (guint64)sp->min_i64, (guint64)sp->max_i64, (guint64)sp->default_i64,
                                   sp->flags);
    } else if (sp->value_gtype == G_TYPE_BOOLEAN) {
        return g_param_spec_boolean(sp->name, sp->nick, sp->blurb,
                                    sp->default_bool ? TRUE : FALSE, sp->flags);
    } else if (sp->value_gtype == G_TYPE_DOUBLE) {
        return g_param_spec_double(sp->name, sp->nick, sp->blurb,
                                   sp->min_f64, sp->max_f64, sp->default_f64, sp->flags);
    } else if (sp->value_gtype == G_TYPE_FLOAT) {
        return g_param_spec_float(sp->name, sp->nick, sp->blurb,
                                  (gfloat)sp->min_f64, (gfloat)sp->max_f64, (gfloat)sp->default_f64, sp->flags);
    } else if (sp->value_gtype == G_TYPE_STRING) {
        return g_param_spec_string(sp->name, sp->nick, sp->blurb, sp->default_str, sp->flags);
    } else if (sp->value_gtype == G_TYPE_POINTER) {
        return g_param_spec_pointer(sp->name, sp->nick, sp->blurb, sp->flags);
    } else if (sp->value_gtype == G_TYPE_VARIANT) {
        return g_param_spec_variant(sp->name, sp->nick, sp->blurb, G_VARIANT_TYPE_ANY, NULL, sp->flags);
    } else if (g_type_is_a(sp->value_gtype, G_TYPE_ENUM)) {
        return g_param_spec_enum(sp->name, sp->nick, sp->blurb,
                                 sp->value_gtype, (gint)sp->default_i64, sp->flags);
    } else if (g_type_is_a(sp->value_gtype, G_TYPE_FLAGS)) {
        return g_param_spec_flags(sp->name, sp->nick, sp->blurb,
                                  sp->value_gtype, (guint)sp->default_i64, sp->flags);
    } else if (g_type_is_a(sp->value_gtype, G_TYPE_OBJECT) || G_TYPE_IS_INTERFACE(sp->value_gtype)) {
        return g_param_spec_object(sp->name, sp->nick, sp->blurb, sp->value_gtype, sp->flags);
    } else if (g_type_is_a(sp->value_gtype, G_TYPE_BOXED)) {
        return g_param_spec_boxed(sp->name, sp->nick, sp->blurb, sp->value_gtype, sp->flags);
    }
    return NULL;
}

static void dyn_iface_default_init(gpointer g_iface, gpointer iface_data) {
    DynamicTypeData* data = (DynamicTypeData*)iface_data;
    if (!data) return;
    GType this_type = G_TYPE_FROM_INTERFACE(g_iface);
    data->registered_type = this_type;
    for (size_t i = 0; i < data->n_props; ++i) {
        GParamSpec* ps = create_pspec_from_stored(&data->props[i]);
        if (ps) {
            g_object_interface_install_property(g_iface, ps);
        }
    }
    for (size_t i = 0; i < data->n_signals; ++i) {
        StoredSignalSpec* ss = &data->signals[i];
        GSignalFlags sflags = ss->flags ? (GSignalFlags)ss->flags : G_SIGNAL_RUN_FIRST;
        GSignalAccumulator accum = NULL;
        if (ss->accumulator == 1) {
            accum = g_signal_accumulator_first_wins;
        } else if (ss->accumulator == 2) {
            accum = g_signal_accumulator_true_handled;
        }
        GClosure* class_closure = NULL;
        if (ss->class_handler) {
            BridgeSignalClosure* bc =
                (BridgeSignalClosure*)g_closure_new_simple(sizeof(BridgeSignalClosure), NULL);
            bc->cb = ss->class_handler;
            bc->userdata = ss->class_userdata;
            bc->destroy_cb = ss->class_destroy;
            g_closure_set_marshal(&bc->base, bridge_signal_marshal);
            g_closure_add_invalidate_notifier(&bc->base, NULL, bridge_signal_invalidate);
            class_closure = &bc->base;
        }
        g_signal_newv(ss->name,
                      this_type,
                      sflags,
                      class_closure,
                      accum,
                      NULL,
                      NULL,
                      ss->return_gtype,
                      ss->n_params,
                      ss->n_params > 0 ? ss->param_gtypes : NULL);
    }
}

uint64_t gi_bridge_register_ginterface(const char* type_name,
                                       const uint64_t* req_gtypes,
                                       size_t n_reqs,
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
            data->signals[i].flags = signals[i].flags;
            data->signals[i].accumulator = signals[i].accumulator;
            data->signals[i].class_handler = (GiBridgeSignalFn)signals[i].class_handler;
            data->signals[i].class_userdata = signals[i].class_userdata;
            data->signals[i].class_destroy = (GiBridgeDestroyFn)signals[i].class_destroy;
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
    tinfo.class_size = sizeof(GTypeInterface);
    tinfo.class_init = dyn_iface_default_init;
    tinfo.class_data = data;

    GType registered = g_type_register_static(G_TYPE_INTERFACE, type_name, &tinfo, 0);
    if (registered == G_TYPE_INVALID) {
        set_err(out_err, "g_type_register_static (interface) failed");
        return G_TYPE_INVALID;
    }

    if (req_gtypes && n_reqs > 0) {
        for (size_t i = 0; i < n_reqs; ++i) {
            GType req = (GType)req_gtypes[i];
            if (req != G_TYPE_INVALID && req != G_TYPE_NONE) {
                g_type_interface_add_prerequisite(registered, req);
            }
        }
    } else {
        g_type_interface_add_prerequisite(registered, G_TYPE_OBJECT);
    }

    /* Trigger default_init so properties & signals are immediately queryable */
    gpointer def_iface = g_type_default_interface_ref(registered);
    if (def_iface) {
        g_type_default_interface_unref(def_iface);
    }

    return (uint64_t)registered;
}

void* gi_bridge_widget_get_template_child(void* widget, uint64_t widget_gtype, const char* child_name) {
    if (!widget || widget_gtype == G_TYPE_INVALID || !child_name) return NULL;
    GtkWidgetGetTemplateChildFn get_child =
        (GtkWidgetGetTemplateChildFn)dlsym(RTLD_DEFAULT, "gtk_widget_get_template_child");
    if (!get_child) return NULL;
    return get_child(widget, (GType)widget_gtype, child_name);
}

void* gi_bridge_gtk_closure_expression_new(uint64_t value_gtype,
                                           GiBridgeSignalFn cb,
                                           void* userdata,
                                           GiBridgeDestroyFn destroy_cb,
                                           void* const* params,
                                           size_t n_params) {
    GtkClosureExpressionNewFn new_fn =
        (GtkClosureExpressionNewFn)dlsym(RTLD_DEFAULT, "gtk_closure_expression_new");
    if (!new_fn || !cb) {
        if (destroy_cb && userdata) destroy_cb(userdata);
        return NULL;
    }
    GClosure* closure = g_closure_new_simple(sizeof(BridgeSignalClosure), NULL);
    BridgeSignalClosure* bc = (BridgeSignalClosure*)closure;
    bc->cb = cb;
    bc->userdata = userdata;
    bc->destroy_cb = destroy_cb;
    g_closure_set_marshal(closure, bridge_signal_marshal);
    g_closure_add_invalidate_notifier(closure, NULL, bridge_signal_invalidate);
    return new_fn((GType)value_gtype, closure, (guint)n_params, (void**)params);
}

void gi_bridge_gtk_expression_unref(void* expr) {
    if (!expr) return;
    GtkExpressionUnrefFn unref_fn =
        (GtkExpressionUnrefFn)dlsym(RTLD_DEFAULT, "gtk_expression_unref");
    if (unref_fn) {
        unref_fn(expr);
    }
}

/* ---------------- GLib.Variant Helpers ---------------- */

void* gi_bridge_variant_new_basic(char type_char, const GiBridgeVal* val, char** out_err) {
    GVariant* v = NULL;
    switch (type_char) {
        case 'b': v = g_variant_new_boolean(bval_as_i64(val) != 0); break;
        case 'y': v = g_variant_new_byte((guchar)bval_as_u64(val)); break;
        case 'n': v = g_variant_new_int16((gint16)bval_as_i64(val)); break;
        case 'q': v = g_variant_new_uint16((guint16)bval_as_u64(val)); break;
        case 'i': v = g_variant_new_int32((gint32)bval_as_i64(val)); break;
        case 'u': v = g_variant_new_uint32((guint32)bval_as_u64(val)); break;
        case 'x': v = g_variant_new_int64((gint64)bval_as_i64(val)); break;
        case 't': v = g_variant_new_uint64((guint64)bval_as_u64(val)); break;
        case 'h': v = g_variant_new_handle((gint32)bval_as_i64(val)); break;
        case 'd': v = g_variant_new_double(bval_as_f64(val)); break;
        case 's': {
            const char* s = (val && val->str_val) ? val->str_val : "";
            v = g_variant_new_string(s);
            break;
        }
        case 'o': {
            const char* s = (val && val->str_val) ? val->str_val : "/";
            if (!g_variant_is_object_path(s)) {
                set_err(out_err, "invalid GVariant object path");
                return NULL;
            }
            v = g_variant_new_object_path(s);
            break;
        }
        case 'g': {
            const char* s = (val && val->str_val) ? val->str_val : "";
            if (!g_variant_is_signature(s)) {
                set_err(out_err, "invalid GVariant signature string");
                return NULL;
            }
            v = g_variant_new_signature(s);
            break;
        }
        case 'v': {
            if (!val || !val->ptr_val) {
                set_err(out_err, "GVariant 'v' requires a GLib.Variant value");
                return NULL;
            }
            v = g_variant_new_variant((GVariant*)val->ptr_val);
            break;
        }
        default: {
            char* msg = g_strdup_printf("unsupported GVariant basic type '%c'", type_char);
            set_err(out_err, msg);
            g_free(msg);
            return NULL;
        }
    }
    return v ? g_variant_ref_sink(v) : NULL;
}

void* gi_bridge_variant_new_strv(const char* const* items, size_t n_items) {
    GVariant* v = g_variant_new_strv(items, (gssize)n_items);
    return v ? g_variant_ref_sink(v) : NULL;
}

void* gi_bridge_variant_new_array(const char* elem_sig, void* const* children,
                                  size_t n_children, char** out_err) {
    if (!elem_sig || !g_variant_type_string_is_valid(elem_sig)) {
        set_err(out_err, "invalid GVariant array element type signature");
        return NULL;
    }
    GVariantType* elem_type = g_variant_type_new(elem_sig);
    GVariant* v = g_variant_new_array(elem_type, (GVariant* const*)children, n_children);
    g_variant_type_free(elem_type);
    return v ? g_variant_ref_sink(v) : NULL;
}

void* gi_bridge_variant_new_tuple(void* const* children, size_t n_children) {
    GVariant* v = g_variant_new_tuple((GVariant* const*)children, n_children);
    return v ? g_variant_ref_sink(v) : NULL;
}

void* gi_bridge_variant_new_dict_entry(void* key_var, void* val_var) {
    if (!key_var || !val_var) return NULL;
    GVariant* v = g_variant_new_dict_entry((GVariant*)key_var, (GVariant*)val_var);
    return v ? g_variant_ref_sink(v) : NULL;
}

void* gi_bridge_variant_new_maybe(const char* child_sig, void* child_or_null, char** out_err) {
    if (!child_sig || !g_variant_type_string_is_valid(child_sig)) {
        set_err(out_err, "invalid GVariant maybe child type signature");
        return NULL;
    }
    GVariantType* ctype = g_variant_type_new(child_sig);
    GVariant* v = g_variant_new_maybe(ctype, (GVariant*)child_or_null);
    g_variant_type_free(ctype);
    return v ? g_variant_ref_sink(v) : NULL;
}

const char* gi_bridge_variant_get_type_string(void* variant) {
    if (!variant) return "";
    return g_variant_get_type_string((GVariant*)variant);
}

char gi_bridge_variant_classify(void* variant) {
    if (!variant) return 0;
    return (char)g_variant_classify((GVariant*)variant);
}

bool gi_bridge_variant_equal(void* a, void* b) {
    if (!a || !b) return a == b;
    return g_variant_equal((GVariant*)a, (GVariant*)b) != FALSE;
}

bool gi_bridge_variant_get_basic(void* variant, GiBridgeVal* out_val) {
    if (!variant || !out_val) return false;
    memset(out_val, 0, sizeof(*out_val));
    GVariant* v = (GVariant*)variant;
    switch (g_variant_classify(v)) {
        case G_VARIANT_CLASS_BOOLEAN:
            out_val->tag = GI_BVAL_BOOL;
            out_val->i64_val = g_variant_get_boolean(v) ? 1 : 0;
            return true;
        case G_VARIANT_CLASS_BYTE:
            out_val->tag = GI_BVAL_UINT64;
            out_val->u64_val = g_variant_get_byte(v);
            return true;
        case G_VARIANT_CLASS_INT16:
            out_val->tag = GI_BVAL_INT64;
            out_val->i64_val = g_variant_get_int16(v);
            return true;
        case G_VARIANT_CLASS_UINT16:
            out_val->tag = GI_BVAL_UINT64;
            out_val->u64_val = g_variant_get_uint16(v);
            return true;
        case G_VARIANT_CLASS_INT32:
            out_val->tag = GI_BVAL_INT64;
            out_val->i64_val = g_variant_get_int32(v);
            return true;
        case G_VARIANT_CLASS_UINT32:
            out_val->tag = GI_BVAL_UINT64;
            out_val->u64_val = g_variant_get_uint32(v);
            return true;
        case G_VARIANT_CLASS_INT64:
            out_val->tag = GI_BVAL_INT64;
            out_val->i64_val = g_variant_get_int64(v);
            warn_unsafe_i64(out_val->i64_val);
            return true;
        case G_VARIANT_CLASS_UINT64:
            out_val->tag = GI_BVAL_UINT64;
            out_val->u64_val = g_variant_get_uint64(v);
            warn_unsafe_u64(out_val->u64_val);
            return true;
        case G_VARIANT_CLASS_HANDLE:
            out_val->tag = GI_BVAL_INT64;
            out_val->i64_val = g_variant_get_handle(v);
            return true;
        case G_VARIANT_CLASS_DOUBLE:
            out_val->tag = GI_BVAL_DOUBLE;
            out_val->f64_val = g_variant_get_double(v);
            return true;
        case G_VARIANT_CLASS_STRING:
        case G_VARIANT_CLASS_OBJECT_PATH:
        case G_VARIANT_CLASS_SIGNATURE: {
            gsize len = 0;
            const char* s = g_variant_get_string(v, &len);
            out_val->tag = GI_BVAL_STRING;
            out_val->str_val = (char*)s;
            out_val->len = len;
            out_val->owned = false;
            return true;
        }
        default:
            return false;
    }
}

void* gi_bridge_variant_get_variant(void* variant) {
    if (!variant) return NULL;
    return g_variant_get_variant((GVariant*)variant);
}

void* gi_bridge_variant_get_maybe(void* variant) {
    if (!variant) return NULL;
    return g_variant_get_maybe((GVariant*)variant);
}

size_t gi_bridge_variant_n_children(void* variant) {
    if (!variant) return 0;
    return g_variant_n_children((GVariant*)variant);
}

void* gi_bridge_variant_get_child_value(void* variant, size_t idx) {
    if (!variant) return NULL;
    return g_variant_get_child_value((GVariant*)variant, idx);
}

bool gi_bridge_variant_is_dict_array(void* variant) {
    if (!variant) return false;
    return g_variant_is_of_type((GVariant*)variant, G_VARIANT_TYPE_DICTIONARY) != FALSE;
}

/* ---------------- GLib.Bytes Helpers ---------------- */

void* gi_bridge_bytes_new(const uint8_t* data, size_t len) {
    return g_bytes_new(data, len);
}

size_t gi_bridge_bytes_get_size(void* bytes) {
    if (!bytes) return 0;
    return g_bytes_get_size((GBytes*)bytes);
}

const uint8_t* gi_bridge_bytes_get_data(void* bytes, size_t* out_len) {
    if (!bytes) {
        if (out_len) *out_len = 0;
        return NULL;
    }
    gsize sz = 0;
    const void* p = g_bytes_get_data((GBytes*)bytes, &sz);
    if (out_len) *out_len = sz;
    return (const uint8_t*)p;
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

typedef struct {
    GClosure base;
    GiBridgeSourceFn cb;
    void* userdata;
    GiBridgeDestroyFn destroy_cb;
} BridgeSourceClosure;

static void bridge_source_closure_marshal(GClosure* closure,
                                          GValue* return_value,
                                          guint n_param_values,
                                          const GValue* param_values,
                                          gpointer invocation_hint,
                                          gpointer marshal_data) {
    (void)n_param_values;
    (void)param_values;
    (void)invocation_hint;
    (void)marshal_data;
    BridgeSourceClosure* bc = (BridgeSourceClosure*)closure;
    gboolean keep = FALSE;
    if (bc->cb) {
        keep = bc->cb(bc->userdata) ? TRUE : FALSE;
    }
    if (return_value && G_IS_VALUE(return_value) && G_VALUE_HOLDS_BOOLEAN(return_value)) {
        g_value_set_boolean(return_value, keep);
    }
}

static void bridge_source_closure_invalidate(gpointer data, GClosure* closure) {
    (void)data;
    BridgeSourceClosure* bc = (BridgeSourceClosure*)closure;
    if (bc->destroy_cb && bc->userdata) {
        bc->destroy_cb(bc->userdata);
        bc->userdata = NULL;
    }
    bc->cb = NULL;
}

bool gi_bridge_source_set_closure(void* source, GiBridgeSourceFn cb,
                                  void* userdata, GiBridgeDestroyFn destroy_cb) {
    if (!source || !cb) {
        if (destroy_cb && userdata) destroy_cb(userdata);
        return false;
    }
    GClosure* closure = g_closure_new_simple(sizeof(BridgeSourceClosure), NULL);
    BridgeSourceClosure* bc = (BridgeSourceClosure*)closure;
    bc->cb = cb;
    bc->userdata = userdata;
    bc->destroy_cb = destroy_cb;
    g_closure_set_marshal(closure, bridge_source_closure_marshal);
    g_closure_add_invalidate_notifier(closure, NULL, bridge_source_closure_invalidate);
    g_source_set_closure((GSource*)source, closure);
    return true;
}

bool gi_bridge_source_remove(uint32_t source_id) {
    return g_source_remove(source_id) != FALSE;
}

bool gi_bridge_main_context_iteration(bool may_block) {
    return g_main_context_iteration(NULL, may_block ? TRUE : FALSE) != FALSE;
}

bool gi_bridge_main_context_iteration_ctx(void* main_ctx, bool may_block) {
    return g_main_context_iteration((GMainContext*)main_ctx, may_block ? TRUE : FALSE) != FALSE;
}

bool gi_bridge_main_context_has_blocking_work(void* main_ctx) {
    GMainContext* ctx = main_ctx ? (GMainContext*)main_ctx : g_main_context_default();
    if (!g_main_context_acquire(ctx)) {
        return true;
    }
    gint max_prio = 0;
    gboolean ready = g_main_context_prepare(ctx, &max_prio);
    if (ready) {
        g_main_context_release(ctx);
        return true;
    }
    GPollFD fds[4];
    gint timeout = -1;
    gint n_fds = g_main_context_query(ctx, max_prio, &timeout, fds, 4);
    g_main_context_release(ctx);
    return (timeout >= 0) || (n_fds > 1);
}

void gi_bridge_main_context_invoke(GiBridgeSourceFn cb, void* userdata, GiBridgeDestroyFn destroy_cb) {
    if (!cb) {
        if (destroy_cb && userdata) destroy_cb(userdata);
        return;
    }
    BridgeSourceData* sd = g_new0(BridgeSourceData, 1);
    sd->cb = cb;
    sd->userdata = userdata;
    sd->destroy_cb = destroy_cb;
    g_main_context_invoke_full(NULL, G_PRIORITY_DEFAULT, bridge_source_trampoline, sd, bridge_source_destroy);
}

/* ---------------- GIO D-Bus Introspection Struct Field Accessors ---------------- */

static size_t count_null_terminated(void* const* arr) {
    if (!arr) return 0;
    size_t n = 0;
    while (arr[n] != NULL) n++;
    return n;
}

size_t gi_bridge_dbus_node_info_n_interfaces(void* node_info) {
    if (!node_info) return 0;
    return count_null_terminated((void* const*)((GDBusNodeInfo*)node_info)->interfaces);
}

void* gi_bridge_dbus_node_info_get_interface(void* node_info, size_t idx) {
    if (!node_info) return NULL;
    GDBusInterfaceInfo** arr = ((GDBusNodeInfo*)node_info)->interfaces;
    if (!arr) return NULL;
    for (size_t i = 0; arr[i] != NULL; ++i) {
        if (i == idx) return g_dbus_interface_info_ref(arr[i]);
    }
    return NULL;
}

const char* gi_bridge_dbus_iface_info_get_name(void* iface_info) {
    return iface_info ? ((GDBusInterfaceInfo*)iface_info)->name : NULL;
}

size_t gi_bridge_dbus_iface_info_n_methods(void* iface_info) {
    if (!iface_info) return 0;
    return count_null_terminated((void* const*)((GDBusInterfaceInfo*)iface_info)->methods);
}

void* gi_bridge_dbus_iface_info_get_method(void* iface_info, size_t idx) {
    if (!iface_info) return NULL;
    GDBusMethodInfo** arr = ((GDBusInterfaceInfo*)iface_info)->methods;
    if (!arr) return NULL;
    for (size_t i = 0; arr[i] != NULL; ++i) {
        if (i == idx) return g_dbus_method_info_ref(arr[i]);
    }
    return NULL;
}

size_t gi_bridge_dbus_iface_info_n_signals(void* iface_info) {
    if (!iface_info) return 0;
    return count_null_terminated((void* const*)((GDBusInterfaceInfo*)iface_info)->signals);
}

void* gi_bridge_dbus_iface_info_get_signal(void* iface_info, size_t idx) {
    if (!iface_info) return NULL;
    GDBusSignalInfo** arr = ((GDBusInterfaceInfo*)iface_info)->signals;
    if (!arr) return NULL;
    for (size_t i = 0; arr[i] != NULL; ++i) {
        if (i == idx) return g_dbus_signal_info_ref(arr[i]);
    }
    return NULL;
}

size_t gi_bridge_dbus_iface_info_n_properties(void* iface_info) {
    if (!iface_info) return 0;
    return count_null_terminated((void* const*)((GDBusInterfaceInfo*)iface_info)->properties);
}

void* gi_bridge_dbus_iface_info_get_property(void* iface_info, size_t idx) {
    if (!iface_info) return NULL;
    GDBusPropertyInfo** arr = ((GDBusInterfaceInfo*)iface_info)->properties;
    if (!arr) return NULL;
    for (size_t i = 0; arr[i] != NULL; ++i) {
        if (i == idx) return g_dbus_property_info_ref(arr[i]);
    }
    return NULL;
}

const char* gi_bridge_dbus_method_info_get_name(void* method_info) {
    return method_info ? ((GDBusMethodInfo*)method_info)->name : NULL;
}

size_t gi_bridge_dbus_method_info_n_in_args(void* method_info) {
    if (!method_info) return 0;
    return count_null_terminated((void* const*)((GDBusMethodInfo*)method_info)->in_args);
}

void* gi_bridge_dbus_method_info_get_in_arg(void* method_info, size_t idx) {
    if (!method_info) return NULL;
    GDBusArgInfo** arr = ((GDBusMethodInfo*)method_info)->in_args;
    if (!arr) return NULL;
    for (size_t i = 0; arr[i] != NULL; ++i) {
        if (i == idx) return g_dbus_arg_info_ref(arr[i]);
    }
    return NULL;
}

size_t gi_bridge_dbus_method_info_n_out_args(void* method_info) {
    if (!method_info) return 0;
    return count_null_terminated((void* const*)((GDBusMethodInfo*)method_info)->out_args);
}

void* gi_bridge_dbus_method_info_get_out_arg(void* method_info, size_t idx) {
    if (!method_info) return NULL;
    GDBusArgInfo** arr = ((GDBusMethodInfo*)method_info)->out_args;
    if (!arr) return NULL;
    for (size_t i = 0; arr[i] != NULL; ++i) {
        if (i == idx) return g_dbus_arg_info_ref(arr[i]);
    }
    return NULL;
}

const char* gi_bridge_dbus_signal_info_get_name(void* signal_info) {
    return signal_info ? ((GDBusSignalInfo*)signal_info)->name : NULL;
}

size_t gi_bridge_dbus_signal_info_n_args(void* signal_info) {
    if (!signal_info) return 0;
    return count_null_terminated((void* const*)((GDBusSignalInfo*)signal_info)->args);
}

void* gi_bridge_dbus_signal_info_get_arg(void* signal_info, size_t idx) {
    if (!signal_info) return NULL;
    GDBusArgInfo** arr = ((GDBusSignalInfo*)signal_info)->args;
    if (!arr) return NULL;
    for (size_t i = 0; arr[i] != NULL; ++i) {
        if (i == idx) return g_dbus_arg_info_ref(arr[i]);
    }
    return NULL;
}

const char* gi_bridge_dbus_prop_info_get_name(void* prop_info) {
    return prop_info ? ((GDBusPropertyInfo*)prop_info)->name : NULL;
}

const char* gi_bridge_dbus_prop_info_get_signature(void* prop_info) {
    return prop_info ? ((GDBusPropertyInfo*)prop_info)->signature : NULL;
}

uint32_t gi_bridge_dbus_prop_info_get_flags(void* prop_info) {
    return prop_info ? (uint32_t)((GDBusPropertyInfo*)prop_info)->flags : 0;
}

const char* gi_bridge_dbus_arg_info_get_name(void* arg_info) {
    return arg_info ? ((GDBusArgInfo*)arg_info)->name : NULL;
}

const char* gi_bridge_dbus_arg_info_get_signature(void* arg_info) {
    return arg_info ? ((GDBusArgInfo*)arg_info)->signature : NULL;
}

/* ---------------- GIO D-Bus Exported Object (GDBusInterfaceSkeleton subclass) ---------------- */

typedef struct _GjsV8DBusImpl {
    GDBusInterfaceSkeleton parent;
    GDBusInterfaceVTable vtable;
    GDBusInterfaceInfo* iface_info;
    GHashTable* outstanding_props;
    guint idle_id;
} GjsV8DBusImpl;

typedef struct _GjsV8DBusImplClass {
    GDBusInterfaceSkeletonClass parent_class;
} GjsV8DBusImplClass;

enum {
    DBUS_IMPL_PROP_0,
    DBUS_IMPL_PROP_G_INTERFACE_INFO,
};

enum {
    DBUS_IMPL_SIG_HANDLE_METHOD,
    DBUS_IMPL_SIG_HANDLE_PROP_GET,
    DBUS_IMPL_SIG_HANDLE_PROP_SET,
    DBUS_IMPL_SIG_LAST,
};

static guint dbus_impl_signals[DBUS_IMPL_SIG_LAST];

G_DEFINE_TYPE(GjsV8DBusImpl, gjs_v8_dbus_impl, G_TYPE_DBUS_INTERFACE_SKELETON)

static void dbus_impl_unref_variant0(gpointer p) {
    if (p) g_variant_unref((GVariant*)p);
}

static gboolean dbus_impl_check_iface(GjsV8DBusImpl* self,
                                      GDBusConnection* conn,
                                      const char* object_path,
                                      const char* iface_name,
                                      GError** error) {
    if (!g_dbus_interface_skeleton_has_connection(G_DBUS_INTERFACE_SKELETON(self), conn)) {
        g_set_error_literal(error, G_DBUS_ERROR, G_DBUS_ERROR_DISCONNECTED, "Wrong connection");
        return FALSE;
    }
    const char* exp_path = g_dbus_interface_skeleton_get_object_path(G_DBUS_INTERFACE_SKELETON(self));
    if (!exp_path || strcmp(object_path, exp_path) != 0) {
        g_set_error(error, G_DBUS_ERROR, G_DBUS_ERROR_UNKNOWN_OBJECT,
                    "Wrong object path %s", object_path ? object_path : "(null)");
        return FALSE;
    }
    if (!self->iface_info || strcmp(iface_name, self->iface_info->name) != 0) {
        g_set_error(error, G_DBUS_ERROR, G_DBUS_ERROR_UNKNOWN_INTERFACE,
                    "Unknown interface %s", iface_name ? iface_name : "(null)");
        return FALSE;
    }
    return TRUE;
}

static void dbus_impl_method_call(GDBusConnection* conn,
                                  const gchar* sender,
                                  const gchar* object_path,
                                  const gchar* interface_name,
                                  const gchar* method_name,
                                  GVariant* parameters,
                                  GDBusMethodInvocation* invocation,
                                  gpointer user_data) {
    (void)sender;
    GjsV8DBusImpl* self = (GjsV8DBusImpl*)user_data;
    GError* error = NULL;
    if (!dbus_impl_check_iface(self, conn, object_path, interface_name, &error)) {
        g_dbus_method_invocation_take_error(invocation, error);
        return;
    }
    if (!g_dbus_interface_info_lookup_method(self->iface_info, method_name)) {
        g_dbus_method_invocation_return_error(
            invocation, G_DBUS_ERROR, G_DBUS_ERROR_UNKNOWN_METHOD,
            "Unknown method %s on %s", method_name, interface_name);
        return;
    }
    g_signal_emit(self, dbus_impl_signals[DBUS_IMPL_SIG_HANDLE_METHOD], 0,
                  method_name, parameters, invocation);
    g_object_unref(invocation);
}

static GVariant* dbus_impl_property_get(GDBusConnection* conn,
                                        const gchar* sender,
                                        const gchar* object_path,
                                        const gchar* interface_name,
                                        const gchar* property_name,
                                        GError** error,
                                        gpointer user_data) {
    (void)sender;
    GjsV8DBusImpl* self = (GjsV8DBusImpl*)user_data;
    if (!dbus_impl_check_iface(self, conn, object_path, interface_name, error)) {
        return NULL;
    }
    if (!g_dbus_interface_info_lookup_property(self->iface_info, property_name)) {
        g_set_error(error, G_DBUS_ERROR, G_DBUS_ERROR_UNKNOWN_PROPERTY,
                    "Unknown property %s on %s", property_name, interface_name);
        return NULL;
    }
    GVariant* val = NULL;
    g_signal_emit(self, dbus_impl_signals[DBUS_IMPL_SIG_HANDLE_PROP_GET], 0,
                  property_name, &val);
    if (!val) {
        g_set_error(error, g_quark_from_static_string("gjs-error-domain"), 0,
                    "Property retrieval failed");
    }
    return val;
}

static gboolean dbus_impl_property_set(GDBusConnection* conn,
                                       const gchar* sender,
                                       const gchar* object_path,
                                       const gchar* interface_name,
                                       const gchar* property_name,
                                       GVariant* value,
                                       GError** error,
                                       gpointer user_data) {
    (void)sender;
    GjsV8DBusImpl* self = (GjsV8DBusImpl*)user_data;
    if (!dbus_impl_check_iface(self, conn, object_path, interface_name, error)) {
        return FALSE;
    }
    if (!g_dbus_interface_info_lookup_property(self->iface_info, property_name)) {
        g_set_error(error, G_DBUS_ERROR, G_DBUS_ERROR_UNKNOWN_PROPERTY,
                    "Unknown property %s on %s", property_name, interface_name);
        return FALSE;
    }
    g_signal_emit(self, dbus_impl_signals[DBUS_IMPL_SIG_HANDLE_PROP_SET], 0,
                  property_name, value);
    return TRUE;
}

static GDBusInterfaceInfo* dbus_impl_get_info(GDBusInterfaceSkeleton* skeleton) {
    return ((GjsV8DBusImpl*)skeleton)->iface_info;
}

static GDBusInterfaceVTable* dbus_impl_get_vtable(GDBusInterfaceSkeleton* skeleton) {
    return &((GjsV8DBusImpl*)skeleton)->vtable;
}

static GVariant* dbus_impl_get_properties(GDBusInterfaceSkeleton* skeleton) {
    GjsV8DBusImpl* self = (GjsV8DBusImpl*)skeleton;
    GVariantBuilder builder;
    g_variant_builder_init(&builder, G_VARIANT_TYPE_VARDICT);
    if (self->iface_info && self->iface_info->properties) {
        for (GDBusPropertyInfo** p = self->iface_info->properties; *p; ++p) {
            GDBusPropertyInfo* prop = *p;
            GVariant* cached = g_hash_table_lookup(self->outstanding_props, prop->name);
            if (cached) {
                g_variant_builder_add(&builder, "{sv}", prop->name, cached);
                continue;
            }
            GVariant* val = NULL;
            g_signal_emit(self, dbus_impl_signals[DBUS_IMPL_SIG_HANDLE_PROP_GET], 0,
                          prop->name, &val);
            if (val) {
                g_variant_builder_add(&builder, "{sv}", prop->name, val);
                g_variant_unref(val);
            }
        }
    }
    return g_variant_builder_end(&builder);
}

static void dbus_impl_flush(GDBusInterfaceSkeleton* skeleton) {
    GjsV8DBusImpl* self = (GjsV8DBusImpl*)skeleton;
    if (g_hash_table_size(self->outstanding_props) == 0) {
        g_clear_handle_id(&self->idle_id, g_source_remove);
        return;
    }
    GVariantBuilder changed;
    GVariantBuilder invalidated;
    g_variant_builder_init(&changed, G_VARIANT_TYPE_VARDICT);
    g_variant_builder_init(&invalidated, G_VARIANT_TYPE_STRING_ARRAY);

    GHashTableIter iter;
    gpointer k = NULL, v = NULL;
    g_hash_table_iter_init(&iter, self->outstanding_props);
    while (g_hash_table_iter_next(&iter, &k, &v)) {
        if (v) {
            g_variant_builder_add(&changed, "{sv}", (const char*)k, (GVariant*)v);
        } else {
            g_variant_builder_add(&invalidated, "s", (const char*)k);
        }
    }

    GList* conns = g_dbus_interface_skeleton_get_connections(skeleton);
    const char* object_path = g_dbus_interface_skeleton_get_object_path(skeleton);
    GVariant* props_var = g_variant_new("(s@a{sv}@as)",
                                        self->iface_info ? self->iface_info->name : "",
                                        g_variant_builder_end(&changed),
                                        g_variant_builder_end(&invalidated));
    g_variant_ref_sink(props_var);
    for (GList* l = conns; l; l = l->next) {
        if (object_path) {
            g_dbus_connection_emit_signal(G_DBUS_CONNECTION(l->data),
                                          NULL,
                                          object_path,
                                          "org.freedesktop.DBus.Properties",
                                          "PropertiesChanged",
                                          props_var,
                                          NULL);
        }
        g_object_unref(l->data);
    }
    g_variant_unref(props_var);
    g_list_free(conns);
    g_hash_table_remove_all(self->outstanding_props);
    g_clear_handle_id(&self->idle_id, g_source_remove);
}

static gboolean dbus_impl_flush_idle(gpointer ud) {
    GjsV8DBusImpl* self = (GjsV8DBusImpl*)ud;
    self->idle_id = 0;
    g_dbus_interface_skeleton_flush(G_DBUS_INTERFACE_SKELETON(self));
    return G_SOURCE_REMOVE;
}

static void gjs_v8_dbus_impl_set_property(GObject* obj, guint prop_id,
                                          const GValue* val, GParamSpec* pspec) {
    GjsV8DBusImpl* self = (GjsV8DBusImpl*)obj;
    if (prop_id == DBUS_IMPL_PROP_G_INTERFACE_INFO) {
        if (self->iface_info) g_dbus_interface_info_unref(self->iface_info);
        self->iface_info = (GDBusInterfaceInfo*)g_value_dup_boxed(val);
    } else {
        G_OBJECT_WARN_INVALID_PROPERTY_ID(obj, prop_id, pspec);
    }
}

static void gjs_v8_dbus_impl_dispose(GObject* obj) {
    GjsV8DBusImpl* self = (GjsV8DBusImpl*)obj;
    g_clear_handle_id(&self->idle_id, g_source_remove);
    G_OBJECT_CLASS(gjs_v8_dbus_impl_parent_class)->dispose(obj);
}

static void gjs_v8_dbus_impl_finalize(GObject* obj) {
    GjsV8DBusImpl* self = (GjsV8DBusImpl*)obj;
    if (self->iface_info) {
        g_dbus_interface_info_unref(self->iface_info);
        self->iface_info = NULL;
    }
    if (self->outstanding_props) {
        g_hash_table_destroy(self->outstanding_props);
        self->outstanding_props = NULL;
    }
    G_OBJECT_CLASS(gjs_v8_dbus_impl_parent_class)->finalize(obj);
}

static void gjs_v8_dbus_impl_init(GjsV8DBusImpl* self) {
    self->vtable.method_call = dbus_impl_method_call;
    self->vtable.get_property = dbus_impl_property_get;
    self->vtable.set_property = dbus_impl_property_set;
    self->outstanding_props = g_hash_table_new_full(g_str_hash, g_str_equal,
                                                    g_free, dbus_impl_unref_variant0);
}

static void gjs_v8_dbus_impl_class_init(GjsV8DBusImplClass* klass) {
    GObjectClass* gobj_class = G_OBJECT_CLASS(klass);
    GDBusInterfaceSkeletonClass* skel_class = G_DBUS_INTERFACE_SKELETON_CLASS(klass);

    gobj_class->set_property = gjs_v8_dbus_impl_set_property;
    gobj_class->dispose = gjs_v8_dbus_impl_dispose;
    gobj_class->finalize = gjs_v8_dbus_impl_finalize;

    skel_class->get_info = dbus_impl_get_info;
    skel_class->get_vtable = dbus_impl_get_vtable;
    skel_class->get_properties = dbus_impl_get_properties;
    skel_class->flush = dbus_impl_flush;

    g_object_class_install_property(
        gobj_class,
        DBUS_IMPL_PROP_G_INTERFACE_INFO,
        g_param_spec_boxed("g-interface-info",
                           "Interface Info",
                           "A GDBusInterfaceInfo representing the exported interface",
                           G_TYPE_DBUS_INTERFACE_INFO,
                           G_PARAM_WRITABLE | G_PARAM_CONSTRUCT_ONLY));

    dbus_impl_signals[DBUS_IMPL_SIG_HANDLE_METHOD] = g_signal_new(
        "handle-method-call",
        G_TYPE_FROM_CLASS(klass),
        G_SIGNAL_RUN_LAST,
        0, NULL, NULL, NULL,
        G_TYPE_NONE,
        3,
        G_TYPE_STRING,
        G_TYPE_VARIANT,
        G_TYPE_DBUS_METHOD_INVOCATION);

    dbus_impl_signals[DBUS_IMPL_SIG_HANDLE_PROP_GET] = g_signal_new(
        "handle-property-get",
        G_TYPE_FROM_CLASS(klass),
        G_SIGNAL_RUN_LAST,
        0, NULL, NULL, NULL,
        G_TYPE_VARIANT,
        1,
        G_TYPE_STRING);

    dbus_impl_signals[DBUS_IMPL_SIG_HANDLE_PROP_SET] = g_signal_new(
        "handle-property-set",
        G_TYPE_FROM_CLASS(klass),
        G_SIGNAL_RUN_LAST,
        0, NULL, NULL, NULL,
        G_TYPE_NONE,
        2,
        G_TYPE_STRING,
        G_TYPE_VARIANT);
}

uint64_t gi_bridge_dbus_impl_get_type(void) {
    return (uint64_t)gjs_v8_dbus_impl_get_type();
}

void* gi_bridge_dbus_impl_new(void* iface_info) {
    if (!iface_info) return NULL;
    return g_object_new(gjs_v8_dbus_impl_get_type(),
                        "g-interface-info", iface_info,
                        NULL);
}

void gi_bridge_dbus_impl_emit_signal(void* impl_ptr, const char* signal_name, void* parameters_variant) {
    if (!impl_ptr || !signal_name) return;
    GDBusInterfaceSkeleton* skel = G_DBUS_INTERFACE_SKELETON(impl_ptr);
    GjsV8DBusImpl* self = (GjsV8DBusImpl*)impl_ptr;
    const char* object_path = g_dbus_interface_skeleton_get_object_path(skel);
    if (!object_path || !self->iface_info) return;
    GList* conns = g_dbus_interface_skeleton_get_connections(skel);
    for (GList* l = conns; l; l = l->next) {
        g_dbus_connection_emit_signal(G_DBUS_CONNECTION(l->data),
                                      NULL,
                                      object_path,
                                      self->iface_info->name,
                                      signal_name,
                                      (GVariant*)parameters_variant,
                                      NULL);
        g_object_unref(l->data);
    }
    g_list_free(conns);
}

void gi_bridge_dbus_impl_emit_property_changed(void* impl_ptr, const char* prop_name, void* new_value_variant) {
    if (!impl_ptr || !prop_name) return;
    GjsV8DBusImpl* self = (GjsV8DBusImpl*)impl_ptr;
    GVariant* val = new_value_variant ? g_variant_ref_sink((GVariant*)new_value_variant) : NULL;
    g_hash_table_replace(self->outstanding_props, g_strdup(prop_name), val);
    if (self->idle_id == 0) {
        self->idle_id = g_idle_add(dbus_impl_flush_idle, self);
    }
}

/* ---------------- GLib Structured Logging & Gjs Warning Emission ---------------- */

static bool g_log_writer_hook_installed = false;
static bool g_log_writer_cleared = true;
static GiBridgeLogWriterFn g_log_writer_cb = NULL;
static void* g_log_writer_ud = NULL;
static GiBridgeDestroyFn g_log_writer_destroy = NULL;
static GThread* g_log_writer_thread = NULL;

static GLogWriterOutput bridge_log_writer_trampoline(GLogLevelFlags log_level,
                                                     const GLogField* fields,
                                                     gsize n_fields,
                                                     gpointer user_data) {
    (void)user_data;
    if (g_log_writer_cleared || !g_log_writer_cb || g_thread_self() != g_log_writer_thread) {
        return g_log_writer_default(log_level, fields, n_fields, NULL);
    }

    GiBridgeLogField stack_fields[32];
    GiBridgeLogField* bfields = (n_fields <= 32)
        ? stack_fields
        : g_new0(GiBridgeLogField, n_fields);

    for (gsize i = 0; i < n_fields; ++i) {
        bfields[i].key = fields[i].key;
        if (fields[i].length < 0) {
            const char* s = (const char*)fields[i].value;
            bfields[i].data = (const uint8_t*)s;
            bfields[i].len = s ? strlen(s) : 0;
            bfields[i].is_string = true;
        } else if (fields[i].length > 0) {
            bfields[i].data = (const uint8_t*)fields[i].value;
            bfields[i].len = (size_t)fields[i].length;
            bfields[i].is_string = false;
        } else {
            bfields[i].data = NULL;
            bfields[i].len = 0;
            bfields[i].is_string = false;
        }
    }

    int32_t out = g_log_writer_cb(g_log_writer_ud, (uint32_t)log_level, bfields, (size_t)n_fields);
    if (bfields != stack_fields) {
        g_free(bfields);
    }

    if ((GLogWriterOutput)out == G_LOG_WRITER_UNHANDLED) {
        return g_log_writer_default(log_level, fields, n_fields, NULL);
    }
    return (GLogWriterOutput)out;
}

void gi_bridge_log_structured(uint32_t log_level,
                              const GiBridgeLogField* fields,
                              size_t n_fields) {
    if (!fields || n_fields == 0) {
        g_log_structured_array((GLogLevelFlags)log_level, NULL, 0);
        return;
    }
    GLogField stack_arr[32];
    GLogField* gfields = (n_fields <= 32) ? stack_arr : g_new0(GLogField, n_fields);
    for (size_t i = 0; i < n_fields; ++i) {
        gfields[i].key = fields[i].key;
        gfields[i].value = fields[i].data;
        gfields[i].length = fields[i].is_string ? -1 : (gssize)fields[i].len;
    }
    g_log_structured_array((GLogLevelFlags)log_level, gfields, (gsize)n_fields);
    if (gfields != stack_arr) {
        g_free(gfields);
    }
}

void gi_bridge_log_set_writer_func(GiBridgeLogWriterFn cb,
                                   void* userdata,
                                   GiBridgeDestroyFn destroy_cb) {
    if (g_log_writer_destroy && g_log_writer_ud) {
        GiBridgeDestroyFn old_destroy = g_log_writer_destroy;
        void* old_ud = g_log_writer_ud;
        g_log_writer_destroy = NULL;
        g_log_writer_ud = NULL;
        g_log_writer_cb = NULL;
        old_destroy(old_ud);
    }
    g_log_writer_cb = cb;
    g_log_writer_ud = userdata;
    g_log_writer_destroy = destroy_cb;
    g_log_writer_thread = g_thread_self();
    g_log_writer_cleared = (cb == NULL);
    if (!g_log_writer_hook_installed) {
        g_log_writer_hook_installed = true;
        g_log_set_writer_func(bridge_log_writer_trampoline, NULL, NULL);
    }
}

void gi_bridge_log_set_writer_default(void) {
    g_log_writer_cleared = true;
    g_log_writer_cb = NULL;
    if (g_log_writer_destroy && g_log_writer_ud) {
        GiBridgeDestroyFn old_destroy = g_log_writer_destroy;
        void* old_ud = g_log_writer_ud;
        g_log_writer_destroy = NULL;
        g_log_writer_ud = NULL;
        old_destroy(old_ud);
    }
    g_log_writer_thread = g_thread_self();
}

void gi_bridge_emit_gjs_warning(const char* msg) {
    g_log("Gjs", G_LOG_LEVEL_WARNING, "%s", msg ? msg : "");
}

void gi_bridge_emit_gjs_message(const char* msg) {
    g_log("Gjs", G_LOG_LEVEL_MESSAGE, "%s", msg ? msg : "");
}

bool gi_bridge_resources_lookup_utf8(const char* resource_path,
                                     char** out_utf8,
                                     size_t* out_len,
                                     char** out_err) {
    if (!resource_path || !out_utf8) {
        set_err(out_err, "invalid resource_path");
        return false;
    }
    *out_utf8 = NULL;
    if (out_len) *out_len = 0;

    GError* gerr = NULL;
    GBytes* bytes = g_resources_lookup_data(resource_path, G_RESOURCE_LOOKUP_FLAGS_NONE, &gerr);
    if (!bytes) {
        set_err(out_err, gerr ? gerr->message : "GResource lookup failed");
        if (gerr) g_error_free(gerr);
        return false;
    }
    gsize sz = 0;
    const void* data = g_bytes_get_data(bytes, &sz);
    char* buf = (char*)g_malloc(sz + 1);
    if (sz > 0 && data) {
        memcpy(buf, data, sz);
    }
    buf[sz] = '\0';
    g_bytes_unref(bytes);

    *out_utf8 = buf;
    if (out_len) *out_len = (size_t)sz;
    return true;
}

void gi_bridge_log_gjs_warning(const char* msg) {
    if (!msg) return;
    g_log("Gjs", G_LOG_LEVEL_WARNING, "%s", msg);
}

void gi_bridge_log_gjs_critical(const char* msg) {
    if (!msg) return;
    g_log("Gjs", G_LOG_LEVEL_CRITICAL, "%s", msg);
}

uint64_t gi_bridge_gtype_match_info(void) {
    return (uint64_t)G_TYPE_MATCH_INFO;
}

bool gi_bridge_regex_match(void* regex, const char* str, uint32_t match_opts, void** out_mi) {
    if (out_mi) *out_mi = NULL;
    if (!regex || !str) return false;
    GMatchInfo* mi = NULL;
    gboolean matched = g_regex_match((const GRegex*)regex, str, (GRegexMatchFlags)match_opts, &mi);
    if (out_mi) *out_mi = (void*)mi;
    return matched != FALSE;
}

bool gi_bridge_regex_match_full(void* regex, const char* str, int64_t str_len,
                                int32_t start_pos, uint32_t match_opts,
                                void** out_mi, char** out_err) {
    if (out_mi) *out_mi = NULL;
    if (!regex || !str) return false;
    GMatchInfo* mi = NULL;
    GError* gerr = NULL;
    gboolean matched = g_regex_match_full((const GRegex*)regex, str, (gssize)str_len,
                                          (gint)start_pos, (GRegexMatchFlags)match_opts, &mi, &gerr);
    if (gerr) {
        if (out_err) *out_err = g_strdup(gerr->message);
        g_error_free(gerr);
        if (mi) g_match_info_unref(mi);
        return false;
    }
    if (out_mi) *out_mi = (void*)mi;
    return matched != FALSE;
}

bool gi_bridge_regex_match_all(void* regex, const char* str, uint32_t match_opts, void** out_mi) {
    if (out_mi) *out_mi = NULL;
    if (!regex || !str) return false;
    GMatchInfo* mi = NULL;
    gboolean matched = g_regex_match_all((const GRegex*)regex, str, (GRegexMatchFlags)match_opts, &mi);
    if (out_mi) *out_mi = (void*)mi;
    return matched != FALSE;
}

bool gi_bridge_regex_match_all_full(void* regex, const char* str, int64_t str_len,
                                    int32_t start_pos, uint32_t match_opts,
                                    void** out_mi, char** out_err) {
    if (out_mi) *out_mi = NULL;
    if (!regex || !str) return false;
    GMatchInfo* mi = NULL;
    GError* gerr = NULL;
    gboolean matched = g_regex_match_all_full((const GRegex*)regex, str, (gssize)str_len,
                                              (gint)start_pos, (GRegexMatchFlags)match_opts, &mi, &gerr);
    if (gerr) {
        if (out_err) *out_err = g_strdup(gerr->message);
        g_error_free(gerr);
        if (mi) g_match_info_unref(mi);
        return false;
    }
    if (out_mi) *out_mi = (void*)mi;
    return matched != FALSE;
}

size_t gi_bridge_interface_prerequisites(uint64_t iface_gtype, uint64_t** out_prereqs) {
    if (out_prereqs) *out_prereqs = NULL;
    if (!G_TYPE_IS_INTERFACE((GType)iface_gtype)) return 0;
    guint n = 0;
    GType* prereqs = g_type_interface_prerequisites((GType)iface_gtype, &n);
    if (!prereqs || n == 0) {
        g_free(prereqs);
        return 0;
    }
    uint64_t* arr = g_new(uint64_t, n);
    for (guint i = 0; i < n; ++i) {
        arr[i] = (uint64_t)prereqs[i];
    }
    g_free(prereqs);
    if (out_prereqs) *out_prereqs = arr;
    return (size_t)n;
}

bool gi_bridge_find_error_domain(uint32_t domain_quark, char** out_ns, char** out_name) {
    if (out_ns) *out_ns = NULL;
    if (out_name) *out_name = NULL;
    const char* qstr = g_quark_to_string((GQuark)domain_quark);
    if (!qstr || !qstr[0]) return false;
    GIRepository* repo = get_repo();
    size_t n_ns = 0;
    char** namespaces = gi_repository_get_loaded_namespaces(repo, &n_ns);
    if (!namespaces) return false;
    bool found = false;
    for (size_t ni = 0; ni < n_ns && !found; ++ni) {
        const char* ns = namespaces[ni];
        unsigned int n_infos = gi_repository_get_n_infos(repo, ns);
        for (unsigned int i = 0; i < n_infos; ++i) {
            GIBaseInfo* info = gi_repository_get_info(repo, ns, i);
            if (!info) continue;
            if (GI_IS_ENUM_INFO(info)) {
                const char* ed = gi_enum_info_get_error_domain(GI_ENUM_INFO(info));
                if (ed && strcmp(ed, qstr) == 0) {
                    if (out_ns) *out_ns = g_strdup(ns);
                    if (out_name) *out_name = g_strdup(gi_base_info_get_name(info));
                    found = true;
                    gi_base_info_unref(info);
                    break;
                }
            }
            gi_base_info_unref(info);
        }
    }
    g_strfreev(namespaces);
    return found;
}

void gi_bridge_gobject_add_weak_notify(void* gobj, GiBridgeWeakFn notify_cb, void* userdata) {
    if (!gobj || !G_IS_OBJECT(gobj) || !notify_cb) return;
    g_object_weak_ref(G_OBJECT(gobj), (GWeakNotify)notify_cb, userdata);
}

void gi_bridge_gobject_remove_weak_notify(void* gobj, GiBridgeWeakFn notify_cb, void* userdata) {
    if (!gobj || !G_IS_OBJECT(gobj) || !notify_cb) return;
    g_object_weak_unref(G_OBJECT(gobj), (GWeakNotify)notify_cb, userdata);
}

static GQuark wrapper_finalize_quark(void) {
    static GQuark q = 0;
    if (!q) q = g_quark_from_static_string("gjs-v8-wrapper-finalize");
    return q;
}

typedef struct {
    GiBridgeDestroyFn cb;
    void* userdata;
} BridgeFinalizeEntry;

static void bridge_finalize_list_destroy(gpointer data) {
    GPtrArray* arr = (GPtrArray*)data;
    if (!arr) return;
    for (guint i = 0; i < arr->len; ++i) {
        BridgeFinalizeEntry* e = (BridgeFinalizeEntry*)g_ptr_array_index(arr, i);
        if (e && e->cb) {
            e->cb(e->userdata);
        }
        g_free(e);
    }
    g_ptr_array_free(arr, TRUE);
}

static GMutex g_finalize_list_mutex;

void gi_bridge_gobject_set_finalize_notify(void* gobj, GiBridgeDestroyFn notify_cb, void* userdata) {
    if (!gobj || !G_IS_OBJECT(gobj) || !notify_cb) return;
    GQuark q = wrapper_finalize_quark();
    g_mutex_lock(&g_finalize_list_mutex);
    GPtrArray* arr = (GPtrArray*)g_object_get_qdata(G_OBJECT(gobj), q);
    if (!arr) {
        arr = g_ptr_array_new();
        g_object_set_qdata_full(G_OBJECT(gobj), q, arr, bridge_finalize_list_destroy);
    }
    BridgeFinalizeEntry* e = g_new0(BridgeFinalizeEntry, 1);
    e->cb = notify_cb;
    e->userdata = userdata;
    g_ptr_array_add(arr, e);
    g_mutex_unlock(&g_finalize_list_mutex);
}

void gi_bridge_gobject_clear_finalize_notify(void* gobj, void* userdata) {
    if (!gobj || !G_IS_OBJECT(gobj)) return;
    GQuark q = wrapper_finalize_quark();
    g_mutex_lock(&g_finalize_list_mutex);
    GPtrArray* arr = (GPtrArray*)g_object_get_qdata(G_OBJECT(gobj), q);
    if (arr) {
        for (guint i = 0; i < arr->len; ++i) {
            BridgeFinalizeEntry* e = (BridgeFinalizeEntry*)g_ptr_array_index(arr, i);
            if (e && e->userdata == userdata) {
                g_free(e);
                g_ptr_array_remove_index_fast(arr, i);
                break;
            }
        }
        if (arr->len == 0) {
            g_object_steal_qdata(G_OBJECT(gobj), q);
            g_ptr_array_free(arr, TRUE);
        }
    }
    g_mutex_unlock(&g_finalize_list_mutex);
}

uint64_t gi_bridge_gtype_jsobject(void) {
    static GType gt = 0;
    if (!gt) {
        gt = g_pointer_type_register_static("JSObject");
    }
    return (uint64_t)gt;
}

void* gi_bridge_pspec_new_string(const char* name, const char* nick, const char* blurb, const char* def_val, uint32_t flags) {
    if (!name || !name[0]) return NULL;
    GParamSpec* ps = g_param_spec_string(name, nick ? nick : name, blurb ? blurb : "", def_val, (GParamFlags)flags);
    return ps ? g_param_spec_ref_sink(ps) : NULL;
}

void* gi_bridge_pspec_new_boolean(const char* name, const char* nick, const char* blurb, bool def_val, uint32_t flags) {
    if (!name || !name[0]) return NULL;
    GParamSpec* ps = g_param_spec_boolean(name, nick ? nick : name, blurb ? blurb : "", def_val ? TRUE : FALSE, (GParamFlags)flags);
    return ps ? g_param_spec_ref_sink(ps) : NULL;
}

bool gi_bridge_find_exact_gtype_info(uint64_t gtype, char** out_ns, char** out_name) {
    GType gt = (GType)gtype;
    if (gt == G_TYPE_INVALID || gt == 0) return false;
    GIBaseInfo* info = gi_repository_find_by_gtype(get_repo(), gt);
    if (!info) return false;
    if (out_ns) *out_ns = g_strdup(gi_base_info_get_namespace(info));
    if (out_name) *out_name = g_strdup(gi_base_info_get_name(info));
    gi_base_info_unref(info);
    return true;
}

static GQuark gjs_disposed_flag_quark(void) {
    static GQuark q = 0;
    if (!q) q = g_quark_from_static_string("gjs-v8-disposed-flag");
    return q;
}

void gi_bridge_gobject_mark_disposed(void* gobj) {
    if (!gobj || !G_IS_OBJECT(gobj)) return;
    g_object_set_qdata(G_OBJECT(gobj), gjs_disposed_flag_quark(), GINT_TO_POINTER(1));
}

bool gi_bridge_gobject_is_disposed(void* gobj) {
    if (!gobj || !G_IS_OBJECT(gobj)) return false;
    return g_object_get_qdata(G_OBJECT(gobj), gjs_disposed_flag_quark()) != NULL;
}

char* gi_bridge_gdk_atom_name(void* atom_ptr) {
    if (!atom_ptr) return NULL;
    typedef char* (*GdkAtomNameFn)(void*);
    static GdkAtomNameFn fn = NULL;
    static bool resolved = false;
    if (!resolved) {
        fn = (GdkAtomNameFn)dlsym(RTLD_DEFAULT, "gdk_atom_name");
        resolved = true;
    }
    if (!fn) return NULL;
    return fn(atom_ptr);
}

void gi_bridge_gobject_add_weak_pointer(void* obj, void** weak_slot) {
    if (!obj || !weak_slot || !G_IS_OBJECT(obj)) return;
    *weak_slot = obj;
    g_object_add_weak_pointer(G_OBJECT(obj), weak_slot);
}

typedef struct {
    GiBridgeMainContextInvokeCb cb;
    void* userdata;
    GiBridgeDestroyFn destroy_cb;
} GiBridgeMainContextInvokeData;

static gboolean gi_bridge_main_context_invoke_trampoline(gpointer data) {
    GiBridgeMainContextInvokeData* d = (GiBridgeMainContextInvokeData*)data;
    if (d && d->cb) {
        d->cb(d->userdata);
    }
    return G_SOURCE_REMOVE;
}

static void gi_bridge_main_context_invoke_destroy(gpointer data) {
    GiBridgeMainContextInvokeData* d = (GiBridgeMainContextInvokeData*)data;
    if (!d) return;
    if (d->destroy_cb) {
        d->destroy_cb(d->userdata);
    }
    g_free(d);
}

void gi_bridge_main_context_invoke_full(GiBridgeMainContextInvokeCb cb,
                                        void* userdata,
                                        GiBridgeDestroyFn destroy_cb) {
    if (!cb) {
        if (destroy_cb) destroy_cb(userdata);
        return;
    }
    GiBridgeMainContextInvokeData* d =
        (GiBridgeMainContextInvokeData*)g_malloc(sizeof(GiBridgeMainContextInvokeData));
    d->cb = cb;
    d->userdata = userdata;
    d->destroy_cb = destroy_cb;
    g_main_context_invoke_full(NULL, G_PRIORITY_HIGH,
                               gi_bridge_main_context_invoke_trampoline,
                               d, gi_bridge_main_context_invoke_destroy);
}
