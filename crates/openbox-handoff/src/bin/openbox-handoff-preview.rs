//! Dry-run CLI: `openbox-handoff-preview <source.json> <request.json>` prints
//! a preview or a typed rejection (exit 2); `--matrix` prints the capability
//! matrix. It only reads the two files and writes stdout.

use serde_json::Value;
use std::process::ExitCode;

fn read(path: &str) -> Result<Value, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{path}: {e}"))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = match args.as_slice() {
        [flag] if flag == "--matrix" => Ok(openbox_handoff::matrix::matrix_json()),
        [source, request] => match (read(source), read(request)) {
            (Ok(s), Ok(r)) => openbox_handoff::preview(&s, &r).map_err(|e| e.to_json()),
            (Err(e), _) | (_, Err(e)) => {
                eprintln!("{e}");
                return ExitCode::from(64);
            }
        },
        _ => {
            eprintln!("usage: openbox-handoff-preview <source.json> <request.json> | --matrix");
            return ExitCode::from(64);
        }
    };
    let sorted = |v: &Value| -> String {
        let canonical = openbox_handoff::canonical::canonical_bytes(v);
        let v: Value = serde_json::from_slice(&canonical).expect("json");
        serde_json::to_string_pretty(&v).expect("json")
    };
    match out {
        Ok(v) => {
            println!("{}", sorted(&v));
            ExitCode::SUCCESS
        }
        Err(e) => {
            println!("{}", sorted(&e));
            ExitCode::from(2)
        }
    }
}
