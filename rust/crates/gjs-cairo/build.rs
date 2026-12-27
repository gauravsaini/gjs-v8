use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=c_src/cairo_bridge.h");
    println!("cargo:rerun-if-changed=c_src/cairo_bridge.c");

    let cflags_out = Command::new("pkg-config")
        .args(["--cflags", "cairo", "cairo-gobject"])
        .output()
        .expect("pkg-config --cflags cairo cairo-gobject failed");
    assert!(
        cflags_out.status.success(),
        "pkg-config --cflags failed: {}",
        String::from_utf8_lossy(&cflags_out.stderr)
    );
    let cflags_str = String::from_utf8(cflags_out.stdout).unwrap();
    let cflags: Vec<&str> = cflags_str.split_whitespace().collect();

    let libs_out = Command::new("pkg-config")
        .args(["--libs", "cairo", "cairo-gobject"])
        .output()
        .expect("pkg-config --libs cairo cairo-gobject failed");
    assert!(
        libs_out.status.success(),
        "pkg-config --libs failed: {}",
        String::from_utf8_lossy(&libs_out.stderr)
    );
    let libs_str = String::from_utf8(libs_out.stdout).unwrap();

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let obj_path = out_dir.join("cairo_bridge.o");
    let lib_path = out_dir.join("libcairo_bridge.a");

    let mut cc = Command::new("gcc");
    cc.args([
        "-std=gnu11",
        "-fPIC",
        "-O2",
        "-Wall",
        "-Wextra",
        "-Wno-unused-parameter",
        "-c",
    ]);
    cc.args(&cflags);
    cc.arg("c_src/cairo_bridge.c");
    cc.arg("-o");
    cc.arg(&obj_path);
    let status = cc.status().expect("failed to invoke gcc");
    assert!(status.success(), "gcc failed compiling cairo_bridge.c");

    let ar_status = Command::new("ar")
        .args(["rcs"])
        .arg(&lib_path)
        .arg(&obj_path)
        .status()
        .expect("failed to invoke ar");
    assert!(ar_status.success(), "ar failed archiving libcairo_bridge.a");

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=cairo_bridge");

    for token in libs_str.split_whitespace() {
        if let Some(dir) = token.strip_prefix("-L") {
            println!("cargo:rustc-link-search=native={dir}");
        } else if let Some(lib) = token.strip_prefix("-l") {
            println!("cargo:rustc-link-lib={lib}");
        }
    }
}
