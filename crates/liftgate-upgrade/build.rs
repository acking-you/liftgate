fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!(
        "cargo:rustc-env=LIFTGATE_BUILD_TARGET={}",
        std::env::var("TARGET").expect("Cargo sets TARGET")
    );
}
