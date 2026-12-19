//! Generates the list of vendored Arlington TSVs (as `include_str!`
//! pairs) so the model is embedded in the library with no runtime file
//! access.

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let directory = manifest_dir.join("data").join("arlington").join("latest");
    println!("cargo:rerun-if-changed=data/arlington/latest");

    let mut files: Vec<(String, PathBuf)> = fs::read_dir(&directory)
        .expect("arlington data directory is readable")
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            if path.extension().is_some_and(|extension| extension == "tsv") {
                let name = path.file_stem()?.to_string_lossy().into_owned();
                Some((name, path))
            } else {
                None
            }
        })
        .collect();
    files.sort();

    let mut source = String::from("static TSV_SOURCES: &[(&str, &str)] = &[\n");
    for (name, path) in &files {
        let path = path.to_string_lossy();
        source.push_str(&format!("    ({name:?}, include_str!({path:?})),\n"));
    }
    source.push_str("];\n");

    let out = PathBuf::from(env::var("OUT_DIR").expect("out dir"));
    fs::write(out.join("arlington_sources.rs"), source).expect("write arlington sources");
}
