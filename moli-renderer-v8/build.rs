// The pinned v8 crate ships its generated public headers and handle helpers
// but does not publish an include directory as Cargo links metadata.
use std::path::{Path, PathBuf};
use std::{env, fs, process::Command};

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
    let (root, features) = v8_headers();
    let enabled = |name: &str| features.trim().split(',').any(|feature| feature == name);
    // Mirror the fork's public header ABI in build_moli_v8_ext.
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .include(&root)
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

// Running metadata on the entire workspace would require every member's
// dev-dependencies even for a plain CLI build. Resolve just moli-v8-init,
// which selects the target ABI, using the same V8 patch and locked versions.
// Only the private copy of the lockfile can be pruned by Cargo.
fn v8_headers() -> (PathBuf, String) {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let manifest: toml::Table = include_str!("../Cargo.toml").parse().unwrap();
    let mut patch = manifest["patch"]["crates-io"]["v8"].clone();
    if let Some(path) = patch.get_mut("path") {
        *path = workspace
            .join(path.as_str().unwrap())
            .to_str()
            .unwrap()
            .into();
    }
    let init = workspace.join("moli-v8-init");
    let probe = toml::toml! {
        [workspace]
        [package]
        name = "v8-headers"
        version = "0.0.0"
        edition = "2024"
        [lib]
        path = "lib.rs"
        [dependencies.moli-v8-init]
        path = (init.to_str().unwrap())
        [patch.crates-io]
        v8 = (patch)
    };
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("headers");
    fs::create_dir_all(&out).unwrap();
    let probe_path = out.join("Cargo.toml");
    fs::write(&probe_path, probe.to_string()).unwrap();
    fs::copy(workspace.join("Cargo.lock"), out.join("Cargo.lock")).unwrap();
    let cargo = |command: &str, args: &[&str]| {
        let result = Command::new(env::var_os("CARGO").unwrap())
            .args([command, "--offline", "--manifest-path"])
            .arg(&probe_path)
            .args(args)
            .arg(env::var_os("TARGET").unwrap())
            .output()
            .expect("locating V8 headers");
        assert!(
            result.status.success(),
            "cargo {command} for V8 headers: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        result.stdout
    };
    let metadata = cargo("metadata", &["--format-version=1", "--filter-platform"]);
    let metadata: serde_json::Value = serde_json::from_slice(&metadata).unwrap();
    let v8 = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "v8")
        .expect("moli-v8-init depends on v8");
    let manifest = Path::new(v8["manifest_path"].as_str().unwrap());

    // metadata merges features across targets even with --filter-platform.
    // In particular, musl must not inherit glibc's pointer compression.
    let features = cargo(
        "tree",
        &[
            "--locked",
            "--invert=v8",
            "--depth=0",
            "--format={f}",
            "--target",
        ],
    );
    (
        manifest.parent().unwrap().to_owned(),
        String::from_utf8(features).unwrap(),
    )
}
