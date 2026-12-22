use flate2::read::GzDecoder;
use gl_generator::{Api, Fallbacks, Profile, Registry, StaticStructGenerator};
use sha2::{Digest, Sha256};
use std::env;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

const RELEASE: &str = "moli-145.0.7632.116-2";

fn download(target: &str, archive: &Path) {
    let (platform, expected) = match target {
        "x86_64-unknown-linux-gnu" => (
            "linux-amd64",
            "6792af6818bfefb3a32a9e6c8c226ba1359ad48861a3dc1f2dd7a7c94e60f81d",
        ),
        "aarch64-unknown-linux-gnu" => (
            "linux-arm64",
            "3bc280260581789d007ffc3916af4183656e7b35b1053ed8647d98a1af7aa92e",
        ),
        "armv7-unknown-linux-gnueabihf" => (
            "linux-armv7",
            "f0a537c5dfcf5cb4d41f219c56fb5c0bd4b431df9d0dc73628954ca43e9b5885",
        ),
        "x86_64-pc-windows-msvc" => (
            "windows-amd64",
            "aaa288e95a57d0cbadaa8a6fef35bcb7f11deccbba6b7f73b21a9164b7f8709e",
        ),
        "aarch64-pc-windows-msvc" => (
            "windows-arm64",
            "ee3dca08d67041e37945385855b02bf41e5ac4e63be6981089f4f7228c8907a1",
        ),
        "x86_64-apple-darwin" => (
            "mac-amd64",
            "e85b40b11188eec4a3341ec87d5dd1fa8aae8c21d381b05c7acdd542ec423d0b",
        ),
        "aarch64-apple-darwin" => (
            "mac-arm64",
            "024b48aec42dc701ee7eaa1166d4383746e2cf39b2c2c71dfa508a04c76a0220",
        ),
        _ => {
            panic!("No ANGLE archive for {target}. Set MOLI_ANGLE_ARCHIVE to a local static build.")
        }
    };
    let url = format!(
        "https://github.com/lexmount/angle/releases/download/{RELEASE}/moli-angle-{platform}.gz"
    );
    let output = Command::new("curl")
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--retry",
            "3",
            &url,
        ])
        .stderr(std::process::Stdio::inherit())
        .output()
        .expect("curl is needed to download ANGLE, or set MOLI_ANGLE_ARCHIVE");
    assert!(output.status.success(), "Failed to fetch {url}");
    assert_eq!(
        format!("{:x}", Sha256::digest(&output.stdout)),
        expected,
        "Bad ANGLE checksum for {target}"
    );
    let mut decoder = GzDecoder::new(&output.stdout[..]);
    io::copy(&mut decoder, &mut File::create(archive).unwrap()).unwrap();
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=MOLI_ANGLE_ARCHIVE");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    Registry::new(
        Api::Gles2,
        (3, 0),
        Profile::Core,
        Fallbacks::None,
        ["GL_OES_vertex_array_object"],
    )
    .write_bindings(
        StaticStructGenerator,
        &mut File::create(out.join("gles.rs")).unwrap(),
    )
    .unwrap();
    let target = env::var("TARGET").unwrap();
    let archive = out.join(if target.ends_with("-msvc") {
        "moli_angle.lib"
    } else {
        "libmoli_angle.a"
    });
    if let Some(path) = env::var_os("MOLI_ANGLE_ARCHIVE") {
        println!("cargo:rerun-if-changed={}", Path::new(&path).display());
        fs::copy(path, archive).expect("Could not copy MOLI_ANGLE_ARCHIVE");
    } else {
        download(&target, &archive);
    }
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=moli_angle");
    let libs: &[&str] = match env::var("CARGO_CFG_TARGET_OS").unwrap().as_str() {
        "linux" => &["stdc++", "atomic", "dl"],
        "macos" => &[
            "c++",
            "objc",
            "framework=Metal",
            "framework=QuartzCore",
            "framework=IOSurface",
            "framework=IOKit",
            "framework=CoreGraphics",
            "framework=CoreFoundation",
            "framework=Foundation",
            "framework=Cocoa",
        ],
        "windows" => &[
            "synchronization",
            "dxgi",
            "dxguid",
            "gdi32",
            "setupapi",
            "user32",
            "cfgmgr32",
            "advapi32",
        ],
        _ => panic!("Unsupported ANGLE platform {target}"),
    };
    for lib in libs {
        println!("cargo:rustc-link-lib={lib}");
    }
}
