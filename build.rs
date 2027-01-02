fn main() {
    // libcef.so sits next to the program in a build tree, or in the
    // bakery-installed data directory at $prefix/share/breadweb.
    println!("cargo::rustc-link-arg-bins=-Wl,-rpath,$ORIGIN");
    println!("cargo::rustc-link-arg-bins=-Wl,-rpath,$ORIGIN/../share/breadweb");
    let ui = std::env::var("DEP_BREAD_UI_UI_PATH").expect("bread-ui path");
    let config = slint_build::CompilerConfiguration::new().with_library_paths(
        [("bread-ui".into(), std::path::PathBuf::from(ui))]
            .into_iter()
            .collect(),
    );
    slint_build::compile_with_config("ui/app.slint", config)
        .expect("ui/app.slint does not compile");
}
