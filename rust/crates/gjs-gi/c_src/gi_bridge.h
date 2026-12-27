#ifndef GJS_GI_BRIDGE_H
#define GJS_GI_BRIDGE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef enum GiBridgeValTag {
    GI_BVAL_VOID = 0,
    GI_BVAL_BOOL = 1,
    GI_BVAL_INT64 = 2,
    GI_BVAL_UINT64 = 3,
    GI_BVAL_DOUBLE = 4,
    GI_BVAL_STRING = 5,
    GI_BVAL_GOBJECT = 6,
    GI_BVAL_BOXED = 7,
    GI_BVAL_POINTER = 8,
    GI_BVAL_GTYPE = 9,
    GI_BVAL_NULL = 10,
    GI_BVAL_STRV = 11,
    GI_BVAL_BYTES = 12,
    GI_BVAL_ASYNC_CB = 13,
    GI_BVAL_LIST = 14,
    GI_BVAL_HASH = 15,
    GI_BVAL_CALLBACK = 16,
    GI_BVAL_PSPEC = 17,
    GI_BVAL_GERROR = 18
} GiBridgeValTag;

typedef struct GiBridgeVal {
    GiBridgeValTag tag;
    int64_t i64_val;
    uint64_t u64_val;
    double f64_val;
    void* ptr_val;
    char* str_val;
    size_t len;
    uint64_t gtype_val;
    bool owned;
} GiBridgeVal;

typedef enum GiBridgeInfoKind {
    GI_BINFO_UNKNOWN = 0,
    GI_BINFO_CONSTANT = 1,
    GI_BINFO_ENUM = 2,
    GI_BINFO_FLAGS = 3,
    GI_BINFO_FUNCTION = 4,
    GI_BINFO_STRUCT = 5,
    GI_BINFO_OBJECT = 6,
    GI_BINFO_INTERFACE = 7,
    GI_BINFO_UNION = 8
} GiBridgeInfoKind;

typedef struct GiBridgeInfoMeta {
    char* name;
    GiBridgeInfoKind kind;
    uint64_t gtype;
    bool is_constructor;
    bool is_method;
} GiBridgeInfoMeta;

typedef struct GiBridgePropDef {
    const char* name;
    const char* nick;
    const char* blurb;
    uint64_t value_gtype;
    uint32_t flags;
    int64_t min_i64;
    int64_t max_i64;
    int64_t default_i64;
    double min_f64;
    double max_f64;
    double default_f64;
    bool default_bool;
    const char* default_str;
} GiBridgePropDef;

typedef struct GiBridgeSignalDef {
    const char* name;
    uint64_t return_gtype;
    const uint64_t* param_gtypes;
    uint32_t n_params;
    uint32_t flags;
    uint32_t accumulator;
    void* class_handler; /* GiBridgeSignalFn */
    void* class_userdata;
    void* class_destroy; /* GiBridgeDestroyFn */
} GiBridgeSignalDef;

typedef struct GiBridgeTemplateDef {
    const char* css_name;
    const char* template_resource;
    const uint8_t* template_bytes;
    size_t template_len;
    const char* const* children;
    size_t n_children;
    const char* const* internal_children;
    size_t n_internal_children;
} GiBridgeTemplateDef;

typedef struct GiCompiledFunc GiCompiledFunc;

typedef struct GiBridgeGError {
    uint32_t domain;
    int32_t code;
    char* message;
} GiBridgeGError;

typedef bool (*GiBridgeSourceFn)(void* userdata);
typedef void (*GiBridgeDestroyFn)(void* userdata);
typedef void (*GiBridgeToggleFn)(void* userdata, void* gobj, bool is_last_ref);
typedef bool (*GiBridgeVFuncFn)(void* userdata,
                                void* instance_ptr,
                                const GiBridgeVal* args,
                                size_t n_args,
                                GiBridgeVal* out_ret,
                                GiBridgeVal* out_vals,
                                size_t max_out,
                                size_t* out_count,
                                GiBridgeGError* out_gerr);
typedef struct GiBridgeVFuncDef {
    const char* name;
    GiBridgeVFuncFn cb;
    void* userdata;
    GiBridgeDestroyFn destroy_cb;
} GiBridgeVFuncDef;
typedef void (*GiBridgeVFuncVisitor)(const char* name, void* userdata);
typedef void (*GiBridgeSignalFn)(void* userdata,
                                 const GiBridgeVal* params,
                                 uint32_t n_params,
                                 GiBridgeVal* out_ret);
typedef void (*GiBridgeAsyncReadyFn)(void* userdata,
                                     void* source_obj,
                                     void* async_res);
typedef void (*GiBridgeBusNameFn)(void* userdata,
                                  void* connection,
                                  const char* name);
typedef int64_t (*GiBridgeFastI64Fn0)(void);
typedef void (*GiBridgeEnumVisitor)(const char* member_name, int64_t value, void* userdata);
typedef void (*GiBridgeMemberVisitor)(const char* name, bool is_method, bool is_ctor, void* userdata);
typedef void (*GiBridgePropVisitor)(const char* name, bool readable, bool writable, void* userdata);
typedef void (*GiBridgeFieldVisitor)(const char* name, bool readable, bool writable, void* userdata);

char* gi_bridge_strdup(const char* s);
char* gi_bridge_filename_from_uri(const char* uri, char** out_err);
void gi_bridge_free_str(char* s);
void gi_bridge_val_clear(GiBridgeVal* v);
void gi_bridge_gerror_clear(GiBridgeGError* err);
uint32_t gi_bridge_js_error_quark(void);
uint32_t gi_bridge_quark_from_string(const char* s);
const char* gi_bridge_quark_to_string(uint32_t q);
void* gi_bridge_gerror_new(uint32_t domain, int32_t code, const char* message);

/* Repository & Typelib loading */
bool gi_bridge_require(const char* ns, const char* version, char** out_err);
uint32_t gi_bridge_get_n_infos(const char* ns);
bool gi_bridge_get_info_meta(const char* ns, uint32_t idx, GiBridgeInfoMeta* out_meta);
bool gi_bridge_find_info_meta(const char* ns, const char* name, GiBridgeInfoMeta* out_meta);
void gi_bridge_free_info_meta(GiBridgeInfoMeta* meta);

/* Constants & Enums */
bool gi_bridge_read_constant(const char* ns, const char* name, GiBridgeVal* out_val);
bool gi_bridge_enum_values(const char* ns, const char* name, GiBridgeEnumVisitor cb, void* userdata);
void gi_bridge_enum_list_methods(const char* ns, const char* enum_name,
                                 GiBridgeMemberVisitor cb, void* userdata);
uint64_t gi_bridge_get_owner_gtype(const char* ns, const char* owner_name);
void gi_bridge_object_list_fields(const char* ns, const char* obj_name,
                                  GiBridgeFieldVisitor cb, void* userdata);
bool gi_bridge_object_get_field(const char* ns, const char* obj_name,
                                void* instance_ptr, const char* field_name,
                                GiBridgeVal* out_val, char** out_err);
uint32_t gi_bridge_enum_error_quark(const char* ns, const char* name);

/* Precompiled GI Function Cache & Fast Invocation */
const GiCompiledFunc* gi_bridge_compile_function(const char* ns,
                                                 const char* owner_name,
                                                 const char* func_name);
bool gi_bridge_compiled_has_out_args(const GiCompiledFunc* cfn);
bool gi_bridge_compiled_has_async_cb(const GiCompiledFunc* cfn);
bool gi_bridge_compiled_has_callbacks(const GiCompiledFunc* cfn);
const char* gi_bridge_compiled_symbol(const GiCompiledFunc* cfn);
uint8_t gi_bridge_compiled_js_length(const GiCompiledFunc* cfn);
bool gi_bridge_compiled_arg_is_callback(const GiCompiledFunc* cfn, size_t js_arg_idx);
int32_t gi_bridge_compiled_arg_container_kind(const GiCompiledFunc* cfn, size_t js_arg_idx);
bool gi_bridge_compiled_throws(const GiCompiledFunc* cfn);
bool gi_bridge_invoke_compiled(const GiCompiledFunc* cfn,
                               void* instance_ptr,
                               const GiBridgeVal* in_vals,
                               size_t in_count,
                               GiBridgeVal* out_vals,
                               size_t max_out,
                               size_t* out_count,
                               GiBridgeVal* out_ret,
                               char** out_err);
bool gi_bridge_invoke_compiled_ex(const GiCompiledFunc* cfn,
                                  void* instance_ptr,
                                  const GiBridgeVal* in_vals,
                                  size_t in_count,
                                  GiBridgeVal* out_vals,
                                  size_t max_out,
                                  size_t* out_count,
                                  GiBridgeVal* out_ret,
                                  GiBridgeGError* out_gerr);

/* Function invocation by name (delegates to compiled cache) */
bool gi_bridge_invoke(const char* ns,
                      const char* owner_name, /* NULL for top-level namespace function */
                      const char* func_name,
                      void* instance_ptr,
                      const GiBridgeVal* in_vals,
                      size_t in_count,
                      GiBridgeVal* out_vals,
                      size_t max_out,
                      size_t* out_count,
                      GiBridgeVal* out_ret,
                      char** out_err);

/* Async Ready Callback & Generic GI Callback wrappers */
void* gi_bridge_make_async_cb(GiBridgeAsyncReadyFn cb,
                              void* userdata,
                              GiBridgeDestroyFn destroy_cb);
void gi_bridge_free_async_cb(void* async_cb);
void* gi_bridge_make_generic_cb(GiBridgeVFuncFn cb,
                                void* userdata,
                                GiBridgeDestroyFn destroy_cb);
void gi_bridge_free_generic_cb(void* cb_handle);

/* GIO D-Bus Name Ownership */
uint32_t gi_bridge_dbus_own_name(int32_t bus_type,
                                 const char* name,
                                 uint32_t flags,
                                 GiBridgeBusNameFn bus_acquired_cb,
                                 GiBridgeBusNameFn name_acquired_cb,
                                 GiBridgeBusNameFn name_lost_cb,
                                 void* userdata,
                                 GiBridgeDestroyFn destroy_cb);
uint32_t gi_bridge_dbus_own_name_on_connection(void* connection,
                                               const char* name,
                                               uint32_t flags,
                                               GiBridgeBusNameFn name_acquired_cb,
                                               GiBridgeBusNameFn name_lost_cb,
                                               void* userdata,
                                               GiBridgeDestroyFn destroy_cb);
void gi_bridge_dbus_unown_name(uint32_t owner_id);

/* ABI v3 Direct Fast-Path Helpers */
GiBridgeFastI64Fn0 gi_bridge_get_fast_i64_0_fn_ptr(const char* ns, const char* func_name);
void* gi_bridge_get_fast_void_method_0_fn_ptr(const char* ns,
                                              const char* owner_name,
                                              const char* func_name);
void gi_bridge_invoke_fast_void_method_0(void* native_ptr, void* fn_ptr);
void gi_bridge_gaction_activate_null(void* obj, void* unused);
uint64_t gi_bridge_pspec_value_type(void* pspec);
bool gi_bridge_gobject_get_bool_fast(void* obj, void* pspec);
void gi_bridge_gobject_set_bool_fast(void* obj, bool value, void* pspec);
int32_t gi_bridge_gobject_get_i32_fast(void* obj, void* pspec);
void gi_bridge_gobject_set_i32_fast(void* obj, int32_t value, void* pspec);
double gi_bridge_gobject_get_f64_fast(void* obj, void* pspec);
void gi_bridge_gobject_set_f64_fast(void* obj, double value, void* pspec);

/* Struct / Boxed */
uint64_t gi_bridge_struct_get_gtype(const char* ns, const char* struct_name);
void gi_bridge_struct_list_methods(const char* ns, const char* struct_name,
                                   GiBridgeMemberVisitor cb, void* userdata);
void gi_bridge_struct_list_fields(const char* ns, const char* struct_name,
                                  GiBridgeFieldVisitor cb, void* userdata);
bool gi_bridge_struct_get_field(const char* ns, const char* struct_name,
                                void* mem, const char* field_name,
                                GiBridgeVal* out_val, char** out_err);
bool gi_bridge_struct_set_field(const char* ns, const char* struct_name,
                                void* mem, const char* field_name,
                                const GiBridgeVal* val, char** out_err);
void* gi_bridge_struct_alloc_zero(const char* ns, const char* struct_name, uint64_t* out_gtype);
void* gi_bridge_struct_copy(const char* ns, const char* struct_name, const void* src, uint64_t* out_gtype);
bool gi_bridge_struct_field_is_embedded_struct(const char* ns, const char* struct_name, const char* field_name);
void* gi_bridge_boxed_copy(uint64_t gtype, void* ptr);
void gi_bridge_boxed_free(uint64_t gtype, void* ptr);

/* GObject.Value (GValue) full helpers */
void* gi_bridge_gvalue_new(void);
void gi_bridge_gvalue_init(void* gv, uint64_t gtype);
void gi_bridge_gvalue_init_from_instance(void* gv, void* instance);
uint64_t gi_bridge_gvalue_get_gtype(void* gv);
void gi_bridge_gvalue_reset(void* gv);
void gi_bridge_gvalue_unset(void* gv);
bool gi_bridge_gvalue_copy(void* src, void* dest, char** out_err);
bool gi_bridge_gvalue_set(void* gv, const GiBridgeVal* val, char** out_err);
bool gi_bridge_gvalue_get(void* gv, GiBridgeVal* out_val, char** out_err);

/* GObject metadata, construction, refcount, properties, signals */
uint64_t gi_bridge_object_get_gtype(const char* ns, const char* obj_name);
bool gi_bridge_object_get_parent(const char* ns, const char* obj_name,
                                 char** out_parent_ns, char** out_parent_name,
                                 uint64_t* out_parent_gtype);
void gi_bridge_object_list_methods(const char* ns, const char* obj_name,
                                   GiBridgeMemberVisitor cb, void* userdata);
void gi_bridge_object_list_vfuncs(const char* ns, const char* obj_name,
                                  GiBridgeVFuncVisitor cb, void* userdata);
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
                            GiBridgeGError* out_gerr);
void gi_bridge_object_list_properties(uint64_t gtype, GiBridgePropVisitor cb, void* userdata);
bool gi_bridge_find_gtype_info(uint64_t gtype, char** out_ns, char** out_name);
bool gi_bridge_find_exact_gtype_info(uint64_t gtype, char** out_ns, char** out_name);
void gi_bridge_gobject_mark_disposed(void* gobj);
bool gi_bridge_gobject_is_disposed(void* gobj);
char* gi_bridge_gdk_atom_name(void* atom_ptr);

void* gi_bridge_gobject_new(uint64_t gtype,
                            const char* const* prop_names,
                            const GiBridgeVal* prop_vals,
                            size_t n_props,
                            char** out_err);
void gi_bridge_gobject_ref(void* obj);
void gi_bridge_gobject_ref_sink(void* obj);
void gi_bridge_gobject_unref(void* obj);
void gi_bridge_gobject_add_weak_pointer(void* obj, void** weak_slot);
void* gi_bridge_gobject_attach_toggle_ref(void* obj,
                                          bool take_existing_ref,
                                          GiBridgeToggleFn cb,
                                          void* userdata);
void gi_bridge_gobject_detach_toggle_ref(void* obj, void* toggle_handle);
uint32_t gi_bridge_gobject_ref_count(void* obj);
uint64_t gi_bridge_gobject_get_type(void* obj);
const char* gi_bridge_gtype_name(uint64_t gtype);
uint64_t gi_bridge_gtype_from_name(const char* name);
bool gi_bridge_gtype_is_a(uint64_t gtype, uint64_t is_a);

/* Standard fundamental & common GTypes */
uint64_t gi_bridge_gtype_invalid(void);
uint64_t gi_bridge_gtype_none(void);
uint64_t gi_bridge_gtype_interface(void);
uint64_t gi_bridge_gtype_char(void);
uint64_t gi_bridge_gtype_uchar(void);
uint64_t gi_bridge_gtype_boolean(void);
uint64_t gi_bridge_gtype_int(void);
uint64_t gi_bridge_gtype_uint(void);
uint64_t gi_bridge_gtype_long(void);
uint64_t gi_bridge_gtype_ulong(void);
uint64_t gi_bridge_gtype_int64(void);
uint64_t gi_bridge_gtype_uint64(void);
uint64_t gi_bridge_gtype_enum(void);
uint64_t gi_bridge_gtype_flags(void);
uint64_t gi_bridge_gtype_float(void);
uint64_t gi_bridge_gtype_double(void);
uint64_t gi_bridge_gtype_string(void);
uint64_t gi_bridge_gtype_pointer(void);
uint64_t gi_bridge_gtype_boxed(void);
uint64_t gi_bridge_gtype_param(void);
uint64_t gi_bridge_gtype_object(void);
uint64_t gi_bridge_gtype_gtype(void);
uint64_t gi_bridge_gtype_variant(void);
uint64_t gi_bridge_gtype_bytes(void);
uint64_t gi_bridge_gtype_value(void);
uint64_t gi_bridge_gtype_strv(void);

/* GParamSpec inspection helpers */
void* gi_bridge_gobject_find_raw_pspec(uint64_t gtype, const char* prop_name);
bool gi_bridge_gobject_prop_accessors(uint64_t gtype,
                                      const char* prop_name,
                                      char** out_getter,
                                      char** out_setter);
size_t gi_bridge_gobject_list_raw_pspecs(uint64_t gtype, void*** out_pspecs);
void gi_bridge_free_ptr_array(void* ptr);
void gi_bridge_pspec_ref(void* pspec);
void gi_bridge_pspec_unref(void* pspec);
void* gi_bridge_pspec_new_string(const char* name, const char* nick, const char* blurb, const char* def_val, uint32_t flags);
void* gi_bridge_pspec_new_boolean(const char* name, const char* nick, const char* blurb, bool def_val, uint32_t flags);
const char* gi_bridge_pspec_get_name(void* pspec);
const char* gi_bridge_pspec_get_nick(void* pspec);
const char* gi_bridge_pspec_get_blurb(void* pspec);
uint32_t gi_bridge_pspec_get_flags(void* pspec);
uint64_t gi_bridge_pspec_get_value_type(void* pspec);
uint64_t gi_bridge_pspec_get_owner_type(void* pspec);
bool gi_bridge_pspec_get_default_value(void* pspec, GiBridgeVal* out_val);

/* GValue property helpers (for GObject.Object.prototype.get_property / set_property with GValue) */
bool gi_bridge_gobject_get_property_gvalue(void* obj, const char* prop_name,
                                           void* gvalue_ptr, char** out_err);
bool gi_bridge_gobject_set_property_gvalue(void* obj, const char* prop_name,
                                           void* gvalue_ptr, char** out_err);

/* Fast direct GParamSpec property accessors + name-based fallback */
void* gi_bridge_gobject_find_pspec(uint64_t gtype, const char* kebab_name);
bool gi_bridge_gobject_get_property_pspec(void* obj, void* pspec,
                                          GiBridgeVal* out_val, char** out_err);
bool gi_bridge_gobject_set_property_pspec(void* obj, void* pspec,
                                          const GiBridgeVal* val, char** out_err);
bool gi_bridge_gobject_get_property(void* obj, const char* prop_name,
                                    GiBridgeVal* out_val, char** out_err);
bool gi_bridge_gobject_set_property(void* obj, const char* prop_name,
                                    const GiBridgeVal* val, char** out_err);
void gi_bridge_gobject_notify(void* obj, const char* prop_name);

uint64_t gi_bridge_signal_connect(void* obj, const char* detailed_signal,
                                  bool after, GiBridgeSignalFn cb,
                                  void* userdata, GiBridgeDestroyFn destroy_cb,
                                  char** out_err);
void gi_bridge_signal_disconnect(void* obj, uint64_t handler_id);
void gi_bridge_signal_block(void* obj, uint64_t handler_id);
void gi_bridge_signal_unblock(void* obj, uint64_t handler_id);
bool gi_bridge_signal_handler_is_connected(void* obj, uint64_t handler_id);
bool gi_bridge_signal_emit(void* obj, const char* detailed_signal,
                           const GiBridgeVal* args, size_t n_args,
                           GiBridgeVal* out_ret, char** out_err);

/* Dynamic GObject Subclassing (GObject.registerClass) */
uint64_t gi_bridge_register_gtype(const char* type_name,
                                  uint64_t parent_gtype,
                                  const GiBridgePropDef* props,
                                  size_t n_props,
                                  const GiBridgeSignalDef* signals,
                                  size_t n_signals,
                                  const uint64_t* iface_gtypes,
                                  size_t n_ifaces,
                                  char** out_err);
uint64_t gi_bridge_register_gtype_ex(const char* type_name,
                                     uint64_t parent_gtype,
                                     const GiBridgePropDef* props,
                                     size_t n_props,
                                     const GiBridgeSignalDef* signals,
                                     size_t n_signals,
                                     const uint64_t* iface_gtypes,
                                     size_t n_ifaces,
                                     const GiBridgeTemplateDef* tmpl,
                                     char** out_err);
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
                                         char** out_err);
typedef bool (*GiBridgeBindTransformFn)(void* userdata,
                                        void* binding,
                                        const GiBridgeVal* from_val,
                                        GiBridgeVal* out_to_val);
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
                                   GiBridgeDestroyFn from_destroy);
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
                                       GiBridgeDestroyFn from_destroy);
bool gi_bridge_gtype_is_vfunc_static(uint64_t parent_gtype,
                                     const uint64_t* iface_gtypes,
                                     size_t n_ifaces,
                                     const char* vfunc_name,
                                     bool* out_exists,
                                     bool* out_is_static);
uint64_t gi_bridge_register_ginterface(const char* type_name,
                                       const uint64_t* req_gtypes,
                                       size_t n_reqs,
                                       const GiBridgePropDef* props,
                                       size_t n_props,
                                       const GiBridgeSignalDef* signals,
                                       size_t n_signals,
                                       char** out_err);

/* GTK 4 Widget Template & ClosureExpression helpers (resolved dynamically via dlsym) */
void* gi_bridge_widget_get_template_child(void* widget, uint64_t widget_gtype, const char* child_name);
void* gi_bridge_gtk_closure_expression_new(uint64_t value_gtype,
                                           GiBridgeSignalFn cb,
                                           void* userdata,
                                           GiBridgeDestroyFn destroy_cb,
                                           void* const* params,
                                           size_t n_params);
void gi_bridge_gtk_expression_unref(void* expr);

/* GLib.Variant helpers */
void* gi_bridge_variant_new_basic(char type_char, const GiBridgeVal* val, char** out_err);
void* gi_bridge_variant_new_strv(const char* const* items, size_t n_items);
void* gi_bridge_variant_new_array(const char* elem_sig, void* const* children,
                                  size_t n_children, char** out_err);
void* gi_bridge_variant_new_tuple(void* const* children, size_t n_children);
void* gi_bridge_variant_new_dict_entry(void* key_var, void* val_var);
void* gi_bridge_variant_new_maybe(const char* child_sig, void* child_or_null, char** out_err);
const char* gi_bridge_variant_get_type_string(void* variant);
char gi_bridge_variant_classify(void* variant);
bool gi_bridge_variant_equal(void* a, void* b);
bool gi_bridge_variant_get_basic(void* variant, GiBridgeVal* out_val);
void* gi_bridge_variant_get_variant(void* variant);
void* gi_bridge_variant_get_maybe(void* variant);
size_t gi_bridge_variant_n_children(void* variant);
void* gi_bridge_variant_get_child_value(void* variant, size_t idx);
bool gi_bridge_variant_is_dict_array(void* variant);

/* GLib.Bytes helpers */
void* gi_bridge_bytes_new(const uint8_t* data, size_t len);
size_t gi_bridge_bytes_get_size(void* bytes);
const uint8_t* gi_bridge_bytes_get_data(void* bytes, size_t* out_len);

/* GLib MainLoop / Timers / Idle */
uint32_t gi_bridge_timeout_add(int32_t priority, uint32_t interval_ms,
                               GiBridgeSourceFn cb, void* userdata,
                               GiBridgeDestroyFn destroy_cb);
uint32_t gi_bridge_timeout_add_seconds(int32_t priority, uint32_t interval_sec,
                                       GiBridgeSourceFn cb, void* userdata,
                                       GiBridgeDestroyFn destroy_cb);
uint32_t gi_bridge_idle_add(int32_t priority, GiBridgeSourceFn cb,
                            void* userdata, GiBridgeDestroyFn destroy_cb);
bool gi_bridge_source_set_closure(void* source, GiBridgeSourceFn cb,
                                  void* userdata, GiBridgeDestroyFn destroy_cb);
bool gi_bridge_source_remove(uint32_t source_id);
bool gi_bridge_main_context_iteration(bool may_block);
bool gi_bridge_main_context_iteration_ctx(void* main_ctx, bool may_block);
bool gi_bridge_main_context_has_blocking_work(void* main_ctx);
void gi_bridge_main_context_invoke(GiBridgeSourceFn cb, void* userdata, GiBridgeDestroyFn destroy_cb);
void gi_bridge_log_gjs_warning(const char* msg);
void gi_bridge_log_gjs_critical(const char* msg);

/* GLib.Regex match helpers (preserving caller-owned UTF-8 buffer lifetime for GMatchInfo) */
uint64_t gi_bridge_gtype_match_info(void);
bool gi_bridge_regex_match(void* regex, const char* str, uint32_t match_opts, void** out_mi);
bool gi_bridge_regex_match_full(void* regex, const char* str, int64_t str_len,
                                int32_t start_pos, uint32_t match_opts,
                                void** out_mi, char** out_err);
bool gi_bridge_regex_match_all(void* regex, const char* str, uint32_t match_opts, void** out_mi);
bool gi_bridge_regex_match_all_full(void* regex, const char* str, int64_t str_len,
                                    int32_t start_pos, uint32_t match_opts,
                                    void** out_mi, char** out_err);

/* Interface prerequisites query */
size_t gi_bridge_interface_prerequisites(uint64_t iface_gtype, uint64_t** out_prereqs);

/* Error domain quark -> (namespace, enum_name) lookup across loaded GI namespaces */
bool gi_bridge_find_error_domain(uint32_t domain_quark, char** out_ns, char** out_name);

/* Step 3: GObject weak-ref disposal notify, JSObject GType, GClosure & signal query */
typedef void (*GiBridgeWeakFn)(void* userdata, void* gobj);
void gi_bridge_gobject_add_weak_notify(void* gobj, GiBridgeWeakFn notify_cb, void* userdata);
void gi_bridge_gobject_remove_weak_notify(void* gobj, GiBridgeWeakFn notify_cb, void* userdata);
void gi_bridge_gobject_set_finalize_notify(void* gobj, GiBridgeDestroyFn notify_cb, void* userdata);
void gi_bridge_gobject_clear_finalize_notify(void* gobj, void* userdata);
uint64_t gi_bridge_gtype_jsobject(void);
void* gi_bridge_closure_new(GiBridgeSignalFn cb, void* userdata, GiBridgeDestroyFn destroy_cb);
bool gi_bridge_compiled_arg_is_closure(const GiCompiledFunc* cfn, size_t js_arg_idx);
bool gi_bridge_signal_query_types(void* obj, const char* detailed_signal,
                                  uint64_t* out_param_types, size_t max_params,
                                  size_t* out_n_params, uint64_t* out_return_type);

/* Dynamic GObject JS property getter/setter hooks */
typedef bool (*GiBridgeDynPropGetFn)(void* gobj, const char* prop_name,
                                     GiBridgeVal* out_val, bool* out_handled);
typedef bool (*GiBridgeDynPropSetFn)(void* gobj, const char* prop_name,
                                     const GiBridgeVal* val, bool* out_handled);
void gi_bridge_set_dyn_prop_hooks(GiBridgeDynPropGetFn get_fn, GiBridgeDynPropSetFn set_fn);

/* GIO D-Bus Introspection struct field accessors */
size_t gi_bridge_dbus_node_info_n_interfaces(void* node_info);
void* gi_bridge_dbus_node_info_get_interface(void* node_info, size_t idx);
const char* gi_bridge_dbus_iface_info_get_name(void* iface_info);
size_t gi_bridge_dbus_iface_info_n_methods(void* iface_info);
void* gi_bridge_dbus_iface_info_get_method(void* iface_info, size_t idx);
size_t gi_bridge_dbus_iface_info_n_signals(void* iface_info);
void* gi_bridge_dbus_iface_info_get_signal(void* iface_info, size_t idx);
size_t gi_bridge_dbus_iface_info_n_properties(void* iface_info);
void* gi_bridge_dbus_iface_info_get_property(void* iface_info, size_t idx);
const char* gi_bridge_dbus_method_info_get_name(void* method_info);
size_t gi_bridge_dbus_method_info_n_in_args(void* method_info);
void* gi_bridge_dbus_method_info_get_in_arg(void* method_info, size_t idx);
size_t gi_bridge_dbus_method_info_n_out_args(void* method_info);
void* gi_bridge_dbus_method_info_get_out_arg(void* method_info, size_t idx);
const char* gi_bridge_dbus_signal_info_get_name(void* signal_info);
size_t gi_bridge_dbus_signal_info_n_args(void* signal_info);
void* gi_bridge_dbus_signal_info_get_arg(void* signal_info, size_t idx);
const char* gi_bridge_dbus_prop_info_get_name(void* prop_info);
const char* gi_bridge_dbus_prop_info_get_signature(void* prop_info);
uint32_t gi_bridge_dbus_prop_info_get_flags(void* prop_info);
const char* gi_bridge_dbus_arg_info_get_name(void* arg_info);
const char* gi_bridge_dbus_arg_info_get_signature(void* arg_info);

/* GIO D-Bus Exported Object (GDBusInterfaceSkeleton subclass) */
uint64_t gi_bridge_dbus_impl_get_type(void);
void* gi_bridge_dbus_impl_new(void* iface_info);
void gi_bridge_dbus_impl_emit_signal(void* impl, const char* signal_name, void* parameters_variant);
void gi_bridge_dbus_impl_emit_property_changed(void* impl, const char* prop_name, void* new_value_variant);

/* GLib Structured Logging & Gjs warning emission */
typedef struct GiBridgeLogField {
    const char* key;
    const uint8_t* data;
    size_t len;
    bool is_string;
} GiBridgeLogField;

typedef int32_t (*GiBridgeLogWriterFn)(void* userdata,
                                       uint32_t log_level,
                                       const GiBridgeLogField* fields,
                                       size_t n_fields);

void gi_bridge_log_structured(uint32_t log_level,
                              const GiBridgeLogField* fields,
                              size_t n_fields);
void gi_bridge_log_set_writer_func(GiBridgeLogWriterFn cb,
                                   void* userdata,
                                   GiBridgeDestroyFn destroy_cb);
void gi_bridge_log_set_writer_default(void);
void gi_bridge_emit_gjs_warning(const char* msg);
void gi_bridge_emit_gjs_message(const char* msg);

/* GResource lookup for resource:/// ES module resolution */
bool gi_bridge_resources_lookup_utf8(const char* resource_path,
                                     char** out_utf8,
                                     size_t* out_len,
                                     char** out_err);

/* Thread-safe high-priority GLib default GMainContext wakeup (e.g. live CDP attach). */
typedef void (*GiBridgeMainContextInvokeCb)(void* userdata);
void gi_bridge_main_context_invoke_full(GiBridgeMainContextInvokeCb cb,
                                        void* userdata,
                                        GiBridgeDestroyFn destroy_cb);

#ifdef __cplusplus
}
#endif

#endif /* GJS_GI_BRIDGE_H */
