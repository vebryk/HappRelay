fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // native-windows-gui can link GetWindowSubclass, which requires Common Controls 6.
        println!("cargo:rustc-link-arg-bin=pulse=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bin=pulse=/MANIFESTDEPENDENCY:type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
        );
    }
}
