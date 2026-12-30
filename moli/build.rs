fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        // Strip leaves the original Mach-O export trie allocation in place.
        // Limit exports at link time for the CLI alone.
        println!("cargo::rustc-link-arg-bin=moli=-Wl,-exported_symbol,__mh_execute_header");
    }
}
