fn main() {
    println!(
        "cargo:rustc-link-search=native={}/libs",
        std::env::var("CARGO_MANIFEST_DIR").unwrap()
    );
    slint_build::compile(".").expect("Slint build failed");
}
