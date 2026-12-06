fn main() {
    println!(
        "cargo:rustc-env=FLICK_ARCH={}",
        std::env::var("CARGO_CFG_TARGET_ARCH").unwrap()
    );
    slint_build::compile("ui/app.slint").expect("compile ui/app.slint");
}
