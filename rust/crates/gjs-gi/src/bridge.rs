//! FFI declarations for `c_src/gi_bridge.h` + pure name-conversion helpers.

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
}

pub type GiBridgeSourceFn = unsafe extern "C" fn(userdata: *mut c_void) -> bool;
pub type GiBridgeDestroyFn = unsafe extern "C" fn(userdata: *mut c_void);
pub type GiBridgeSignalFn = unsafe extern "C" fn(
    userdata: *mut c_void,
    params: *const GiBridgeVal,
    n_params: u32,
    out_ret: *mut GiBridgeVal,
);
pub type GiBridgeEnumVisitor =
    unsafe extern "C" fn(member_name: *const c_char, value: i64, userdata: *mut c_void);
pub type GiBridgeMemberVisitor =
    unsafe extern "C" fn(name: *const c_char, is_method: bool, is_ctor: bool, userdata: *mut c_void);
pub type GiBridgePropVisitor =
    unsafe extern "C" fn(name: *const c_char, readable: bool, writable: bool, userdata: *mut c_void);

extern "C" {
    pub fn gi_bridge_free_str(s: *mut c_char);
    pub fn gi_bridge_val_clear(v: *mut GiBridgeVal);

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

    pub fn gi_bridge_struct_get_gtype(ns: *const c_char, struct_name: *const c_char) -> u64;
    pub fn gi_bridge_struct_list_methods(
        ns: *const c_char,
        struct_name: *const c_char,
        cb: GiBridgeMemberVisitor,
        userdata: *mut c_void,
    );
    pub fn gi_bridge_boxed_copy(gtype: u64, ptr: *mut c_void) -> *mut c_void;
    pub fn gi_bridge_boxed_free(gtype: u64, ptr: *mut c_void);

    pub fn gi_bridge_object_get_gtype(ns: *const c_char, obj_name: *const c_char) -> u64;
    pub fn gi_bridge_object_list_methods(
        ns: *const c_char,
        obj_name: *const c_char,
        cb: GiBridgeMemberVisitor,
        userdata: *mut c_void,
    );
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
    pub fn gi_bridge_gobject_ref_count(obj: *mut c_void) -> u32;
    pub fn gi_bridge_gobject_get_type(obj: *mut c_void) -> u64;
    pub fn gi_bridge_gtype_name(gtype: u64) -> *const c_char;
    pub fn gi_bridge_gtype_is_a(gtype: u64, is_a: u64) -> bool;

    pub fn gi_bridge_gtype_none() -> u64;
    pub fn gi_bridge_gtype_boolean() -> u64;
    pub fn gi_bridge_gtype_int() -> u64;
    pub fn gi_bridge_gtype_uint() -> u64;
    pub fn gi_bridge_gtype_int64() -> u64;
    pub fn gi_bridge_gtype_double() -> u64;
    pub fn gi_bridge_gtype_string() -> u64;
    pub fn gi_bridge_gtype_object() -> u64;
    pub fn gi_bridge_gtype_variant() -> u64;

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
        out_err: *mut *mut c_char,
    ) -> u64;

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
    pub fn gi_bridge_source_remove(source_id: u32) -> bool;
    pub fn gi_bridge_main_context_iteration(may_block: bool) -> bool;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_property_name_conversions() {
        assert_eq!(kebab_to_snake("state-type"), "state_type");
        assert_eq!(kebab_to_camel("state-type"), "stateType");
        assert_eq!(kebab_to_camel("parameter_type"), "parameterType");
        assert_eq!(kebab_to_camel("enabled"), "enabled");
    }
}
