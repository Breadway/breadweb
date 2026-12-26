fn main() {
    // libcef.so sits next to the program.
    println!("cargo::rustc-link-arg-bins=-Wl,-rpath,$ORIGIN");
    slint_build::compile("ui/app.slint").expect("ui/app.slint does not compile");
}
