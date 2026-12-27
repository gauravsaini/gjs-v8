#define _GNU_SOURCE
#include "gi_bridge.h"

#include <ctype.h>
#include <dlfcn.h>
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
        } else if (v->tag == GI_BVAL_BOXED && v->ptr_val) {
            GType gt = (GType)v->gtype_val;
            if (gt == G_TYPE_VARIANT) {
                g_variant_unref((GVariant*)v->ptr_val);
            } else if (gt != G_TYPE_INVALID && gt != G_TYPE_NONE && g_type_is_a(gt, G_TYPE_BOXED)) {
                g_boxed_free(gt, v->ptr_val);
            }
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

typedef enum GiIfaceKind {
    GI_IFACE_NONE = 0,
    GI_IFACE_ENUM = 1,
    GI_IFACE_OBJECT = 2,
    GI_IFACE_STRUCT = 3,
    GI_IFACE_VARIANT = 4,
    GI_IFACE_CALLBACK = 5,
    GI_IFACE_OTHER = 6
} GiIfaceKind;

typedef struct GiCompiledArg {
    GIDirection dir;
    GITypeTag tag;
    GITransfer transfer;
    GiIfaceKind iface_kind;
    GType iface_gtype;
    char* iface_full_name;
    GITypeTag elem_tag;
    int8_t len_arg_idx;
    int8_t closure_arg_idx;
    int8_t destroy_arg_idx;
    bool is_len_arg;
    bool is_closure_arg;
    bool is_destroy_arg;
    bool is_async_ready_cb;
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
    bool has_out_args;
    bool has_async_cb;
    bool has_len_args;
    uint8_t n_args;
    uint8_t n_in_gi;
    uint8_t n_out_gi;
    GiCompiledArg args[32];
    GITypeTag ret_tag;
    GITransfer ret_transfer;
    GiIfaceKind ret_iface_kind;
    GType ret_iface_gtype;
    char* ret_iface_full_name;
    GITypeTag ret_elem_tag;
    int8_t ret_len_arg_idx;
};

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
    classify_type_info(rtype,
                       &cfn->ret_tag,
                       &cfn->ret_iface_kind,
                       &cfn->ret_iface_gtype,
                       &cfn->ret_iface_full_name,
                       &cfn->ret_elem_tag,
                       NULL);
    if (cfn->ret_tag == GI_TYPE_TAG_ARRAY) {
        unsigned int rlen_idx = 0;
        if (gi_type_info_get_array_length_index(rtype, &rlen_idx) && rlen_idx < raw_n_args) {
            cfn->ret_len_arg_idx = (int8_t)rlen_idx;
        }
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

        GIArgInfo* ainfo = gi_callable_info_get_arg(callable, i);
        ca->dir = gi_arg_info_get_direction(ainfo);
        ca->transfer = gi_arg_info_get_ownership_transfer(ainfo);
        GITypeInfo* tinfo = gi_arg_info_get_type_info(ainfo);

        classify_type_info(tinfo,
                           &ca->tag,
                           &ca->iface_kind,
                           &ca->iface_gtype,
                           &ca->iface_full_name,
                           &ca->elem_tag,
                           &ca->is_async_ready_cb);

        if (ca->tag == GI_TYPE_TAG_ARRAY) {
            unsigned int len_idx = 0;
            if (gi_type_info_get_array_length_index(tinfo, &len_idx) && len_idx < raw_n_args) {
                ca->len_arg_idx = (int8_t)len_idx;
                cfn->has_len_args = true;
            }
        }
        if (ca->is_async_ready_cb) {
            cfn->has_async_cb = true;
            unsigned int cidx = 0;
            if (gi_arg_info_get_closure_index(ainfo, &cidx) && cidx < raw_n_args) {
                ca->closure_arg_idx = (int8_t)cidx;
            }
            unsigned int didx = 0;
            if (gi_arg_info_get_destroy_index(ainfo, &didx) && didx < raw_n_args) {
                ca->destroy_arg_idx = (int8_t)didx;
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

    uint8_t n_in = cfn->is_method ? 1 : 0;
    uint8_t n_out = 0;
    for (unsigned int i = 0; i < raw_n_args; ++i) {
        GiCompiledArg* ca = &cfn->args[i];
        if (ca->dir == GI_DIRECTION_IN || ca->dir == GI_DIRECTION_INOUT) {
            ca->in_slot = (int8_t)(n_in++);
        }
        if (ca->dir == GI_DIRECTION_OUT || ca->dir == GI_DIRECTION_INOUT) {
            ca->out_slot = (int8_t)(n_out++);
            if (!ca->is_len_arg && !ca->is_closure_arg && !ca->is_destroy_arg) {
                cfn->has_out_args = true;
            }
        }
    }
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

static inline int64_t bval_as_i64(const GiBridgeVal* v) {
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

static inline uint64_t bval_as_u64(const GiBridgeVal* v) {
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
        case GI_TYPE_TAG_UNICHAR:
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
        case GI_TYPE_TAG_UTF8:
        case GI_TYPE_TAG_FILENAME:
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
        case GI_TYPE_TAG_INTERFACE:
            if (ikind == GI_IFACE_ENUM) {
                out->tag = GI_BVAL_INT64;
                out->i64_val = arg->v_int;
            } else if (ikind == GI_IFACE_OBJECT) {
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

bool gi_bridge_invoke_compiled(const GiCompiledFunc* cfn,
                               void* instance_ptr,
                               const GiBridgeVal* in_vals,
                               size_t in_count,
                               GiBridgeVal* out_vals,
                               size_t max_out,
                               size_t* out_count,
                               GiBridgeVal* out_ret,
                               char** out_err) {
    if (out_count) *out_count = 0;
    if (!cfn) {
        set_err(out_err, "compiled GI function is null");
        return false;
    }

    /* Ultra-fast zero-arg path (e.g. GLib.get_monotonic_time()) */
    if (cfn->n_in_gi == 0 && cfn->n_out_gi == 0) {
        if (cfn->has_invoker && !cfn->throws) {
            if (cfn->ret_tag == GI_TYPE_TAG_INT64) {
                int64_t r = ((int64_t (*)(void))cfn->invoker.native_address)();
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
                compiled_gi_arg_to_bval(&ret_arg,
                                        cfn->ret_tag,
                                        cfn->ret_transfer,
                                        cfn->ret_iface_kind,
                                        cfn->ret_iface_gtype,
                                        cfn->ret_iface_full_name,
                                        cfn->ret_elem_tag,
                                        0,
                                        out_ret);
            }
            return true;
        }
        GIArgument ret_arg;
        ret_arg.v_uint64 = 0;
        GError* gerr = NULL;
        gboolean ok = gi_function_info_invoke(cfn->fn, NULL, 0, NULL, 0, &ret_arg, &gerr);
        if (!ok) {
            set_err(out_err, gerr ? gerr->message : "gi_function_info_invoke failed");
            if (gerr) g_error_free(gerr);
            return false;
        }
        if (out_ret) {
            compiled_gi_arg_to_bval(&ret_arg,
                                    cfn->ret_tag,
                                    cfn->ret_transfer,
                                    cfn->ret_iface_kind,
                                    cfn->ret_iface_gtype,
                                    cfn->ret_iface_full_name,
                                    cfn->ret_elem_tag,
                                    0,
                                    out_ret);
        }
        return true;
    }

    /* Direct fast path for 0-arg or 1-ptr-arg non-throwing void methods
       (e.g. Gio.SimpleAction.activate(null), Gtk.Box.append(child), Gtk.Window.set_child(box)) */
    if (cfn->is_method && cfn->has_invoker && !cfn->throws &&
        !cfn->instance_transfer_full &&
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

    GIArgument in_gi[32];
    GIArgument out_gi[32];
    GIArgument out_storage[32];

    if (cfn->is_method) {
        if (cfn->instance_transfer_full && instance_ptr && G_IS_OBJECT(instance_ptr)) {
            g_object_ref(instance_ptr);
        }
        in_gi[0].v_pointer = instance_ptr;
    }

    void* pending_async_cbs[4];
    size_t n_pending_async = 0;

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
            } else {
                const GiBridgeVal* jv = (js_idx < in_count) ? &in_vals[js_idx++] : NULL;
                compiled_val_to_gi_arg(jv, ca, &in_gi[ca->in_slot]);
                if (ca->len_arg_idx >= 0 && jv) {
                    const GiCompiledArg* lca = &cfn->args[ca->len_arg_idx];
                    if (lca->in_slot >= 0 &&
                        (jv->tag == GI_BVAL_BYTES || jv->tag == GI_BVAL_STRING || jv->tag == GI_BVAL_STRV)) {
                        set_gi_len_arg(&in_gi[lca->in_slot], lca->tag, jv->len);
                    }
                }
            }
        }
        if (ca->out_slot >= 0) {
            out_storage[ca->out_slot].v_uint64 = 0;
            if (ca->dir == GI_DIRECTION_INOUT && ca->in_slot >= 0) {
                out_storage[ca->out_slot] = in_gi[ca->in_slot];
                in_gi[ca->in_slot].v_pointer = &out_storage[ca->out_slot];
            }
            out_gi[ca->out_slot].v_pointer = &out_storage[ca->out_slot];
        }
    }

    /* Re-apply closure pointers if closure arg appeared AFTER callback arg in loop (already set above,
       but re-apply if closure arg appeared after so loop's zeroing didn't overwrite it!) */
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

    /* Re-apply input array length args in case length arg appeared AFTER array arg */
    if (cfn->has_len_args) {
        js_idx = 0;
        for (uint8_t i = 0; i < cfn->n_args; ++i) {
            const GiCompiledArg* ca = &cfn->args[i];
            if (ca->in_slot >= 0 && !ca->is_len_arg && !ca->is_closure_arg && !ca->is_destroy_arg) {
                const GiBridgeVal* jv = (js_idx < in_count) ? &in_vals[js_idx++] : NULL;
                if (ca->len_arg_idx >= 0 && jv) {
                    const GiCompiledArg* lca = &cfn->args[ca->len_arg_idx];
                    if (lca->in_slot >= 0 &&
                        (jv->tag == GI_BVAL_BYTES || jv->tag == GI_BVAL_STRING || jv->tag == GI_BVAL_STRV)) {
                        set_gi_len_arg(&in_gi[lca->in_slot], lca->tag, jv->len);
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

    if (!ok) {
        set_err(out_err, gerr ? gerr->message : "gi_function_info_invoke failed");
        if (gerr) g_error_free(gerr);
        for (size_t k = 0; k < n_pending_async; ++k) {
            gi_bridge_free_async_cb(pending_async_cbs[k]);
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
        compiled_gi_arg_to_bval(&ret_arg,
                                cfn->ret_tag,
                                cfn->ret_transfer,
                                cfn->ret_iface_kind,
                                cfn->ret_iface_gtype,
                                cfn->ret_iface_full_name,
                                cfn->ret_elem_tag,
                                ret_arr_len,
                                out_ret);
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
                compiled_gi_arg_to_bval(&out_storage[ca->out_slot],
                                        ca->tag,
                                        ca->transfer,
                                        ca->iface_kind,
                                        ca->iface_gtype,
                                        ca->iface_full_name,
                                        ca->elem_tag,
                                        arr_len,
                                        &out_vals[written_out++]);
            }
        }
        if (out_count) *out_count = written_out;
    }

    return true;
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
    } else if (g_type_is_a(gt, G_TYPE_BOXED)) {
        g_boxed_free(gt, ptr);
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

void gi_bridge_object_list_properties(uint64_t gtype, GiBridgePropVisitor cb, void* userdata) {
    if (!cb || gtype == G_TYPE_INVALID || gtype == G_TYPE_NONE) return;
    if (!G_TYPE_IS_CLASSED((GType)gtype) || !g_type_is_a((GType)gtype, G_TYPE_OBJECT)) return;
    GObjectClass* klass = g_type_class_ref((GType)gtype);
    if (!klass) return;
    guint n_props = 0;
    GParamSpec** specs = g_object_class_list_properties(klass, &n_props);
    for (guint i = 0; i < n_props; ++i) {
        bool readable = (specs[i]->flags & G_PARAM_READABLE) != 0;
        bool writable = (specs[i]->flags & G_PARAM_WRITABLE) != 0 &&
                        (specs[i]->flags & G_PARAM_CONSTRUCT_ONLY) == 0;
        cb(specs[i]->name, readable, writable, userdata);
    }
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
    } else if (target_type == G_TYPE_POINTER) {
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

    if (!gv || !G_IS_VALUE(gv)) {
        return;
    }
    GType t = G_VALUE_TYPE(gv);
    switch (G_TYPE_FUNDAMENTAL(t)) {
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
        case G_TYPE_LONG:
            out->tag = GI_BVAL_INT64;
            out->i64_val = g_value_get_long(gv);
            return;
        case G_TYPE_ULONG:
            out->tag = GI_BVAL_UINT64;
            out->u64_val = g_value_get_ulong(gv);
            return;
        case G_TYPE_INT64:
            out->tag = GI_BVAL_INT64;
            out->i64_val = g_value_get_int64(gv);
            return;
        case G_TYPE_UINT64:
            out->tag = GI_BVAL_UINT64;
            out->u64_val = g_value_get_uint64(gv);
            return;
        case G_TYPE_FLOAT:
            out->tag = GI_BVAL_DOUBLE;
            out->f64_val = (double)g_value_get_float(gv);
            return;
        case G_TYPE_DOUBLE:
            out->tag = GI_BVAL_DOUBLE;
            out->f64_val = g_value_get_double(gv);
            return;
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
        case G_TYPE_OBJECT: {
            GObject* o = g_value_get_object(gv);
            if (!o) {
                out->tag = GI_BVAL_NULL;
            } else {
                out->tag = GI_BVAL_GOBJECT;
                out->ptr_val = borrowed ? (void*)o : (void*)g_object_ref(o);
                out->gtype_val = (uint64_t)G_OBJECT_TYPE(o);
                out->owned = !borrowed;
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
        char* msg = g_strdup_printf("Property '%s' is construct-only", cps->pspec->name);
        set_err(out_err, msg);
        g_free(msg);
        return false;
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
        /* Borrow directly from GValue for the duration of bc->cb (zero ref/strdup churn). */
        gvalue_to_bval_ex(&param_values[i], &params[i], true);
    }

    bool has_ret = (return_value != NULL && G_IS_VALUE(return_value));
    GiBridgeVal ret;
    if (has_ret) {
        ret.tag = GI_BVAL_VOID;
        ret.owned = false;
        ret.str_val = NULL;
        ret.ptr_val = NULL;
    }
    bc->cb(bc->userdata, params, n, has_ret ? &ret : NULL);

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
        GType ptype = csig->query.param_types[i] & ~G_SIGNAL_TYPE_STATIC_SCOPE;
        if (i < n_args) {
            if (!bval_to_gvalue(&args[i], ptype, &params[i + 1])) {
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

static void dyn_dispose_template(GObject* obj) {
    GType t = G_OBJECT_TYPE(obj);
    /* Walk up from concrete type to find our DynamicTypeData owning the template */
    for (GType cur = t; cur != G_TYPE_INVALID && cur != G_TYPE_OBJECT; cur = g_type_parent(cur)) {
        DynamicTypeData* data = g_hash_table_lookup(dyn_type_data_table(), (gpointer)cur);
        if (data && data->has_template) {
            GtkWidgetDisposeTemplateFn dispose_fn =
                (GtkWidgetDisposeTemplateFn)dlsym(RTLD_DEFAULT, "gtk_widget_dispose_template");
            if (dispose_fn) {
                dispose_fn(obj, cur);
            }
            if (data->parent_dispose) {
                data->parent_dispose(obj);
                return;
            }
            break;
        }
    }
    GObjectClass* parent_cls = g_type_class_peek_parent(G_OBJECT_GET_CLASS(obj));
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

        data->parent_dispose = obj_class->dispose;
        obj_class->dispose = dyn_dispose_template;
    }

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
                                  const uint64_t* iface_gtypes,
                                  size_t n_ifaces,
                                  char** out_err) {
    return gi_bridge_register_gtype_ex(type_name, parent_gtype, props, n_props,
                                       signals, n_signals, iface_gtypes, n_ifaces,
                                       NULL, out_err);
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

    GTypeInfo tinfo;
    memset(&tinfo, 0, sizeof(tinfo));
    tinfo.class_size = (guint16)q.class_size;
    tinfo.class_init = dyn_class_init;
    tinfo.class_data = data;
    tinfo.instance_size = (guint16)q.instance_size;
    if (data->has_template) {
        tinfo.instance_init = dyn_instance_init;
    }

    GType registered = g_type_register_static(parent, type_name, &tinfo, 0);
    if (registered == G_TYPE_INVALID) {
        set_err(out_err, "g_type_register_static failed");
        return G_TYPE_INVALID;
    }

    if (iface_gtypes && n_ifaces > 0) {
        GInterfaceInfo iface_info;
        memset(&iface_info, 0, sizeof(iface_info));
        for (size_t i = 0; i < n_ifaces; ++i) {
            GType igt = (GType)iface_gtypes[i];
            if (igt != G_TYPE_INVALID && G_TYPE_IS_INTERFACE(igt)) {
                g_type_add_interface_static(registered, igt, &iface_info);
            }
        }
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
            return true;
        case G_VARIANT_CLASS_UINT64:
            out_val->tag = GI_BVAL_UINT64;
            out_val->u64_val = g_variant_get_uint64(v);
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
