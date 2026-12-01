fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=relay.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("relay.ico")
            .set("ProductName", "Pulse")
            .set("FileDescription", "Pulse")
            .compile()
            .expect("could not embed the Pulse icon");
    }
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // native-windows-gui can link GetWindowSubclass, which requires Common Controls 6.
        println!("cargo:rustc-link-arg-bin=pulse=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bin=pulse=/MANIFESTDEPENDENCY:type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
        );
    }
}
