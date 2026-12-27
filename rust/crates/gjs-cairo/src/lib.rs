//! Engine-neutral Cairo 2D graphics built-in module (`import Cairo from 'cairo'` / `imports.cairo`).
//!
//! Communicates exclusively through `gjs-engine-abi` — zero V8 or SpiderMonkey symbols.

use gjs_engine_abi::raw::{GjsStatus, GJS_VALUE_HANDLE_INVALID};
use gjs_engine_abi::{EngineContext, EngineError, EngineResult, JsValue};
use std::cell::Cell;
use std::ffi::{c_void, CStr, CString};
use std::os::raw::{c_char, c_int};
use std::rc::Rc;

pub const CLASS_TAG_CAIRO_SURFACE: u64 = 0x474A53_43535246;
pub const CLASS_TAG_CAIRO_CONTEXT: u64 = 0x474A53_43435458;

extern "C" {
    fn cairo_bridge_image_surface_create(format: c_int, width: c_int, height: c_int) -> *mut c_void;
    fn cairo_bridge_surface_destroy(surface: *mut c_void);
    fn cairo_bridge_surface_status(surface: *mut c_void) -> c_int;
    fn cairo_bridge_status_to_string(status: c_int) -> *const c_char;

    fn cairo_bridge_image_surface_get_width(surface: *mut c_void) -> c_int;
    fn cairo_bridge_image_surface_get_height(surface: *mut c_void) -> c_int;
    fn cairo_bridge_image_surface_get_stride(surface: *mut c_void) -> c_int;
    fn cairo_bridge_image_surface_get_format(surface: *mut c_void) -> c_int;

    fn cairo_bridge_surface_flush(surface: *mut c_void);
    fn cairo_bridge_surface_finish(surface: *mut c_void);
    fn cairo_bridge_surface_write_to_png(surface: *mut c_void, filename: *const c_char) -> c_int;

    fn cairo_bridge_image_surface_get_pixel_rgba(
        surface: *mut c_void,
        x: c_int,
        y: c_int,
        out_r: *mut u8,
        out_g: *mut u8,
        out_b: *mut u8,
        out_a: *mut u8,
    ) -> bool;
    fn cairo_bridge_image_surface_get_data(surface: *mut c_void, out_len: *mut usize) -> *const u8;

    fn cairo_bridge_create(surface: *mut c_void) -> *mut c_void;
    fn cairo_bridge_destroy(cr: *mut c_void);
    fn cairo_bridge_status(cr: *mut c_void) -> c_int;

    fn cairo_bridge_set_source_rgb(cr: *mut c_void, r: f64, g: f64, b: f64);
    fn cairo_bridge_set_source_rgba(cr: *mut c_void, r: f64, g: f64, b: f64, a: f64);
    fn cairo_bridge_set_line_width(cr: *mut c_void, width: f64);
    fn cairo_bridge_rectangle(cr: *mut c_void, x: f64, y: f64, w: f64, h: f64);
    fn cairo_bridge_arc(
        cr: *mut c_void,
        xc: f64,
        yc: f64,
        radius: f64,
        angle1: f64,
        angle2: f64,
    );
    fn cairo_bridge_move_to(cr: *mut c_void, x: f64, y: f64);
    fn cairo_bridge_line_to(cr: *mut c_void, x: f64, y: f64);
    fn cairo_bridge_close_path(cr: *mut c_void);
    fn cairo_bridge_fill(cr: *mut c_void);
    fn cairo_bridge_fill_preserve(cr: *mut c_void);
    fn cairo_bridge_stroke(cr: *mut c_void);
    fn cairo_bridge_stroke_preserve(cr: *mut c_void);
    fn cairo_bridge_paint(cr: *mut c_void);
    fn cairo_bridge_save(cr: *mut c_void);
    fn cairo_bridge_restore(cr: *mut c_void);
    fn cairo_bridge_translate(cr: *mut c_void, tx: f64, ty: f64);
    fn cairo_bridge_scale(cr: *mut c_void, sx: f64, sy: f64);
    fn cairo_bridge_rotate(cr: *mut c_void, angle: f64);
}

unsafe extern "C" fn surface_finalizer(ptr: *mut c_void, _ud: *mut c_void) {
    if !ptr.is_null() {
        cairo_bridge_surface_destroy(ptr);
    }
}

unsafe extern "C" fn context_finalizer(ptr: *mut c_void, _ud: *mut c_void) {
    if !ptr.is_null() {
        cairo_bridge_destroy(ptr);
    }
}

fn status_message(status: c_int) -> String {
    let ptr = unsafe { cairo_bridge_status_to_string(status) };
    if ptr.is_null() {
        format!("cairo status {status}")
    } else {
        unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() }
    }
}

fn require_args(args: &[JsValue], count: usize, fn_name: &str) -> EngineResult<()> {
    if args.len() < count {
        return Err(EngineError::Status(
            GjsStatus::ErrInvalidArg,
            format!("{fn_name} requires at least {count} argument(s), got {}", args.len()),
        ));
    }
    Ok(())
}

fn build_format_enum(ctx: &EngineContext) -> EngineResult<JsValue> {
    let fmt = ctx.make_object()?;
    fmt.set_property("INVALID", &ctx.make_i32(-1)?)?;
    fmt.set_property("ARGB32", &ctx.make_i32(0)?)?;
    fmt.set_property("RGB24", &ctx.make_i32(1)?)?;
    fmt.set_property("A8", &ctx.make_i32(2)?)?;
    fmt.set_property("A1", &ctx.make_i32(3)?)?;
    fmt.set_property("RGB16_565", &ctx.make_i32(4)?)?;
    fmt.set_property("RGB30", &ctx.make_i32(5)?)?;
    Ok(fmt)
}

fn build_image_surface_ctor(ctx: &EngineContext) -> EngineResult<JsValue> {
    let proto_handle = Rc::new(Cell::new(GJS_VALUE_HANDLE_INVALID));
    let proto_for_ctor = proto_handle.clone();

    let ctor = ctx.make_function("ImageSurface", move |inv| {
        require_args(&inv.args, 3, "Cairo.ImageSurface")?;
        let format = inv.args[0].as_i32()?;
        let width = inv.args[1].as_i32()?;
        let height = inv.args[2].as_i32()?;
        if width < 0 || height < 0 {
            return Err(EngineError::Status(
                GjsStatus::ErrInvalidArg,
                format!("Cairo.ImageSurface: invalid dimensions {width}x{height}"),
            ));
        }
        let surf = unsafe { cairo_bridge_image_surface_create(format, width, height) };
        let status = unsafe { cairo_bridge_surface_status(surf) };
        if surf.is_null() || status != 0 {
            unsafe { cairo_bridge_surface_destroy(surf) };
            return Err(EngineError::Status(
                GjsStatus::ErrException,
                format!("Cairo.ImageSurface failed: {}", status_message(status)),
            ));
        }

        let obj = unsafe {
            inv.ctx.make_native_object(
                CLASS_TAG_CAIRO_SURFACE,
                surf,
                Some(surface_finalizer),
                std::ptr::null_mut(),
            )?
        };
        let ph = proto_for_ctor.get();
        if ph != GJS_VALUE_HANDLE_INVALID {
            let proto = inv.ctx.wrap_retained(ph)?;
            inv.ctx.set_prototype(&obj, &proto)?;
        }
        Ok(obj)
    })?;

    let proto = ctor.get_property("prototype")?;
    // Keep handle alive in the adapter handle table without holding Rc<ContextInner>.
    proto_handle.set(proto.clone().into_raw());

    let get_width = ctx.make_function("getWidth", |inv| {
        let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_CAIRO_SURFACE)?;
        inv.ctx.make_i32(unsafe { cairo_bridge_image_surface_get_width(ptr) })
    })?;
    proto.set_property("getWidth", &get_width)?;

    let get_height = ctx.make_function("getHeight", |inv| {
        let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_CAIRO_SURFACE)?;
        inv.ctx.make_i32(unsafe { cairo_bridge_image_surface_get_height(ptr) })
    })?;
    proto.set_property("getHeight", &get_height)?;

    let get_stride = ctx.make_function("getStride", |inv| {
        let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_CAIRO_SURFACE)?;
        inv.ctx.make_i32(unsafe { cairo_bridge_image_surface_get_stride(ptr) })
    })?;
    proto.set_property("getStride", &get_stride)?;

    let get_format = ctx.make_function("getFormat", |inv| {
        let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_CAIRO_SURFACE)?;
        inv.ctx.make_i32(unsafe { cairo_bridge_image_surface_get_format(ptr) })
    })?;
    proto.set_property("getFormat", &get_format)?;

    let flush = ctx.make_function("flush", |inv| {
        let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_CAIRO_SURFACE)?;
        unsafe { cairo_bridge_surface_flush(ptr) };
        inv.ctx.undefined()
    })?;
    proto.set_property("flush", &flush)?;

    let finish = ctx.make_function("finish", |inv| {
        let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_CAIRO_SURFACE)?;
        unsafe { cairo_bridge_surface_finish(ptr) };
        inv.ctx.undefined()
    })?;
    proto.set_property("finish", &finish)?;

    let write_to_png = ctx.make_function("writeToPNG", |inv| {
        require_args(&inv.args, 1, "ImageSurface.writeToPNG")?;
        let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_CAIRO_SURFACE)?;
        let filename = inv.args[0].to_js_string()?;
        let c_filename = CString::new(filename).map_err(|_| {
            EngineError::Status(
                GjsStatus::ErrInvalidArg,
                "ImageSurface.writeToPNG: filename contains interior NUL".into(),
            )
        })?;
        let status = unsafe { cairo_bridge_surface_write_to_png(ptr, c_filename.as_ptr()) };
        if status != 0 {
            return Err(EngineError::Status(
                GjsStatus::ErrException,
                format!("ImageSurface.writeToPNG failed: {}", status_message(status)),
            ));
        }
        inv.ctx.undefined()
    })?;
    proto.set_property("writeToPNG", &write_to_png)?;

    let get_pixel_rgba = ctx.make_function("getPixelRGBA", |inv| {
        require_args(&inv.args, 2, "ImageSurface.getPixelRGBA")?;
        let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_CAIRO_SURFACE)?;
        let x = inv.args[0].as_i32()?;
        let y = inv.args[1].as_i32()?;
        let (mut r, mut g, mut b, mut a) = (0u8, 0u8, 0u8, 0u8);
        let ok = unsafe {
            cairo_bridge_image_surface_get_pixel_rgba(ptr, x, y, &mut r, &mut g, &mut b, &mut a)
        };
        if !ok {
            return Err(EngineError::Status(
                GjsStatus::ErrInvalidArg,
                format!("ImageSurface.getPixelRGBA({x}, {y}): pixel out of bounds or unsupported format"),
            ));
        }
        let arr = inv.ctx.make_array(4)?;
        arr.array_set(0, &inv.ctx.make_i32(r as i32)?)?;
        arr.array_set(1, &inv.ctx.make_i32(g as i32)?)?;
        arr.array_set(2, &inv.ctx.make_i32(b as i32)?)?;
        arr.array_set(3, &inv.ctx.make_i32(a as i32)?)?;
        Ok(arr)
    })?;
    proto.set_property("getPixelRGBA", &get_pixel_rgba)?;

    let get_data = ctx.make_function("getData", |inv| {
        let ptr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_CAIRO_SURFACE)?;
        let mut len: usize = 0;
        let data_ptr = unsafe { cairo_bridge_image_surface_get_data(ptr, &mut len) };
        if data_ptr.is_null() {
            return Err(EngineError::Status(
                GjsStatus::ErrException,
                "ImageSurface.getData: surface has no accessible pixel buffer".into(),
            ));
        }
        let bytes = unsafe { std::slice::from_raw_parts(data_ptr, len) };
        if inv.ctx.info().has_typed_arrays() {
            inv.ctx.make_uint8_array(bytes)
        } else {
            let arr = inv.ctx.make_array(len)?;
            for (i, &byte) in bytes.iter().enumerate() {
                arr.array_set(i, &inv.ctx.make_i32(byte as i32)?)?;
            }
            let u8_ctor = inv.ctx.global()?.get_property("Uint8Array")?;
            inv.ctx.construct(&u8_ctor, &[&arr])
        }
    })?;
    proto.set_property("getData", &get_data)?;

    Ok(ctor)
}

fn build_context_ctor(ctx: &EngineContext) -> EngineResult<JsValue> {
    let proto_handle = Rc::new(Cell::new(GJS_VALUE_HANDLE_INVALID));
    let proto_for_ctor = proto_handle.clone();

    let ctor = ctx.make_function("Context", move |inv| {
        require_args(&inv.args, 1, "Cairo.Context")?;
        let surf_ptr = inv
            .ctx
            .get_native_ptr(&inv.args[0], CLASS_TAG_CAIRO_SURFACE)?;
        let cr = unsafe { cairo_bridge_create(surf_ptr) };
        let status = unsafe { cairo_bridge_status(cr) };
        if cr.is_null() || status != 0 {
            unsafe { cairo_bridge_destroy(cr) };
            return Err(EngineError::Status(
                GjsStatus::ErrException,
                format!("Cairo.Context failed: {}", status_message(status)),
            ));
        }

        let obj = unsafe {
            inv.ctx.make_native_object(
                CLASS_TAG_CAIRO_CONTEXT,
                cr,
                Some(context_finalizer),
                std::ptr::null_mut(),
            )?
        };
        let ph = proto_for_ctor.get();
        if ph != GJS_VALUE_HANDLE_INVALID {
            let proto = inv.ctx.wrap_retained(ph)?;
            inv.ctx.set_prototype(&obj, &proto)?;
        }
        Ok(obj)
    })?;

    let proto = ctor.get_property("prototype")?;
    proto_handle.set(proto.clone().into_raw());

    macro_rules! cr_method_0 {
        ($name:expr, $c_fn:ident) => {{
            let f = ctx.make_function($name, |inv| {
                let cr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_CAIRO_CONTEXT)?;
                unsafe { $c_fn(cr) };
                inv.ctx.undefined()
            })?;
            proto.set_property($name, &f)?;
        }};
    }

    macro_rules! cr_method_1 {
        ($name:expr, $c_fn:ident) => {{
            let f = ctx.make_function($name, |inv| {
                require_args(&inv.args, 1, concat!("Context.", $name))?;
                let cr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_CAIRO_CONTEXT)?;
                let a0 = inv.args[0].as_f64()?;
                unsafe { $c_fn(cr, a0) };
                inv.ctx.undefined()
            })?;
            proto.set_property($name, &f)?;
        }};
    }

    macro_rules! cr_method_2 {
        ($name:expr, $c_fn:ident) => {{
            let f = ctx.make_function($name, |inv| {
                require_args(&inv.args, 2, concat!("Context.", $name))?;
                let cr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_CAIRO_CONTEXT)?;
                let a0 = inv.args[0].as_f64()?;
                let a1 = inv.args[1].as_f64()?;
                unsafe { $c_fn(cr, a0, a1) };
                inv.ctx.undefined()
            })?;
            proto.set_property($name, &f)?;
        }};
    }

    macro_rules! cr_method_3 {
        ($name:expr, $c_fn:ident) => {{
            let f = ctx.make_function($name, |inv| {
                require_args(&inv.args, 3, concat!("Context.", $name))?;
                let cr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_CAIRO_CONTEXT)?;
                let a0 = inv.args[0].as_f64()?;
                let a1 = inv.args[1].as_f64()?;
                let a2 = inv.args[2].as_f64()?;
                unsafe { $c_fn(cr, a0, a1, a2) };
                inv.ctx.undefined()
            })?;
            proto.set_property($name, &f)?;
        }};
    }

    macro_rules! cr_method_4 {
        ($name:expr, $c_fn:ident) => {{
            let f = ctx.make_function($name, |inv| {
                require_args(&inv.args, 4, concat!("Context.", $name))?;
                let cr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_CAIRO_CONTEXT)?;
                let a0 = inv.args[0].as_f64()?;
                let a1 = inv.args[1].as_f64()?;
                let a2 = inv.args[2].as_f64()?;
                let a3 = inv.args[3].as_f64()?;
                unsafe { $c_fn(cr, a0, a1, a2, a3) };
                inv.ctx.undefined()
            })?;
            proto.set_property($name, &f)?;
        }};
    }

    macro_rules! cr_method_5 {
        ($name:expr, $c_fn:ident) => {{
            let f = ctx.make_function($name, |inv| {
                require_args(&inv.args, 5, concat!("Context.", $name))?;
                let cr = inv.ctx.get_native_ptr(&inv.this_val, CLASS_TAG_CAIRO_CONTEXT)?;
                let a0 = inv.args[0].as_f64()?;
                let a1 = inv.args[1].as_f64()?;
                let a2 = inv.args[2].as_f64()?;
                let a3 = inv.args[3].as_f64()?;
                let a4 = inv.args[4].as_f64()?;
                unsafe { $c_fn(cr, a0, a1, a2, a3, a4) };
                inv.ctx.undefined()
            })?;
            proto.set_property($name, &f)?;
        }};
    }

    cr_method_3!("setSourceRGB", cairo_bridge_set_source_rgb);
    cr_method_4!("setSourceRGBA", cairo_bridge_set_source_rgba);
    cr_method_1!("setLineWidth", cairo_bridge_set_line_width);
    cr_method_4!("rectangle", cairo_bridge_rectangle);
    cr_method_5!("arc", cairo_bridge_arc);
    cr_method_2!("moveTo", cairo_bridge_move_to);
    cr_method_2!("lineTo", cairo_bridge_line_to);
    cr_method_0!("closePath", cairo_bridge_close_path);
    cr_method_0!("fill", cairo_bridge_fill);
    cr_method_0!("fillPreserve", cairo_bridge_fill_preserve);
    cr_method_0!("stroke", cairo_bridge_stroke);
    cr_method_0!("strokePreserve", cairo_bridge_stroke_preserve);
    cr_method_0!("paint", cairo_bridge_paint);
    cr_method_0!("save", cairo_bridge_save);
    cr_method_0!("restore", cairo_bridge_restore);
    cr_method_2!("translate", cairo_bridge_translate);
    cr_method_2!("scale", cairo_bridge_scale);
    cr_method_1!("rotate", cairo_bridge_rotate);

    Ok(ctor)
}

/// Build the GJS-compatible `cairo` module object (`Format`, `ImageSurface`, `Context`).
pub fn build_cairo_module(ctx: &EngineContext) -> EngineResult<JsValue> {
    let module = ctx.make_object()?;
    let format = build_format_enum(ctx)?;
    let image_surface = build_image_surface_ctor(ctx)?;
    let context = build_context_ctor(ctx)?;

    module.set_property("Format", &format)?;
    module.set_property("ImageSurface", &image_surface)?;
    module.set_property("Context", &context)?;

    Ok(module)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gjs_engine_abi::{AdapterLibrary, EngineRuntime};
    use std::path::PathBuf;

    fn adapter_path(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../build/adapters")
            .join(name)
    }

    fn run_cairo_smoke(so_name: &str, png_name: &str) {
        let lib = AdapterLibrary::load(adapter_path(so_name)).expect("load adapter");
        let rt = EngineRuntime::new(lib, 0, false).expect("create runtime");
        let ctx = rt.create_context().expect("create context");

        let cairo = build_cairo_module(&ctx).expect("build_cairo_module");
        ctx.global()
            .unwrap()
            .set_property("Cairo", &cairo)
            .expect("set global Cairo");

        let png_path = std::env::temp_dir().join(png_name);
        let _ = std::fs::remove_file(&png_path);
        let png_str = png_path.to_string_lossy().replace('\\', "\\\\").replace('\'', "\\'");

        let script = format!(
            r#"
            if (Cairo.Format.INVALID !== -1) throw new Error('bad INVALID');
            if (Cairo.Format.ARGB32 !== 0) throw new Error('bad ARGB32');
            if (Cairo.Format.RGB24 !== 1) throw new Error('bad RGB24');
            if (Cairo.Format.A8 !== 2) throw new Error('bad A8');
            if (Cairo.Format.A1 !== 3) throw new Error('bad A1');
            if (Cairo.Format.RGB16_565 !== 4) throw new Error('bad RGB16_565');
            if (Cairo.Format.RGB30 !== 5) throw new Error('bad RGB30');

            const surface = new Cairo.ImageSurface(Cairo.Format.ARGB32, 32, 24);
            if (!(surface instanceof Cairo.ImageSurface)) throw new Error('instanceof ImageSurface');
            if (surface.getWidth() !== 32) throw new Error('width');
            if (surface.getHeight() !== 24) throw new Error('height');
            if (surface.getStride() !== 128) throw new Error('stride');
            if (surface.getFormat() !== Cairo.Format.ARGB32) throw new Error('format');

            const cr = new Cairo.Context(surface);
            if (!(cr instanceof Cairo.Context)) throw new Error('instanceof Context');

            // Paint solid blue background
            cr.setSourceRGB(0, 0, 1);
            cr.paint();

            // Draw red rectangle at (4, 4, 10, 10)
            cr.save();
            cr.translate(4, 4);
            cr.setSourceRGBA(1, 0, 0, 1);
            cr.rectangle(0, 0, 10, 10);
            cr.fillPreserve();
            cr.setLineWidth(1);
            cr.setSourceRGB(0, 1, 0);
            cr.stroke();
            cr.restore();

            // Draw a small path + arc without errors
            cr.moveTo(20, 2);
            cr.lineTo(28, 2);
            cr.closePath();
            cr.strokePreserve();
            cr.arc(24, 16, 4, 0, Math.PI * 2);
            cr.scale(1, 1);
            cr.rotate(0);
            cr.fill();

            surface.flush();
            const redPx = surface.getPixelRGBA(8, 8);
            const bluePx = surface.getPixelRGBA(0, 0);
            const data = surface.getData();
            if (!(data instanceof Uint8Array) || data.length !== 128 * 24) {{
                throw new Error('bad getData length: ' + data.length);
            }}

            surface.writeToPNG('{png_str}');
            surface.finish();
            JSON.stringify({{ redPx, bluePx }});
            "#
        );

        let res = ctx.eval_script(&script, "cairo_smoke.js").expect("eval cairo script");
        let s = res.as_string().expect("result string");
        assert_eq!(s, r#"{"redPx":[255,0,0,255],"bluePx":[0,0,255,255]}"#);

        let png_bytes = std::fs::read(&png_path).expect("read written PNG");
        assert!(png_bytes.len() > 32, "PNG file too small");
        assert_eq!(&png_bytes[..8], b"\x89PNG\r\n\x1a\n", "invalid PNG magic header");
        let _ = std::fs::remove_file(&png_path);

        // Ensure GC finalizers run cleanly
        ctx.gc(true).expect("gc");
    }

    #[test]
    fn cairo_smoke_v8() {
        run_cairo_smoke("libgjs_adapter_v8.so", "gjs_v8_cairo_unit_v8.png");
    }

    #[test]
    fn cairo_smoke_spidermonkey() {
        run_cairo_smoke("libgjs_adapter_spidermonkey.so", "gjs_v8_cairo_unit_sm.png");
    }
}
