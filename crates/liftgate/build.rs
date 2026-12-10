fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if matches!(std::env::var("CARGO_CFG_TARGET_ENV").as_deref(), Ok("msvc")) {
        // Debug gateway startup exceeds the default 1 MiB Windows main-thread stack.
        // Reserve extra address space for the shipped executables; keep the default commit size.
        println!("cargo::rustc-link-arg-bins=/STACK:4194304");
    }
}
