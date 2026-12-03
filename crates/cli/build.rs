#![allow(missing_docs)]

fn main() {
    #[cfg(feature = "jit")]
    evm2_jit_build::emit();

    #[cfg(feature = "guillotine")]
    {
        println!("cargo:rerun-if-env-changed=GUILLOTINE_LIB_DIR");
        let lib_dir = std::env::var("GUILLOTINE_LIB_DIR").unwrap_or_else(|_| {
            let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
            let candidate = std::path::PathBuf::from(manifest_dir)
                .join("../../../guillotine/zig-out/lib");
            if candidate.exists() {
                candidate.canonicalize().unwrap().display().to_string()
            } else {
                panic!(
                    "GUILLOTINE_LIB_DIR is not set and {} does not exist. \
                     Build `zig build bench-evm2-bridge -Dcpu=native` in Guillotine and set GUILLOTINE_LIB_DIR.",
                    candidate.display()
                );
            }
        });
        println!("cargo:rustc-link-search=native={lib_dir}");
        println!("cargo:rustc-link-lib=dylib=guillotine_evm2bench");
        #[cfg(unix)]
        println!("cargo:rustc-link-arg=-Wl,-rpath,{lib_dir}");
    }
}
