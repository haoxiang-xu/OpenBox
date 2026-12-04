//! Structural evidence for "zero model calls, tool execution, native-session
//! creation or active-binding changes": the projection library cannot reach a
//! process, socket, file writer, async runtime or the Host, because it neither
//! depends on nor names them. The dry-run binary only reads its two inputs.

use std::path::Path;

fn read(rel: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)).unwrap()
}

#[test]
fn library_dependencies_are_pure() {
    let manifest = read("Cargo.toml");
    let deps: Vec<&str> = manifest
        .split("[dependencies]")
        .nth(1)
        .unwrap()
        .lines()
        .filter_map(|l| l.split_once('=').map(|(k, _)| k.trim()))
        .filter(|k| !k.is_empty() && !k.starts_with('#'))
        .collect();
    assert_eq!(deps, ["serde", "serde_json", "sha2"]);
    assert!(!manifest.contains("[dev-dependencies]"));
    assert!(!manifest.contains("[build-dependencies]"));
}

#[test]
fn library_names_no_effectful_api() {
    for file in ["src/lib.rs", "src/matrix.rs", "src/canonical.rs"] {
        let src = read(file);
        for banned in [
            "std::process",
            "std::net",
            "std::fs",
            "std::env",
            "File::",
            "Command",
            "TcpStream",
            "unsafe",
            "openbox_host",
        ] {
            assert!(!src.contains(banned), "{file} names {banned}");
        }
    }
    let bin = read("src/bin/openbox-handoff-preview.rs");
    for banned in [
        "std::process::Command",
        "std::net",
        "fs::write",
        "File::create",
        "OpenOptions",
    ] {
        assert!(!bin.contains(banned), "dry-run binary names {banned}");
    }
}
