use std::path::Path;

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is unset");
    let dist = Path::new(&manifest_dir).join("frontend").join("dist");
    std::fs::create_dir_all(&dist)
        .unwrap_or_else(|err| panic!("Failed to create {}: {err}", dist.display()));

    println!("cargo:rerun-if-changed=frontend/dist");
    if std::env::var_os("CARGO_FEATURE_QDMI").is_some()
        && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux")
    {
        link_qdmi_driver();
    }
}

fn link_qdmi_driver() {
    println!("cargo:rerun-if-env-changed=QDMI_DRIVER_LIB_DIR");
    println!("cargo:rerun-if-env-changed=QDMI_DRIVER_LIB_NAME");
    let dir = std::env::var("QDMI_DRIVER_LIB_DIR")
        .expect("Set QDMI_DRIVER_LIB_DIR to the directory containing the QDMI 1.4 driver library");
    let name = std::env::var("QDMI_DRIVER_LIB_NAME")
        .expect("Set QDMI_DRIVER_LIB_NAME to the QDMI driver library name without lib or .so");
    let dir = Path::new(&dir);
    let lib = dir.join(format!("lib{name}.so"));
    assert!(dir.is_absolute(), "QDMI_DRIVER_LIB_DIR must be absolute");
    assert!(
        lib.is_file(),
        "Missing QDMI driver library {}",
        lib.display()
    );
    println!("cargo:rerun-if-changed={}", lib.display());
    println!("cargo:rustc-link-search=native={}", dir.display());
    println!("cargo:rustc-link-lib=dylib={name}");
}
