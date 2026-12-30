//! Gives the Windows program its icon. The linker takes the compiled resource as it is.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.res");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins={}/assets/icon.res", env!("CARGO_MANIFEST_DIR"));
    }
}
