//! The system libraries a static FFmpeg needs that neither vcpkg nor `ffmpeg-sys-next` names.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    for lib in [
        // Media Foundation and DirectShow ids, Windows' own encoders
        "mfplat", "mfuuid", "strmiids", "oleaut32", "shlwapi", "shell32", "advapi32", "gdi32",
        // libass finds system fonts through DirectWrite
        "dwrite",
    ] {
        println!("cargo:rustc-link-lib=dylib={lib}");
    }
}
