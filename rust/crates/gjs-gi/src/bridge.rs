//! FFI declarations for `c_src/gi_bridge.h` + pure name-conversion and
//! GVariant signature parsing helpers.

use std::ffi::{c_void, CStr};
use std::os::raw::c_char;

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GiBridgeValTag {
    Void = 0,
    Bool = 1,
    Int64 = 2,
    Uint64 = 3,
    Double = 4,
    String = 5,
    GObject = 6,
    Boxed = 7,
    Pointer = 8,
    GType = 9,
    Null = 10,
    Strv = 11,
    Bytes = 12,
    AsyncCb = 13,
    List = 14,
    Hash = 15,
    Callback = 16,
    PSpec = 17,
    GError = 18,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct GiBridgeVal {
    pub tag: GiBridgeValTag,
    pub i64_val: i64,
    pub u64_val: u64,
    pub f64_val: f64,
    pub ptr_val: *mut c_void,
    pub str_val: *mut c_char,
    pub len: usize,
    pub gtype_val: u64,
    pub owned: bool,
}

impl Default for GiBridgeVal {
    #[inline]
    fn default() -> Self {
        Self {
            tag: GiBridgeValTag::Void,
            i64_val: 0,
            u64_val: 0,
            f64_val: 0.0,
            ptr_val: std::ptr::null_mut(),
            str_val: std::ptr::null_mut(),
            len: 0,
            gtype_val: 0,
            owned: false,
        }
    }
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GiBridgeInfoKind {
    Unknown = 0,
    Constant = 1,
    Enum = 2,
    Flags = 3,
    Function = 4,
    Struct = 5,
    Object = 6,
    Interface = 7,
    Union = 8,
}

#[repr(C)]
pub struct GiBridgeInfoMeta {
    pub name: *mut c_char,
    pub kind: GiBridgeInfoKind,
    pub gtype: u64,
    pub is_constructor: bool,
    pub is_method: bool,
}

#[repr(C)]
pub struct GiBridgePropDef {
    pub name: *const c_char,
    pub nick: *const c_char,
    pub blurb: *const c_char,
    pub value_gtype: u64,
    pub flags: u32,
    pub min_i64: i64,
    pub max_i64: i64,
    pub default_i64: i64,
    pub min_f64: f64,
    pub max_f64: f64,
    pub default_f64: f64,
    pub default_bool: bool,
    pub default_str: *const c_char,
}

#[repr(C)]
pub struct GiBridgeSignalDef {
    pub name: *const c_char,
    pub return_gtype: u64,
    pub param_gtypes: *const u64,
    pub n_params: u32,
    pub flags: u32,
    pub accumulator: u32,
    pub class_handler: *mut c_void,
    pub class_userdata: *mut c_void,
    pub class_destroy: *mut c_void,
}

#[repr(C)]
pub struct GiBridgeVFuncDef {
    pub name: *const c_char,
    pub cb: GiBridgeVFuncFn,
    pub userdata: *mut c_void,
    pub destroy_cb: GiBridgeDestroyFn,
}

#[repr(C)]
pub struct GiBridgeTemplateDef {
    pub css_name: *const c_char,
    pub template_resource: *const c_char,
    pub template_bytes: *const u8,
    pub template_len: usize,
    pub children: *const *const c_char,
    pub n_children: usize,
    pub internal_children: *const *const c_char,
    pub n_internal_children: usize,
}

#[repr(C)]
pub struct GiCompiledFunc {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Default)]
pub struct GiBridgeGError {
    pub domain: u32,
    pub code: i32,
    pub message: *mut c_char,
}

#[repr(C)]
pub struct GiBridgeLogField {
    pub key: *const c_char,
    pub data: *const u8,
    pub len: usize,
    pub is_string: bool,
}

pub type GiBridgeLogWriterFn = unsafe extern "C" fn(
    userdata: *mut c_void,
    log_level: u32,
    fields: *const GiBridgeLogField,
    n_fields: usize,
) -> i32;

pub type GiBridgeSourceFn = unsafe extern "C" fn(userdata: *mut c_void) -> bool;
pub type GiBridgeDestroyFn = unsafe extern "C" fn(userdata: *mut c_void);
pub type GiBridgeToggleFn =
    unsafe extern "C" fn(userdata: *mut c_void, gobj: *mut c_void, is_last_ref: bool);
pub type GiBridgeVFuncFn = unsafe extern "C" fn(
    userdata: *mut c_void,
    instance_ptr: *mut c_void,
    args: *const GiBridgeVal,
    n_args: usize,
    out_ret: *mut GiBridgeVal,
    out_vals: *mut GiBridgeVal,
    max_out: usize,
    out_count: *mut usize,
    out_gerr: *mut GiBridgeGError,
) -> bool;
pub type GiBridgeVFuncVisitor =
    unsafe extern "C" fn(name: *const c_char, userdata: *mut c_void);
pub type GiBridgeSignalFn = unsafe extern "C" fn(
    userdata: *mut c_void,
    params: *const GiBridgeVal,
    n_params: u32,
    out_ret: *mut GiBridgeVal,
);
pub type GiBridgeAsyncReadyFn = unsafe extern "C" fn(
    userdata: *mut c_void,
    source_obj: *mut c_void,
    async_res: *mut c_void,
);
pub type GiBridgeBusNameFn =
    unsafe extern "C" fn(userdata: *mut c_void, connection: *mut c_void, name: *const c_char);
pub type GiBridgeFastI64Fn0 = unsafe extern "C" fn() -> i64;
pub type GiBridgeEnumVisitor =
    unsafe extern "C" fn(member_name: *const c_char, value: i64, userdata: *mut c_void);
pub type GiBridgeMemberVisitor =
    unsafe extern "C" fn(name: *const c_char, is_method: bool, is_ctor: bool, userdata: *mut c_void);
pub type GiBridgePropVisitor =
    unsafe extern "C" fn(name: *const c_char, readable: bool, writable: bool, userdata: *mut c_void);
pub type GiBridgeFieldVisitor =
    unsafe extern "C" fn(name: *const c_char, readable: bool, writable: bool, userdata: *mut c_void);
pub type GiBridgeDynPropGetFn = unsafe extern "C" fn(
    gobj: *mut c_void,
    prop_name: *const c_char,
    out_val: *mut GiBridgeVal,
    out_handled: *mut bool,
) -> bool;
pub type GiBridgeDynPropSetFn = unsafe extern "C" fn(
    gobj: *mut c_void,
    prop_name: *const c_char,
    val: *const GiBridgeVal,
    out_handled: *mut bool,
) -> bool;
pub type GiBridgeWeakFn = unsafe extern "C" fn(userdata: *mut c_void, gobj: *mut c_void);

pub type GiBridgeBindTransformFn = unsafe extern "C" fn(
    userdata: *mut c_void,
    binding: *mut c_void,
    from_val: *const GiBridgeVal,
    out_to_val: *mut GiBridgeVal,
) -> bool;

extern "C" {
    pub fn gi_bridge_strdup(s: *const c_char) -> *mut c_char;
    pub fn gi_bridge_filename_from_uri(uri: *const c_char, out_err: *mut *mut c_char) -> *mut c_char;
    pub fn gi_bridge_free_str(s: *mut c_char);
    pub fn gi_bridge_val_clear(v: *mut GiBridgeVal);
    pub fn gi_bridge_gerror_clear(err: *mut GiBridgeGError);
    pub fn gi_bridge_js_error_quark() -> u32;
    pub fn gi_bridge_quark_from_string(s: *const c_char) -> u32;
    pub fn gi_bridge_quark_to_string(q: u32) -> *const c_char;
    pub fn gi_bridge_gerror_new(domain: u32, code: i32, message: *const c_char) -> *mut c_void;

    pub fn gi_bridge_require(
        ns: *const c_char,
        version: *const c_char,
        out_err: *mut *mut c_char,
    ) -> bool;
    pub fn gi_bridge_get_n_infos(ns: *const c_char) -> u32;
    pub fn gi_bridge_get_info_meta(
        ns: *const c_char,
        idx: u32,
        out_meta: *mut GiBridgeInfoMeta,
    ) -> bool;
    pub fn gi_bridge_find_info_meta(
        ns: *const c_char,
        name: *const c_char,
        out_meta: *mut GiBridgeInfoMeta,
    ) -> bool;
    pub fn gi_bridge_free_info_meta(meta: *mut GiBridgeInfoMeta);

    pub fn gi_bridge_read_constant(
        ns: *const c_char,
        name: *const c_char,
        out_val: *mut GiBridgeVal,
    ) -> bool;
    pub fn gi_bridge_enum_values(
        ns: *const c_char,
        name: *const c_char,
        cb: GiBridgeEnumVisitor,
        userdata: *mut c_void,
    ) -> bool;
    pub fn gi_bridge_enum_list_methods(
        ns: *const c_char,
        enum_name: *const c_char,
        cb: GiBridgeMemberVisitor,
        userdata: *mut c_void,
    );
    pub fn gi_bridge_get_owner_gtype(ns: *const c_char, owner_name: *const c_char) -> u64;
    pub fn gi_bridge_object_list_fields(
        ns: *const c_char,
        obj_name: *const c_char,
        cb: GiBridgeFieldVisitor,
        userdata: *mut c_void,
    );
    pub fn gi_bridge_object_get_field(
        ns: *const c_char,
        obj_name: *const c_char,
        instance_ptr: *mut c_void,
        field_name: *const c_char,
        out_val: *mut GiBridgeVal,
        out_err: *mut *mut c_char,
    ) -> bool;
    pub fn gi_bridge_enum_error_quark(ns: *const c_char, name: *const c_char) -> u32;

    pub fn gi_bridge_compile_function(
        ns: *const c_char,
        owner_name: *const c_char,
        func_name: *const c_char,
    ) -> *const GiCompiledFunc;
    pub fn gi_bridge_compiled_has_out_args(cfn: *const GiCompiledFunc) -> bool;
    pub fn gi_bridge_compiled_has_async_cb(cfn: *const GiCompiledFunc) -> bool;
    pub fn gi_bridge_compiled_has_callbacks(cfn: *const GiCompiledFunc) -> bool;
    pub fn gi_bridge_compiled_symbol(cfn: *const GiCompiledFunc) -> *const c_char;
    pub fn gi_bridge_compiled_js_length(cfn: *const GiCompiledFunc) -> u8;
    pub fn gi_bridge_compiled_arg_is_callback(
        cfn: *const GiCompiledFunc,
        js_arg_idx: usize,
    ) -> bool;
    pub fn gi_bridge_compiled_arg_container_kind(
        cfn: *const GiCompiledFunc,
        js_arg_idx: usize,
    ) -> i32;
    pub fn gi_bridge_compiled_throws(cfn: *const GiCompiledFunc) -> bool;
    pub fn gi_bridge_invoke_compiled(
        cfn: *const GiCompiledFunc,
        instance_ptr: *mut c_void,
        in_vals: *const GiBridgeVal,
        in_count: usize,
        out_vals: *mut GiBridgeVal,
        max_out: usize,
        out_count: *mut usize,
        out_ret: *mut GiBridgeVal,
        out_err: *mut *mut c_char,
    ) -> bool;
    pub fn gi_bridge_invoke_compiled_ex(
        cfn: *const GiCompiledFunc,
        instance_ptr: *mut c_void,
        in_vals: *const GiBridgeVal,
        in_count: usize,
        out_vals: *mut GiBridgeVal,
        max_out: usize,
        out_count: *mut usize,
        out_ret: *mut GiBridgeVal,
        out_gerr: *mut GiBridgeGError,
    ) -> bool;

    pub fn gi_bridge_invoke(
        ns: *const c_char,
        owner_name: *const c_char,
        func_name: *const c_char,
        instance_ptr: *mut c_void,
        in_vals: *const GiBridgeVal,
        in_count: usize,
        out_vals: *mut GiBridgeVal,
        max_out: usize,
        out_count: *mut usize,
        out_ret: *mut GiBridgeVal,
        out_err: *mut *mut c_char,
    ) -> bool;

    pub fn gi_bridge_make_async_cb(
        cb: GiBridgeAsyncReadyFn,
        userdata: *mut c_void,
        destroy_cb: GiBridgeDestroyFn,
    ) -> *mut c_void;
    pub fn gi_bridge_free_async_cb(async_cb: *mut c_void);
    pub fn gi_bridge_make_generic_cb(
        cb: GiBridgeVFuncFn,
        userdata: *mut c_void,
        destroy_cb: GiBridgeDestroyFn,
    ) -> *mut c_void;
    pub fn gi_bridge_free_generic_cb(cb_handle: *mut c_void);

    pub fn gi_bridge_dbus_own_name(
        bus_type: i32,
        name: *const c_char,
        flags: u32,
        bus_acquired_cb: Option<GiBridgeBusNameFn>,
        name_acquired_cb: Option<GiBridgeBusNameFn>,
        name_lost_cb: Option<GiBridgeBusNameFn>,
        userdata: *mut c_void,
        destroy_cb: GiBridgeDestroyFn,
    ) -> u32;
    pub fn gi_bridge_dbus_own_name_on_connection(
        connection: *mut c_void,
        name: *const c_char,
        flags: u32,
        name_acquired_cb: Option<GiBridgeBusNameFn>,
        name_lost_cb: Option<GiBridgeBusNameFn>,
        userdata: *mut c_void,
        destroy_cb: GiBridgeDestroyFn,
    ) -> u32;
    pub fn gi_bridge_dbus_unown_name(owner_id: u32);

    pub fn gi_bridge_get_fast_i64_0_fn_ptr(
        ns: *const c_char,
        func_name: *const c_char,
    ) -> Option<GiBridgeFastI64Fn0>;
    pub fn gi_bridge_get_fast_void_method_0_fn_ptr(
        ns: *const c_char,
        owner_name: *const c_char,
        func_name: *const c_char,
    ) -> *mut c_void;
    pub fn gi_bridge_invoke_fast_void_method_0(native_ptr: *mut c_void, fn_ptr: *mut c_void);
    pub fn gi_bridge_gaction_activate_null(obj: *mut c_void, unused: *mut c_void);
    pub fn gi_bridge_pspec_value_type(pspec: *mut c_void) -> u64;
    pub fn gi_bridge_gobject_get_bool_fast(obj: *mut c_void, pspec: *mut c_void) -> bool;
    pub fn gi_bridge_gobject_set_bool_fast(obj: *mut c_void, value: bool, pspec: *mut c_void);
    pub fn gi_bridge_gobject_get_i32_fast(obj: *mut c_void, pspec: *mut c_void) -> i32;
    pub fn gi_bridge_gobject_set_i32_fast(obj: *mut c_void, value: i32, pspec: *mut c_void);
    pub fn gi_bridge_gobject_get_f64_fast(obj: *mut c_void, pspec: *mut c_void) -> f64;
    pub fn gi_bridge_gobject_set_f64_fast(obj: *mut c_void, value: f64, pspec: *mut c_void);

    pub fn gi_bridge_struct_get_gtype(ns: *const c_char, struct_name: *const c_char) -> u64;
    pub fn gi_bridge_struct_list_methods(
        ns: *const c_char,
        struct_name: *const c_char,
        cb: GiBridgeMemberVisitor,
        userdata: *mut c_void,
    );
    pub fn gi_bridge_struct_list_fields(
        ns: *const c_char,
        struct_name: *const c_char,
        cb: GiBridgeFieldVisitor,
        userdata: *mut c_void,
    );
    pub fn gi_bridge_struct_get_field(
        ns: *const c_char,
        struct_name: *const c_char,
        mem: *mut c_void,
        field_name: *const c_char,
        out_val: *mut GiBridgeVal,
        out_err: *mut *mut c_char,
    ) -> bool;
    pub fn gi_bridge_struct_set_field(
        ns: *const c_char,
        struct_name: *const c_char,
        mem: *mut c_void,
        field_name: *const c_char,
        val: *const GiBridgeVal,
        out_err: *mut *mut c_char,
    ) -> bool;
    pub fn gi_bridge_struct_alloc_zero(
        ns: *const c_char,
        struct_name: *const c_char,
        out_gtype: *mut u64,
    ) -> *mut c_void;
    pub fn gi_bridge_struct_copy(
        ns: *const c_char,
        struct_name: *const c_char,
        src: *const c_void,
        out_gtype: *mut u64,
    ) -> *mut c_void;
    pub fn gi_bridge_struct_field_is_embedded_struct(
        ns: *const c_char,
        struct_name: *const c_char,
        field_name: *const c_char,
    ) -> bool;
    pub fn gi_bridge_boxed_copy(gtype: u64, ptr: *mut c_void) -> *mut c_void;
    pub fn gi_bridge_boxed_free(gtype: u64, ptr: *mut c_void);

    pub fn gi_bridge_gvalue_new() -> *mut c_void;
    pub fn gi_bridge_gvalue_init(gv: *mut c_void, gtype: u64);
    pub fn gi_bridge_gvalue_init_from_instance(gv: *mut c_void, instance: *mut c_void);
    pub fn gi_bridge_gvalue_get_gtype(gv: *mut c_void) -> u64;
    pub fn gi_bridge_gvalue_reset(gv: *mut c_void);
    pub fn gi_bridge_gvalue_unset(gv: *mut c_void);
    pub fn gi_bridge_gvalue_copy(
        src: *mut c_void,
        dest: *mut c_void,
        out_err: *mut *mut c_char,
    ) -> bool;
    pub fn gi_bridge_gvalue_set(
        gv: *mut c_void,
        val: *const GiBridgeVal,
        out_err: *mut *mut c_char,
    ) -> bool;
    pub fn gi_bridge_gvalue_get(
        gv: *mut c_void,
        out_val: *mut GiBridgeVal,
        out_err: *mut *mut c_char,
    ) -> bool;

    pub fn gi_bridge_object_get_gtype(ns: *const c_char, obj_name: *const c_char) -> u64;
    pub fn gi_bridge_object_get_parent(
        ns: *const c_char,
        obj_name: *const c_char,
        out_parent_ns: *mut *mut c_char,
        out_parent_name: *mut *mut c_char,
        out_parent_gtype: *mut u64,
    ) -> bool;
    pub fn gi_bridge_object_list_methods(
        ns: *const c_char,
        obj_name: *const c_char,
        cb: GiBridgeMemberVisitor,
        userdata: *mut c_void,
    );
    pub fn gi_bridge_object_list_vfuncs(
        ns: *const c_char,
        obj_name: *const c_char,
        cb: GiBridgeVFuncVisitor,
        userdata: *mut c_void,
    );
    pub fn gi_bridge_invoke_vfunc(
        ns: *const c_char,
        owner_name: *const c_char,
        vfunc_name: *const c_char,
        implementor_gtype: u64,
        instance_ptr: *mut c_void,
        in_vals: *const GiBridgeVal,
        in_count: usize,
        out_vals: *mut GiBridgeVal,
        max_out: usize,
        out_count: *mut usize,
        out_ret: *mut GiBridgeVal,
        out_gerr: *mut GiBridgeGError,
    ) -> bool;
    pub fn gi_bridge_object_list_properties(
        gtype: u64,
        cb: GiBridgePropVisitor,
        userdata: *mut c_void,
    );
    pub fn gi_bridge_find_gtype_info(
        gtype: u64,
        out_ns: *mut *mut c_char,
        out_name: *mut *mut c_char,
    ) -> bool;
    pub fn gi_bridge_find_exact_gtype_info(
        gtype: u64,
        out_ns: *mut *mut c_char,
        out_name: *mut *mut c_char,
    ) -> bool;
    pub fn gi_bridge_gobject_mark_disposed(gobj: *mut c_void);
    pub fn gi_bridge_gobject_is_disposed(gobj: *mut c_void) -> bool;
    pub fn gi_bridge_gdk_atom_name(atom_ptr: *mut c_void) -> *mut c_char;

    pub fn gi_bridge_gobject_new(
        gtype: u64,
        prop_names: *const *const c_char,
        prop_vals: *const GiBridgeVal,
        n_props: usize,
        out_err: *mut *mut c_char,
    ) -> *mut c_void;
    pub fn gi_bridge_gobject_ref(obj: *mut c_void);
    pub fn gi_bridge_gobject_ref_sink(obj: *mut c_void);
    pub fn gi_bridge_gobject_unref(obj: *mut c_void);
    pub fn gi_bridge_gobject_add_weak_pointer(obj: *mut c_void, weak_slot: *mut *mut c_void);
    pub fn gi_bridge_gobject_attach_toggle_ref(
        obj: *mut c_void,
        take_existing_ref: bool,
        cb: GiBridgeToggleFn,
        userdata: *mut c_void,
    ) -> *mut c_void;
    pub fn gi_bridge_gobject_detach_toggle_ref(obj: *mut c_void, toggle_handle: *mut c_void);
    pub fn gi_bridge_gobject_ref_count(obj: *mut c_void) -> u32;
    pub fn gi_bridge_gobject_get_type(obj: *mut c_void) -> u64;
    pub fn gi_bridge_gtype_name(gtype: u64) -> *const c_char;
    pub fn gi_bridge_gtype_from_name(name: *const c_char) -> u64;
    pub fn gi_bridge_gtype_is_a(gtype: u64, is_a: u64) -> bool;

    pub fn gi_bridge_gtype_invalid() -> u64;
    pub fn gi_bridge_gtype_none() -> u64;
    pub fn gi_bridge_gtype_interface() -> u64;
    pub fn gi_bridge_gtype_char() -> u64;
    pub fn gi_bridge_gtype_uchar() -> u64;
    pub fn gi_bridge_gtype_boolean() -> u64;
    pub fn gi_bridge_gtype_int() -> u64;
    pub fn gi_bridge_gtype_uint() -> u64;
    pub fn gi_bridge_gtype_long() -> u64;
    pub fn gi_bridge_gtype_ulong() -> u64;
    pub fn gi_bridge_gtype_int64() -> u64;
    pub fn gi_bridge_gtype_uint64() -> u64;
    pub fn gi_bridge_gtype_enum() -> u64;
    pub fn gi_bridge_gtype_flags() -> u64;
    pub fn gi_bridge_gtype_float() -> u64;
    pub fn gi_bridge_gtype_double() -> u64;
    pub fn gi_bridge_gtype_string() -> u64;
    pub fn gi_bridge_gtype_pointer() -> u64;
    pub fn gi_bridge_gtype_boxed() -> u64;
    pub fn gi_bridge_gtype_param() -> u64;
    pub fn gi_bridge_gtype_object() -> u64;
    pub fn gi_bridge_gtype_gtype() -> u64;
    pub fn gi_bridge_gtype_variant() -> u64;
    pub fn gi_bridge_gtype_bytes() -> u64;
    pub fn gi_bridge_gtype_value() -> u64;
    pub fn gi_bridge_gtype_strv() -> u64;

    pub fn gi_bridge_gobject_find_raw_pspec(gtype: u64, prop_name: *const c_char) -> *mut c_void;
    pub fn gi_bridge_gobject_prop_accessors(
        gtype: u64,
        prop_name: *const c_char,
        out_getter: *mut *mut c_char,
        out_setter: *mut *mut c_char,
    ) -> bool;
    pub fn gi_bridge_gobject_list_raw_pspecs(gtype: u64, out_pspecs: *mut *mut *mut c_void) -> usize;
    pub fn gi_bridge_free_ptr_array(ptr: *mut c_void);
    pub fn gi_bridge_pspec_ref(pspec: *mut c_void);
    pub fn gi_bridge_pspec_unref(pspec: *mut c_void);
    pub fn gi_bridge_pspec_new_string(
        name: *const c_char,
        nick: *const c_char,
        blurb: *const c_char,
        def_val: *const c_char,
        flags: u32,
    ) -> *mut c_void;
    pub fn gi_bridge_pspec_new_boolean(
        name: *const c_char,
        nick: *const c_char,
        blurb: *const c_char,
        def_val: bool,
        flags: u32,
    ) -> *mut c_void;
    pub fn gi_bridge_pspec_get_name(pspec: *mut c_void) -> *const c_char;
    pub fn gi_bridge_pspec_get_nick(pspec: *mut c_void) -> *const c_char;
    pub fn gi_bridge_pspec_get_blurb(pspec: *mut c_void) -> *const c_char;
    pub fn gi_bridge_pspec_get_flags(pspec: *mut c_void) -> u32;
    pub fn gi_bridge_pspec_get_value_type(pspec: *mut c_void) -> u64;
    pub fn gi_bridge_pspec_get_owner_type(pspec: *mut c_void) -> u64;
    pub fn gi_bridge_pspec_get_default_value(pspec: *mut c_void, out_val: *mut GiBridgeVal) -> bool;

    pub fn gi_bridge_gobject_get_property_gvalue(
        obj: *mut c_void,
        prop_name: *const c_char,
        gvalue_ptr: *mut c_void,
        out_err: *mut *mut c_char,
    ) -> bool;
    pub fn gi_bridge_gobject_set_property_gvalue(
        obj: *mut c_void,
        prop_name: *const c_char,
        gvalue_ptr: *mut c_void,
        out_err: *mut *mut c_char,
    ) -> bool;

    pub fn gi_bridge_gobject_find_pspec(gtype: u64, kebab_name: *const c_char) -> *mut c_void;
    pub fn gi_bridge_gobject_get_property_pspec(
        obj: *mut c_void,
        pspec: *mut c_void,
        out_val: *mut GiBridgeVal,
        out_err: *mut *mut c_char,
    ) -> bool;
    pub fn gi_bridge_gobject_set_property_pspec(
        obj: *mut c_void,
        pspec: *mut c_void,
        val: *const GiBridgeVal,
        out_err: *mut *mut c_char,
    ) -> bool;
    pub fn gi_bridge_gobject_get_property(
        obj: *mut c_void,
        prop_name: *const c_char,
        out_val: *mut GiBridgeVal,
        out_err: *mut *mut c_char,
    ) -> bool;
    pub fn gi_bridge_gobject_set_property(
        obj: *mut c_void,
        prop_name: *const c_char,
        val: *const GiBridgeVal,
        out_err: *mut *mut c_char,
    ) -> bool;
    pub fn gi_bridge_gobject_notify(obj: *mut c_void, prop_name: *const c_char);

    pub fn gi_bridge_signal_connect(
        obj: *mut c_void,
        detailed_signal: *const c_char,
        after: bool,
        cb: GiBridgeSignalFn,
        userdata: *mut c_void,
        destroy_cb: GiBridgeDestroyFn,
        out_err: *mut *mut c_char,
    ) -> u64;
    pub fn gi_bridge_signal_disconnect(obj: *mut c_void, handler_id: u64);
    pub fn gi_bridge_signal_block(obj: *mut c_void, handler_id: u64);
    pub fn gi_bridge_signal_unblock(obj: *mut c_void, handler_id: u64);
    pub fn gi_bridge_signal_handler_is_connected(obj: *mut c_void, handler_id: u64) -> bool;
    pub fn gi_bridge_signal_emit(
        obj: *mut c_void,
        detailed_signal: *const c_char,
        args: *const GiBridgeVal,
        n_args: usize,
        out_ret: *mut GiBridgeVal,
        out_err: *mut *mut c_char,
    ) -> bool;

    pub fn gi_bridge_register_gtype(
        type_name: *const c_char,
        parent_gtype: u64,
        props: *const GiBridgePropDef,
        n_props: usize,
        signals: *const GiBridgeSignalDef,
        n_signals: usize,
        iface_gtypes: *const u64,
        n_ifaces: usize,
        out_err: *mut *mut c_char,
    ) -> u64;
    pub fn gi_bridge_register_gtype_ex(
        type_name: *const c_char,
        parent_gtype: u64,
        props: *const GiBridgePropDef,
        n_props: usize,
        signals: *const GiBridgeSignalDef,
        n_signals: usize,
        iface_gtypes: *const u64,
        n_ifaces: usize,
        tmpl: *const GiBridgeTemplateDef,
        out_err: *mut *mut c_char,
    ) -> u64;
    pub fn gi_bridge_register_gtype_vfuncs(
        type_name: *const c_char,
        parent_gtype: u64,
        type_flags: u32,
        props: *const GiBridgePropDef,
        n_props: usize,
        signals: *const GiBridgeSignalDef,
        n_signals: usize,
        iface_gtypes: *const u64,
        n_ifaces: usize,
        tmpl: *const GiBridgeTemplateDef,
        vfuncs: *const GiBridgeVFuncDef,
        n_vfuncs: usize,
        out_err: *mut *mut c_char,
    ) -> u64;
    pub fn gi_bridge_gtype_is_vfunc_static(
        parent_gtype: u64,
        iface_gtypes: *const u64,
        n_ifaces: usize,
        vfunc_name: *const c_char,
        out_exists: *mut bool,
        out_is_static: *mut bool,
    ) -> bool;
    pub fn gi_bridge_bind_property_full(
        source: *mut c_void,
        source_prop: *const c_char,
        target: *mut c_void,
        target_prop: *const c_char,
        flags: u32,
        to_cb: Option<GiBridgeBindTransformFn>,
        to_ud: *mut c_void,
        to_destroy: Option<GiBridgeDestroyFn>,
        from_cb: Option<GiBridgeBindTransformFn>,
        from_ud: *mut c_void,
        from_destroy: Option<GiBridgeDestroyFn>,
    ) -> *mut c_void;
    pub fn gi_bridge_binding_group_bind_full(
        group: *mut c_void,
        source_prop: *const c_char,
        target: *mut c_void,
        target_prop: *const c_char,
        flags: u32,
        to_cb: Option<GiBridgeBindTransformFn>,
        to_ud: *mut c_void,
        to_destroy: Option<GiBridgeDestroyFn>,
        from_cb: Option<GiBridgeBindTransformFn>,
        from_ud: *mut c_void,
        from_destroy: Option<GiBridgeDestroyFn>,
    );
    pub fn gi_bridge_register_ginterface(
        type_name: *const c_char,
        req_gtypes: *const u64,
        n_reqs: usize,
        props: *const GiBridgePropDef,
        n_props: usize,
        signals: *const GiBridgeSignalDef,
        n_signals: usize,
        out_err: *mut *mut c_char,
    ) -> u64;
    pub fn gi_bridge_widget_get_template_child(
        widget: *mut c_void,
        widget_gtype: u64,
        child_name: *const c_char,
    ) -> *mut c_void;
    pub fn gi_bridge_gtk_closure_expression_new(
        value_gtype: u64,
        cb: GiBridgeSignalFn,
        userdata: *mut c_void,
        destroy_cb: GiBridgeDestroyFn,
        params: *const *mut c_void,
        n_params: usize,
    ) -> *mut c_void;
    pub fn gi_bridge_gtk_expression_unref(expr: *mut c_void);

    pub fn gi_bridge_variant_new_basic(
        type_char: c_char,
        val: *const GiBridgeVal,
        out_err: *mut *mut c_char,
    ) -> *mut c_void;
    pub fn gi_bridge_variant_new_strv(items: *const *const c_char, n_items: usize) -> *mut c_void;
    pub fn gi_bridge_variant_new_array(
        elem_sig: *const c_char,
        children: *const *mut c_void,
        n_children: usize,
        out_err: *mut *mut c_char,
    ) -> *mut c_void;
    pub fn gi_bridge_variant_new_tuple(
        children: *const *mut c_void,
        n_children: usize,
    ) -> *mut c_void;
    pub fn gi_bridge_variant_new_dict_entry(
        key_var: *mut c_void,
        val_var: *mut c_void,
    ) -> *mut c_void;
    pub fn gi_bridge_variant_new_maybe(
        child_sig: *const c_char,
        child_or_null: *mut c_void,
        out_err: *mut *mut c_char,
    ) -> *mut c_void;
    pub fn gi_bridge_variant_get_type_string(variant: *mut c_void) -> *const c_char;
    pub fn gi_bridge_variant_classify(variant: *mut c_void) -> c_char;
    pub fn gi_bridge_variant_equal(a: *mut c_void, b: *mut c_void) -> bool;
    pub fn gi_bridge_variant_get_basic(variant: *mut c_void, out_val: *mut GiBridgeVal) -> bool;
    pub fn gi_bridge_variant_get_variant(variant: *mut c_void) -> *mut c_void;
    pub fn gi_bridge_variant_get_maybe(variant: *mut c_void) -> *mut c_void;
    pub fn gi_bridge_variant_n_children(variant: *mut c_void) -> usize;
    pub fn gi_bridge_variant_get_child_value(variant: *mut c_void, idx: usize) -> *mut c_void;
    pub fn gi_bridge_variant_is_dict_array(variant: *mut c_void) -> bool;

    pub fn gi_bridge_bytes_new(data: *const u8, len: usize) -> *mut c_void;
    pub fn gi_bridge_bytes_get_size(bytes: *mut c_void) -> usize;
    pub fn gi_bridge_bytes_get_data(bytes: *mut c_void, out_len: *mut usize) -> *const u8;

    pub fn gi_bridge_timeout_add(
        priority: i32,
        interval_ms: u32,
        cb: GiBridgeSourceFn,
        userdata: *mut c_void,
        destroy_cb: GiBridgeDestroyFn,
    ) -> u32;
    pub fn gi_bridge_timeout_add_seconds(
        priority: i32,
        interval_sec: u32,
        cb: GiBridgeSourceFn,
        userdata: *mut c_void,
        destroy_cb: GiBridgeDestroyFn,
    ) -> u32;
    pub fn gi_bridge_idle_add(
        priority: i32,
        cb: GiBridgeSourceFn,
        userdata: *mut c_void,
        destroy_cb: GiBridgeDestroyFn,
    ) -> u32;
    pub fn gi_bridge_source_set_closure(
        source: *mut c_void,
        cb: GiBridgeSourceFn,
        userdata: *mut c_void,
        destroy_cb: GiBridgeDestroyFn,
    ) -> bool;
    pub fn gi_bridge_source_remove(source_id: u32) -> bool;
    pub fn gi_bridge_main_context_iteration(may_block: bool) -> bool;
    pub fn gi_bridge_main_context_iteration_ctx(main_ctx: *mut c_void, may_block: bool) -> bool;
    pub fn gi_bridge_main_context_has_blocking_work(main_ctx: *mut c_void) -> bool;
    pub fn gi_bridge_main_context_invoke(
        cb: GiBridgeSourceFn,
        userdata: *mut c_void,
        destroy_cb: GiBridgeDestroyFn,
    );
    pub fn gi_bridge_log_gjs_warning(msg: *const c_char);
    pub fn gi_bridge_log_gjs_critical(msg: *const c_char);

    pub fn gi_bridge_gtype_match_info() -> u64;
    pub fn gi_bridge_regex_match(
        regex: *mut c_void,
        str_ptr: *const c_char,
        match_opts: u32,
        out_mi: *mut *mut c_void,
    ) -> bool;
    pub fn gi_bridge_regex_match_full(
        regex: *mut c_void,
        str_ptr: *const c_char,
        str_len: i64,
        start_pos: i32,
        match_opts: u32,
        out_mi: *mut *mut c_void,
        out_err: *mut *mut c_char,
    ) -> bool;
    pub fn gi_bridge_regex_match_all(
        regex: *mut c_void,
        str_ptr: *const c_char,
        match_opts: u32,
        out_mi: *mut *mut c_void,
    ) -> bool;
    pub fn gi_bridge_regex_match_all_full(
        regex: *mut c_void,
        str_ptr: *const c_char,
        str_len: i64,
        start_pos: i32,
        match_opts: u32,
        out_mi: *mut *mut c_void,
        out_err: *mut *mut c_char,
    ) -> bool;

    pub fn gi_bridge_interface_prerequisites(
        iface_gtype: u64,
        out_prereqs: *mut *mut u64,
    ) -> usize;
    pub fn gi_bridge_find_error_domain(
        domain_quark: u32,
        out_ns: *mut *mut c_char,
        out_name: *mut *mut c_char,
    ) -> bool;
    pub fn gi_bridge_gobject_add_weak_notify(
        gobj: *mut c_void,
        notify_cb: GiBridgeWeakFn,
        userdata: *mut c_void,
    );
    pub fn gi_bridge_gobject_remove_weak_notify(
        gobj: *mut c_void,
        notify_cb: GiBridgeWeakFn,
        userdata: *mut c_void,
    );
    pub fn gi_bridge_gobject_set_finalize_notify(
        gobj: *mut c_void,
        notify_cb: GiBridgeDestroyFn,
        userdata: *mut c_void,
    );
    pub fn gi_bridge_gobject_clear_finalize_notify(gobj: *mut c_void, userdata: *mut c_void);
    pub fn gi_bridge_gtype_jsobject() -> u64;
    pub fn gi_bridge_closure_new(
        cb: GiBridgeSignalFn,
        userdata: *mut c_void,
        destroy_cb: GiBridgeDestroyFn,
    ) -> *mut c_void;
    pub fn gi_bridge_compiled_arg_is_closure(
        cfn: *const GiCompiledFunc,
        js_arg_idx: usize,
    ) -> bool;
    pub fn gi_bridge_signal_query_types(
        obj: *mut c_void,
        detailed_signal: *const c_char,
        out_param_types: *mut u64,
        max_params: usize,
        out_n_params: *mut usize,
        out_return_type: *mut u64,
    ) -> bool;

    pub fn gi_bridge_set_dyn_prop_hooks(
        get_fn: Option<GiBridgeDynPropGetFn>,
        set_fn: Option<GiBridgeDynPropSetFn>,
    );

    pub fn gi_bridge_dbus_node_info_n_interfaces(node_info: *mut c_void) -> usize;
    pub fn gi_bridge_dbus_node_info_get_interface(node_info: *mut c_void, idx: usize) -> *mut c_void;
    pub fn gi_bridge_dbus_iface_info_get_name(iface_info: *mut c_void) -> *const c_char;
    pub fn gi_bridge_dbus_iface_info_n_methods(iface_info: *mut c_void) -> usize;
    pub fn gi_bridge_dbus_iface_info_get_method(iface_info: *mut c_void, idx: usize) -> *mut c_void;
    pub fn gi_bridge_dbus_iface_info_n_signals(iface_info: *mut c_void) -> usize;
    pub fn gi_bridge_dbus_iface_info_get_signal(iface_info: *mut c_void, idx: usize) -> *mut c_void;
    pub fn gi_bridge_dbus_iface_info_n_properties(iface_info: *mut c_void) -> usize;
    pub fn gi_bridge_dbus_iface_info_get_property(iface_info: *mut c_void, idx: usize) -> *mut c_void;
    pub fn gi_bridge_dbus_method_info_get_name(method_info: *mut c_void) -> *const c_char;
    pub fn gi_bridge_dbus_method_info_n_in_args(method_info: *mut c_void) -> usize;
    pub fn gi_bridge_dbus_method_info_get_in_arg(method_info: *mut c_void, idx: usize) -> *mut c_void;
    pub fn gi_bridge_dbus_method_info_n_out_args(method_info: *mut c_void) -> usize;
    pub fn gi_bridge_dbus_method_info_get_out_arg(method_info: *mut c_void, idx: usize) -> *mut c_void;
    pub fn gi_bridge_dbus_signal_info_get_name(signal_info: *mut c_void) -> *const c_char;
    pub fn gi_bridge_dbus_signal_info_n_args(signal_info: *mut c_void) -> usize;
    pub fn gi_bridge_dbus_signal_info_get_arg(signal_info: *mut c_void, idx: usize) -> *mut c_void;
    pub fn gi_bridge_dbus_prop_info_get_name(prop_info: *mut c_void) -> *const c_char;
    pub fn gi_bridge_dbus_prop_info_get_signature(prop_info: *mut c_void) -> *const c_char;
    pub fn gi_bridge_dbus_prop_info_get_flags(prop_info: *mut c_void) -> u32;
    pub fn gi_bridge_dbus_arg_info_get_name(arg_info: *mut c_void) -> *const c_char;
    pub fn gi_bridge_dbus_arg_info_get_signature(arg_info: *mut c_void) -> *const c_char;

    pub fn gi_bridge_dbus_impl_get_type() -> u64;
    pub fn gi_bridge_dbus_impl_new(iface_info: *mut c_void) -> *mut c_void;
    pub fn gi_bridge_dbus_impl_emit_signal(
        impl_ptr: *mut c_void,
        signal_name: *const c_char,
        parameters_variant: *mut c_void,
    );
    pub fn gi_bridge_dbus_impl_emit_property_changed(
        impl_ptr: *mut c_void,
        prop_name: *const c_char,
        new_value_variant: *mut c_void,
    );

    pub fn gi_bridge_log_structured(
        log_level: u32,
        fields: *const GiBridgeLogField,
        n_fields: usize,
    );
    pub fn gi_bridge_log_set_writer_func(
        cb: Option<GiBridgeLogWriterFn>,
        userdata: *mut c_void,
        destroy_cb: GiBridgeDestroyFn,
    );
    pub fn gi_bridge_log_set_writer_default();
    pub fn gi_bridge_emit_gjs_warning(msg: *const c_char);
    pub fn gi_bridge_emit_gjs_message(msg: *const c_char);

    pub fn gi_bridge_resources_lookup_utf8(
        resource_path: *const c_char,
        out_utf8: *mut *mut c_char,
        out_len: *mut usize,
        out_err: *mut *mut c_char,
    ) -> bool;

    pub fn gi_bridge_main_context_invoke_full(
        cb: Option<unsafe extern "C" fn(*mut c_void)>,
        userdata: *mut c_void,
        destroy_cb: GiBridgeDestroyFn,
    );
}

pub unsafe fn take_c_err(err_ptr: *mut c_char) -> String {
    if err_ptr.is_null() {
        return "unknown GI error".into();
    }
    let s = CStr::from_ptr(err_ptr).to_string_lossy().into_owned();
    gi_bridge_free_str(err_ptr);
    s
}

/// Pure transformation: kebab-case (`state-type`) -> snake_case (`state_type`).
pub fn kebab_to_snake(name: &str) -> String {
    name.replace('-', "_")
}

/// Pure transformation: kebab-case (`state-type`) -> camelCase (`stateType`).
pub fn kebab_to_camel(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut upper_next = false;
    for ch in name.chars() {
        if ch == '-' || ch == '_' {
            upper_next = true;
        } else if upper_next {
            for uc in ch.to_uppercase() {
                out.push(uc);
            }
            upper_next = false;
        } else {
            out.push(ch);
        }
    }
    out
}

/// Pure transformation: camelCase / snake_case -> kebab-case (`myProp` -> `my-prop`).
pub fn to_kebab_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    let mut prev: Option<char> = None;
    for ch in name.chars() {
        if ch == '_' {
            out.push('-');
        } else if ch.is_ascii_uppercase() {
            if let Some(p) = prev {
                if p != '-' && p != '_' {
                    out.push('-');
                }
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
        prev = Some(ch);
    }
    out
}

/// Pure parsed representation of a single GVariant complete type signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GVariantSig<'a> {
    Basic(char),
    Variant,
    Maybe(&'a str),
    Array(&'a str),
    DictArray {
        entry_sig: &'a str,
        key_sig: &'a str,
        val_sig: &'a str,
    },
    Tuple(Vec<&'a str>),
    DictEntry {
        key_sig: &'a str,
        val_sig: &'a str,
    },
}

/// Pure parser: split off the first complete GVariant type from `s`, returning `(first, rest)`.
pub fn split_first_complete_type(s: &str) -> Result<(&str, &str), String> {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return Err("empty GVariant type signature".into());
    }
    match bytes[0] as char {
        'b' | 'y' | 'n' | 'q' | 'i' | 'u' | 'x' | 't' | 'h' | 'd' | 's' | 'o' | 'g' | 'v' => {
            Ok((&s[..1], &s[1..]))
        }
        'a' | 'm' => {
            let (inner, rest) = split_first_complete_type(&s[1..])?;
            let total = 1 + inner.len();
            Ok((&s[..total], rest))
        }
        '(' => {
            let mut idx = 1usize;
            while idx < bytes.len() && bytes[idx] != b')' {
                let (elem, _) = split_first_complete_type(&s[idx..])?;
                idx += elem.len();
            }
            if idx >= bytes.len() || bytes[idx] != b')' {
                return Err(format!("unclosed tuple in GVariant signature '{s}'"));
            }
            Ok((&s[..idx + 1], &s[idx + 1..]))
        }
        '{' => {
            let (key, after_key) = split_first_complete_type(&s[1..])?;
            let (val, after_val) = split_first_complete_type(after_key)?;
            if !after_val.starts_with('}') {
                return Err(format!("unclosed dict entry in GVariant signature '{s}'"));
            }
            let total = 1 + key.len() + val.len() + 1;
            Ok((&s[..total], &s[total..]))
        }
        other => Err(format!("invalid GVariant type char '{other}' in '{s}'")),
    }
}

/// Pure parser: parse a complete GVariant signature string into its structured form.
pub fn parse_gvariant_sig(sig: &str) -> Result<GVariantSig<'_>, String> {
    let (complete, rest) = split_first_complete_type(sig)?;
    if !rest.is_empty() {
        return Err(format!(
            "trailing characters '{rest}' in GVariant signature '{sig}'"
        ));
    }
    let first = complete.as_bytes()[0] as char;
    match first {
        'b' | 'y' | 'n' | 'q' | 'i' | 'u' | 'x' | 't' | 'h' | 'd' | 's' | 'o' | 'g' => {
            Ok(GVariantSig::Basic(first))
        }
        'v' => Ok(GVariantSig::Variant),
        'm' => Ok(GVariantSig::Maybe(&complete[1..])),
        'a' => {
            let elem = &complete[1..];
            if elem.starts_with('{') && elem.ends_with('}') {
                let inner = &elem[1..elem.len() - 1];
                let (key_sig, val_sig) = split_first_complete_type(inner)?;
                Ok(GVariantSig::DictArray {
                    entry_sig: elem,
                    key_sig,
                    val_sig,
                })
            } else {
                Ok(GVariantSig::Array(elem))
            }
        }
        '(' => {
            let mut inner = &complete[1..complete.len() - 1];
            let mut elems = Vec::new();
            while !inner.is_empty() {
                let (elem, next) = split_first_complete_type(inner)?;
                elems.push(elem);
                inner = next;
            }
            Ok(GVariantSig::Tuple(elems))
        }
        '{' => {
            let inner = &complete[1..complete.len() - 1];
            let (key_sig, val_sig) = split_first_complete_type(inner)?;
            Ok(GVariantSig::DictEntry { key_sig, val_sig })
        }
        _ => Err(format!("unsupported GVariant signature '{sig}'")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_property_name_conversions() {
        assert_eq!(kebab_to_snake("state-type"), "state_type");
        assert_eq!(kebab_to_camel("state-type"), "stateType");
        assert_eq!(kebab_to_camel("parameter_type"), "parameterType");
        assert_eq!(kebab_to_camel("enabled"), "enabled");
        assert_eq!(to_kebab_case("myJsProp"), "my-js-prop");
        assert_eq!(to_kebab_case("state_type"), "state-type");
    }

    #[test]
    fn pure_gvariant_signature_parsing() {
        assert_eq!(parse_gvariant_sig("s").unwrap(), GVariantSig::Basic('s'));
        assert_eq!(parse_gvariant_sig("v").unwrap(), GVariantSig::Variant);
        assert_eq!(parse_gvariant_sig("ms").unwrap(), GVariantSig::Maybe("s"));
        assert_eq!(parse_gvariant_sig("as").unwrap(), GVariantSig::Array("s"));
        assert_eq!(
            parse_gvariant_sig("a{sv}").unwrap(),
            GVariantSig::DictArray {
                entry_sig: "{sv}",
                key_sig: "s",
                val_sig: "v"
            }
        );
        assert_eq!(
            parse_gvariant_sig("(si)").unwrap(),
            GVariantSig::Tuple(vec!["s", "i"])
        );
        assert_eq!(
            parse_gvariant_sig("((si)a{sv})").unwrap(),
            GVariantSig::Tuple(vec!["(si)", "a{sv}"])
        );
        assert!(parse_gvariant_sig("si").is_err());
        assert!(parse_gvariant_sig("(si").is_err());
    }
}
