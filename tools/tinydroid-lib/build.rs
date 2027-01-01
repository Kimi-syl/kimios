fn main() {
    // tinydroid-core uses 128-bit atomics; on Linux/glibc those live in
    // libatomic (upstream's host crate gets this from its own build setup).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-link-lib=atomic");
    }
}
