use gl_generator::{Api, Fallbacks, Profile, Registry, StructGenerator};
use std::io::Write;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    Registry::new(
        Api::Gles2,
        (3, 0),
        Profile::Core,
        Fallbacks::None,
        ["GL_OES_vertex_array_object"],
    )
    .write_bindings(
        StructGenerator,
        &mut std::fs::File::create(out.join("gles.rs")).unwrap(),
    )
    .unwrap();
    // Use the Web IDL, not every native driver enum, for the JS surface.
    let mut constants = std::fs::File::create(out.join("constants.rs")).unwrap();
    let mut installed = std::collections::BTreeSet::new();
    for (name, idl) in [
        ("WEBGL", khronos_api::WEBGL_IDL),
        ("WEBGL2", khronos_api::WEBGL2_IDL),
    ] {
        writeln!(constants, "pub const {name}: &[(&str, i64)] = &[").unwrap();
        for line in std::str::from_utf8(idl).unwrap().lines() {
            if let Some(decl) = line.trim_start().strip_prefix("const ") {
                let (ty_name, value) = decl.split_once('=').unwrap();
                let key = ty_name.split_whitespace().nth(1).unwrap();
                // WebGL 2 repeats the two depth-stencil constants from WebGL 1.
                if !installed.insert(key) {
                    continue;
                }
                let value = value.split(';').next().unwrap().trim();
                writeln!(constants, "({key:?},{value}),").unwrap();
            }
        }
        writeln!(constants, "];").unwrap();
    }
}
