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
    GI_BVAL_BYTES = 12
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
} GiBridgeSignalDef;

typedef bool (*GiBridgeSourceFn)(void* userdata);
typedef void (*GiBridgeDestroyFn)(void* userdata);
typedef void (*GiBridgeSignalFn)(void* userdata,
                                 const GiBridgeVal* params,
                                 uint32_t n_params,
                                 GiBridgeVal* out_ret);
typedef void (*GiBridgeEnumVisitor)(const char* member_name, int64_t value, void* userdata);
typedef void (*GiBridgeMemberVisitor)(const char* name, bool is_method, bool is_ctor, void* userdata);
typedef void (*GiBridgePropVisitor)(const char* name, bool readable, bool writable, void* userdata);

void gi_bridge_free_str(char* s);
void gi_bridge_val_clear(GiBridgeVal* v);

/* Repository & Typelib loading */
bool gi_bridge_require(const char* ns, const char* version, char** out_err);
uint32_t gi_bridge_get_n_infos(const char* ns);
bool gi_bridge_get_info_meta(const char* ns, uint32_t idx, GiBridgeInfoMeta* out_meta);
bool gi_bridge_find_info_meta(const char* ns, const char* name, GiBridgeInfoMeta* out_meta);
void gi_bridge_free_info_meta(GiBridgeInfoMeta* meta);

/* Constants & Enums */
bool gi_bridge_read_constant(const char* ns, const char* name, GiBridgeVal* out_val);
bool gi_bridge_enum_values(const char* ns, const char* name, GiBridgeEnumVisitor cb, void* userdata);

/* Function invocation (namespace function, struct method/ctor, object method/ctor, interface method) */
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

/* Struct / Boxed */
uint64_t gi_bridge_struct_get_gtype(const char* ns, const char* struct_name);
void gi_bridge_struct_list_methods(const char* ns, const char* struct_name,
                                   GiBridgeMemberVisitor cb, void* userdata);
void* gi_bridge_boxed_copy(uint64_t gtype, void* ptr);
void gi_bridge_boxed_free(uint64_t gtype, void* ptr);

/* GObject metadata, construction, refcount, properties, signals */
uint64_t gi_bridge_object_get_gtype(const char* ns, const char* obj_name);
void gi_bridge_object_list_methods(const char* ns, const char* obj_name,
                                   GiBridgeMemberVisitor cb, void* userdata);
void gi_bridge_object_list_properties(uint64_t gtype, GiBridgePropVisitor cb, void* userdata);
bool gi_bridge_find_gtype_info(uint64_t gtype, char** out_ns, char** out_name);

void* gi_bridge_gobject_new(uint64_t gtype,
                            const char* const* prop_names,
                            const GiBridgeVal* prop_vals,
                            size_t n_props,
                            char** out_err);
void gi_bridge_gobject_ref(void* obj);
void gi_bridge_gobject_ref_sink(void* obj);
void gi_bridge_gobject_unref(void* obj);
uint32_t gi_bridge_gobject_ref_count(void* obj);
uint64_t gi_bridge_gobject_get_type(void* obj);
const char* gi_bridge_gtype_name(uint64_t gtype);
bool gi_bridge_gtype_is_a(uint64_t gtype, uint64_t is_a);

/* Standard fundamental GTypes */
uint64_t gi_bridge_gtype_none(void);
uint64_t gi_bridge_gtype_boolean(void);
uint64_t gi_bridge_gtype_int(void);
uint64_t gi_bridge_gtype_uint(void);
uint64_t gi_bridge_gtype_int64(void);
uint64_t gi_bridge_gtype_double(void);
uint64_t gi_bridge_gtype_string(void);
uint64_t gi_bridge_gtype_object(void);
uint64_t gi_bridge_gtype_variant(void);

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
                                  char** out_err);

/* GLib MainLoop / Timers / Idle */
uint32_t gi_bridge_timeout_add(int32_t priority, uint32_t interval_ms,
                               GiBridgeSourceFn cb, void* userdata,
                               GiBridgeDestroyFn destroy_cb);
uint32_t gi_bridge_timeout_add_seconds(int32_t priority, uint32_t interval_sec,
                                       GiBridgeSourceFn cb, void* userdata,
                                       GiBridgeDestroyFn destroy_cb);
uint32_t gi_bridge_idle_add(int32_t priority, GiBridgeSourceFn cb,
                            void* userdata, GiBridgeDestroyFn destroy_cb);
bool gi_bridge_source_remove(uint32_t source_id);
bool gi_bridge_main_context_iteration(bool may_block);

#ifdef __cplusplus
}
#endif

#endif /* GJS_GI_BRIDGE_H */
