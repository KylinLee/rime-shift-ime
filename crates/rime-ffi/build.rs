use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root");
    let rime_lib_dir = workspace_root.join("third_party").join("rime").join("dist").join("lib");
    let rime_dll = rime_lib_dir.join("rime.dll");

    println!("cargo:rustc-link-search=native={}", rime_lib_dir.display());
    println!("cargo:rustc-link-lib=dylib=rime");
    println!("cargo:rerun-if-changed={}", rime_dll.display());

    copy_runtime_dll(&rime_dll);
}

fn copy_runtime_dll(rime_dll: &Path) {
    let Ok(out_dir) = env::var("OUT_DIR") else {
        return;
    };
    let out_dir = PathBuf::from(out_dir);
    let Some(profile_dir) = out_dir.ancestors().nth(3) else {
        return;
    };

    for destination_dir in [profile_dir.to_path_buf(), profile_dir.join("deps")] {
        if let Err(error) = fs::create_dir_all(&destination_dir) {
            println!("cargo:warning=could not create {}: {error}", destination_dir.display());
            continue;
        }
        let destination = destination_dir.join("rime.dll");
        if let Err(error) = fs::copy(rime_dll, &destination) {
            println!(
                "cargo:warning=could not copy rime.dll to {}: {error}",
                destination.display()
            );
        }
    }
}
