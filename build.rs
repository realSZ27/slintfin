fn main() {
    println!(
        "cargo:rustc-link-search=native={}/libs",
        std::env::var("CARGO_MANIFEST_DIR").unwrap()
    );
    slint_build::compile(".").expect("Slint build failed");

    // The icon and name that Windows shows for the exe.
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() == "windows" {
        println!("cargo:rerun-if-changed=packaging/slintfin.ico");
        winresource::WindowsResource::new()
            .set_icon("packaging/slintfin.ico")
            .set("ProductName", "Slintfin")
            .set("FileDescription", "Slintfin")
            .compile()
            .expect("Adding the icon failed");
    }
}
