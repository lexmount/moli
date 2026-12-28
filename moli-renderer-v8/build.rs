// The pinned v8 crate ships its generated public headers and handle helpers
// but does not publish an include directory as Cargo links metadata.
use std::path::PathBuf;
use std::{env, process::Command};

fn main() {
    let sources = [
        "src/native_bridge/collections/static_node_list.cc",
        "src/native_bridge/node_wrapper.cc",
    ];
    for source in sources {
        println!("cargo:rerun-if-changed={source}");
    }
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=../Cargo.toml");
    println!("cargo:rerun-if-changed=../Cargo.lock");
    println!("cargo:rerun-if-changed=../moli-v8-init/Cargo.toml");
    // Use the exact source selected by Cargo, including a workspace patch
    // or vendor override. The dependency resolver runs offline and never
    // updates the lockfile. No assumption about the layout of CARGO_HOME.
    let result = Command::new(env::var_os("CARGO").unwrap())
        .args([
            "metadata",
            "--format-version=1",
            "--offline",
            "--locked",
            "--filter-platform",
        ])
        .arg(env::var_os("TARGET").unwrap())
        .output()
        .expect("locating V8 headers");
    assert!(
        result.status.success(),
        "cargo metadata: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let metadata: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    let packages = metadata["packages"].as_array().unwrap();
    let nodes = metadata["resolve"]["nodes"].as_array().unwrap();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let renderer = packages
        .iter()
        .find(|p| p["manifest_path"] == path.to_str().unwrap())
        .expect("renderer manifest");
    let node_for = |id: &serde_json::Value| nodes.iter().find(|node| node["id"] == *id).unwrap();
    let dependency = node_for(&renderer["id"])["deps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == "v8")
        .expect("direct v8 dependency");
    let id = &dependency["pkg"];
    let package = packages.iter().find(|p| &p["id"] == id).unwrap();
    let manifest = PathBuf::from(package["manifest_path"].as_str().unwrap());
    let root = manifest.parent().unwrap();
    let feature_list = node_for(id)["features"].as_array().unwrap();
    let enabled = |name: &str| feature_list.iter().any(|feature| feature == name);
    // Mirror the fork's public header ABI in build_moli_v8_ext.
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .include(root)
        .include(root.join("gen/include"))
        .std(
            if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
                "c++23"
            } else {
                "c++20"
            },
        )
        .files(sources)
        .warnings(false);
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        build.prefer_clang_cl_over_msvc(true);
    }
    if enabled("v8_enable_pointer_compression") {
        let cage = if enabled("v8_enable_multi_cage") {
            "V8_COMPRESS_POINTERS_IN_MULTIPLE_CAGES"
        } else {
            "V8_COMPRESS_POINTERS_IN_SHARED_CAGE"
        };
        build
            .define("V8_COMPRESS_POINTERS", None)
            .define(cage, None)
            .define("V8_31BIT_SMIS_ON_64BIT_ARCH", None);
    }
    if enabled("v8_enable_sandbox") {
        build.define("V8_ENABLE_SANDBOX", None);
    }
    if enabled("v8_enable_v8_checks") {
        build.define("V8_ENABLE_CHECKS", None);
    }
    // A local patch to the fork can change these without touching Cargo.lock.
    for header in [
        "src/support.h",
        "gen/include/v8-template.h",
        "gen/include/v8-object.h",
        "gen/include/v8-function-callback.h",
    ] {
        println!("cargo:rerun-if-changed={}", root.join(header).display());
    }
    build.compile("moli_v8_bindings");
}
