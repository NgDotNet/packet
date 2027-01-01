fn main() {
    println!("cargo:rerun-if-changed=../../packaging/packet.ico");
    // Windows gives the main thread 1 MB; macOS and Linux give 8 MB.
    #[cfg(all(windows, target_env = "msvc"))]
    println!("cargo:rustc-link-arg-bins=/STACK:8388608");
    #[cfg(windows)]
    winresource::WindowsResource::new().set_icon("../../packaging/packet.ico").set("ProductName", "Packet CLI").compile().expect("embed Windows resources");
}
