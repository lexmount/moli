fn main() {
    println!("cargo:rerun-if-env-changed=MOLIO_ENGINE_DIR");
    let dir = std::env::var("MOLIO_ENGINE_DIR").expect("run gpui/build.sh to link Molio");
    println!("cargo:rustc-link-search=native={dir}");
    println!("cargo:rerun-if-changed={dir}/libmolio_engine.so");
    napi_build_ohos::setup();
    println!("cargo:rustc-link-lib=dylib=c++_shared");
}
