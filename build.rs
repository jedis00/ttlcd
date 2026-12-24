// Windows GNU builds link with Rust's self-contained MinGW, which lacks a few system import
// libraries used by the GUI stack (shlwapi, dwmapi, ...). Copy just those import libraries
// (CRT-neutral) from a MinGW installation into OUT_DIR and add it to the search path.
use std::path::PathBuf;
use std::process::Command;

const LIBS: &[&str] = &["shlwapi", "dwmapi", "uxtheme", "imm32", "propsys", "version", "hid", "setupapi", "comctl32"];

fn mingw_lib_dir() -> Option<PathBuf> {
    if let Ok(d) = std::env::var("MINGW_LIB_DIR") {
        return Some(d.into());
    }
    for gcc in ["x86_64-w64-mingw32-gcc", "gcc"] {
        if let Ok(o) = Command::new(gcc).arg("-print-file-name=libshlwapi.a").output() {
            let p = PathBuf::from(String::from_utf8_lossy(&o.stdout).trim());
            if p.is_absolute() && p.is_file() {
                return p.parent().map(|p| p.to_path_buf());
            }
        }
    }
    None
}

/// Compiles assets/ttlcd.rc (the app icon) with MinGW's windres and links it into both exes,
/// so Explorer, the taskbar and docks show the icon.
fn icon_resource() {
    println!("cargo:rerun-if-changed=assets/ttlcd.rc");
    println!("cargo:rerun-if-changed=assets/ttlcd.ico");
    let obj = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("ttlcd_icon.o");
    for windres in ["x86_64-w64-mingw32-windres", "windres"] {
        let ok = Command::new(windres)
            .args(["-I", "assets", "assets/ttlcd.rc", "-O", "coff", "-o"])
            .arg(&obj)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            println!("cargo:rustc-link-arg-bins={}", obj.display());
            return;
        }
    }
    println!("cargo:warning=windres not found; the exe is built without its icon");
}

fn main() {
    println!("cargo:rerun-if-env-changed=MINGW_LIB_DIR");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os == "windows" {
        // ttlcd-cli shares main.rs; the last subsystem flag wins, so it links as a console program
        if env == "gnu" {
            println!("cargo:rustc-link-arg-bin=ttlcd-cli=-Wl,--subsystem,console");
        } else {
            println!("cargo:rustc-link-arg-bin=ttlcd-cli=/SUBSYSTEM:CONSOLE");
        }
    }
    if os == "windows" && env == "gnu" {
        icon_resource();
    }
    if os != "windows" || env != "gnu" {
        return;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("implibs");
    let _ = std::fs::create_dir_all(&out);
    match mingw_lib_dir() {
        Some(dir) => {
            for l in LIBS {
                let f = format!("lib{l}.a");
                let _ = std::fs::copy(dir.join(&f), out.join(&f));
            }
            println!("cargo:rustc-link-search=native={}", out.display());
        }
        None => println!("cargo:warning=MinGW import libraries not found; set MINGW_LIB_DIR if linking fails"),
    }
}
