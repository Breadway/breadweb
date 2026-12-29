fn main() {
    // libcef.so sits next to the program in a build tree, or in the
    // bakery-installed data directory at $prefix/share/breadweb.
    println!("cargo::rustc-link-arg-bins=-Wl,-rpath,$ORIGIN");
    println!("cargo::rustc-link-arg-bins=-Wl,-rpath,$ORIGIN/../share/breadweb");
    slint_build::compile("ui/app.slint").expect("ui/app.slint does not compile");
}
