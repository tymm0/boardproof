fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // NNG's Windows IPC transport uses the security descriptor APIs.
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        println!("cargo:rustc-link-lib=advapi32");
    }
}
