fn main() {
    println!("cargo:rerun-if-changed=../../packaging/packet.ico");
    #[cfg(windows)]
    winresource::WindowsResource::new().set_icon("../../packaging/packet.ico").set("ProductName", "Packet CLI").compile().expect("embed Windows resources");
}
