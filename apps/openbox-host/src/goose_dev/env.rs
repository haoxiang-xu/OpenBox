//! `openbox.tool_environment.v1` records (goose-architecture.md section 7.1, BC-049).
//!
//! A record is created once by `pin` from an installed environment directory and a
//! live `describe`, then stored. Admission calls `verify`, which recomputes every
//! digest from the directory and refuses on any difference. Host-global
//! interpreters or binaries are never picked implicitly: the entrypoint is inside
//! the environment directory.
//!
//! Python layout (workers/python/build_env.py): `<dir>/uv.lock`, `<dir>/venv/`.
//! Limit: the Python closure digest covers the interpreter binary and `venv/lib`
//! (Unchain, its dependencies, the worker), not the base interpreter's standard
//! library outside the venv (e.g. under Homebrew's prefix).
//! Rust layout (workers/rust/build_env.sh): `<dir>/Cargo.lock`, `<dir>/bin/openbox-rs-worker`.

use super::canon::{canonical, sha256_hex, value_sha256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const SCHEMA: &str = "openbox.tool_environment.v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Runtime {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub python: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub executable_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Closure {
    pub lock_kind: String,
    pub lock_sha256: String,
    pub closure_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolRef {
    pub name: String,
    pub descriptor_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Isolation {
    pub requested: String,
    pub effective: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolEnvironment {
    pub schema: String,
    pub environment_id: String,
    pub revision: String,
    pub language: String,
    pub platform: String,
    pub runtime: Runtime,
    pub closure: Closure,
    pub entrypoint: Vec<String>,
    pub host_services: Vec<String>,
    pub tools: Vec<ToolRef>,
    pub isolation: Isolation,
}

/// Unchain modules whose presence in a worker means an Agent/kernel could have
/// been constructed (AC-068 import audit).
pub const FORBIDDEN_PYTHON_MODULES: &[&str] = &[
    "unchain.agent",
    "unchain.agent.agent",
    "unchain.kernel",
    "unchain.kernel.loop",
    "unchain.kernel.state",
    "unchain.tools.execution",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvError {
    Io(String),
    Changed(&'static str),
    Invalid(String),
}

impl std::fmt::Display for EnvError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "environment unreadable: {e}"),
            Self::Changed(what) => write!(f, "environment_changed: {what}"),
            Self::Invalid(e) => write!(f, "invalid environment: {e}"),
        }
    }
}

fn io<E: std::fmt::Display>(e: E) -> EnvError {
    EnvError::Io(e.to_string())
}

pub fn file_sha256(path: &Path) -> Result<String, EnvError> {
    std::fs::read(path).map(|b| sha256_hex(&b)).map_err(io)
}

/// Digest of a directory tree: sorted `(relative path, kind, sha256 | link target)`.
/// `__pycache__` directories and `*.pyc` are skipped because the interpreter may
/// write them at run time; workers run with `PYTHONDONTWRITEBYTECODE=1`.
pub fn tree_sha256(root: &Path) -> Result<String, EnvError> {
    let mut entries = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).map_err(io)? {
            let entry = entry.map_err(io)?;
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == "__pycache__" || name.ends_with(".pyc") {
                continue;
            }
            let rel = path
                .strip_prefix(root)
                .map_err(io)?
                .to_string_lossy()
                .into_owned();
            let kind = entry.file_type().map_err(io)?;
            if kind.is_symlink() {
                let target = std::fs::read_link(&path).map_err(io)?;
                entries.push(format!("{rel}\0link\0{}", target.to_string_lossy()));
            } else if kind.is_dir() {
                stack.push(path);
            } else {
                entries.push(format!("{rel}\0file\0{}", file_sha256(&path)?));
            }
        }
    }
    entries.sort();
    Ok(sha256_hex(entries.join("\n").as_bytes()))
}

fn python_version(venv: &Path) -> Result<String, EnvError> {
    let cfg = std::fs::read_to_string(venv.join("pyvenv.cfg")).map_err(io)?;
    cfg.lines()
        .find_map(|l| {
            let (k, v) = l.split_once('=')?;
            matches!(k.trim(), "version_info" | "version").then(|| v.trim().to_owned())
        })
        .ok_or_else(|| EnvError::Invalid("pyvenv.cfg has no version".into()))
}

/// Digest-bearing fields computed from the directory, without tools/revision.
fn measured(language: &str, dir: &Path) -> Result<(Runtime, Closure, Vec<String>), EnvError> {
    let dir = dir.canonicalize().map_err(io)?;
    match language {
        "python" => {
            let venv = dir.join("venv");
            let python = venv.join("bin").join("python");
            let real = python.canonicalize().map_err(io)?;
            Ok((
                Runtime {
                    python: Some(python_version(&venv)?),
                    target: None,
                    executable_sha256: file_sha256(&real)?,
                },
                Closure {
                    lock_kind: "uv.lock".into(),
                    lock_sha256: file_sha256(&dir.join("uv.lock"))?,
                    closure_sha256: tree_sha256(&venv.join("lib"))?,
                },
                vec![
                    python.to_string_lossy().into_owned(),
                    "-I".into(),
                    "-m".into(),
                    "openbox_py_worker".into(),
                ],
            ))
        }
        "rust" => {
            let bin = dir.join("bin").join("openbox-rs-worker");
            let digest = file_sha256(&bin)?;
            Ok((
                Runtime {
                    python: None,
                    target: Some("aarch64-apple-darwin".into()),
                    executable_sha256: digest.clone(),
                },
                Closure {
                    lock_kind: "Cargo.lock".into(),
                    lock_sha256: file_sha256(&dir.join("Cargo.lock"))?,
                    closure_sha256: digest,
                },
                vec![bin.to_string_lossy().into_owned()],
            ))
        }
        other => Err(EnvError::Invalid(format!("unknown language {other}"))),
    }
}

impl ToolEnvironment {
    fn revision_of(&self) -> String {
        let mut v = serde_json::to_value(self).expect("serializable");
        v.as_object_mut().expect("object").remove("revision");
        format!("sha256:{}", value_sha256(&v))
    }

    /// Pin an installed environment: measure it and record the descriptors a live
    /// worker returned from `describe`.
    pub fn pin(
        environment_id: &str,
        language: &str,
        dir: &Path,
        descriptors: &[Value],
    ) -> Result<Self, EnvError> {
        let (runtime, closure, entrypoint) = measured(language, dir)?;
        let mut host_services: Vec<String> = descriptors
            .iter()
            .flat_map(|d| d["host_services"].as_array().cloned().unwrap_or_default())
            .filter_map(|s| s.as_str().map(str::to_owned))
            .collect();
        host_services.sort();
        host_services.dedup();
        let mut env = Self {
            schema: SCHEMA.into(),
            environment_id: environment_id.into(),
            revision: String::new(),
            language: language.into(),
            platform: "darwin-arm64".into(),
            runtime,
            closure,
            entrypoint,
            host_services,
            tools: descriptors
                .iter()
                .map(|d| ToolRef {
                    name: d["name"].as_str().unwrap_or_default().into(),
                    descriptor_sha256: value_sha256(d),
                })
                .collect(),
            isolation: Isolation {
                requested: "none".into(),
                effective: "host-process".into(),
            },
        };
        env.revision = env.revision_of();
        Ok(env)
    }

    /// Recompute every digest from the directory; refuse on any difference.
    pub fn verify(&self, dir: &Path) -> Result<(), EnvError> {
        if self.schema != SCHEMA || self.revision != self.revision_of() {
            return Err(EnvError::Changed("record"));
        }
        let (runtime, closure, entrypoint) = measured(&self.language, dir)?;
        if runtime != self.runtime {
            return Err(EnvError::Changed("runtime"));
        }
        if closure.lock_sha256 != self.closure.lock_sha256 {
            return Err(EnvError::Changed("lock"));
        }
        if closure != self.closure {
            return Err(EnvError::Changed("closure"));
        }
        if entrypoint != self.entrypoint {
            return Err(EnvError::Changed("entrypoint"));
        }
        Ok(())
    }

    /// `describe` digests must equal the record (SEQ-045). A descriptor grants nothing.
    pub fn check_descriptors(&self, descriptors: &[Value]) -> Result<(), EnvError> {
        let live: Vec<ToolRef> = descriptors
            .iter()
            .map(|d| ToolRef {
                name: d["name"].as_str().unwrap_or_default().into(),
                descriptor_sha256: value_sha256(d),
            })
            .collect();
        if live != self.tools {
            return Err(EnvError::Changed("descriptors"));
        }
        Ok(())
    }

    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(json!(null))
    }

    pub fn canonical_json(&self) -> String {
        canonical(&self.to_json())
    }
}

pub fn read_record(path: &Path) -> Result<ToolEnvironment, EnvError> {
    let bytes = std::fs::read(path).map_err(io)?;
    serde_json::from_slice(&bytes).map_err(|e| EnvError::Invalid(e.to_string()))
}

pub fn env_dir_of(record_path: &Path) -> PathBuf {
    record_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rust_env(dir: &Path, binary: &[u8]) {
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(dir.join("bin/openbox-rs-worker"), binary).unwrap();
        std::fs::write(dir.join("Cargo.lock"), b"lock").unwrap();
    }

    #[test]
    fn pin_then_verify_and_refuse_changes() {
        let tmp = tempfile::tempdir().unwrap();
        rust_env(tmp.path(), b"bin-a");
        let d = vec![json!({"name":"file_sha256","host_services":["workspace"]})];
        let env = ToolEnvironment::pin("env.rust.core", "rust", tmp.path(), &d).unwrap();
        assert!(env.revision.starts_with("sha256:"));
        env.verify(tmp.path()).unwrap();
        env.check_descriptors(&d).unwrap();
        assert_eq!(
            env.check_descriptors(&[json!({"name":"file_sha256"})]),
            Err(EnvError::Changed("descriptors"))
        );
        std::fs::write(tmp.path().join("Cargo.lock"), b"lock2").unwrap();
        assert_eq!(env.verify(tmp.path()), Err(EnvError::Changed("lock")));
        std::fs::write(tmp.path().join("Cargo.lock"), b"lock").unwrap();
        std::fs::write(tmp.path().join("bin/openbox-rs-worker"), b"bin-b").unwrap();
        assert_eq!(env.verify(tmp.path()), Err(EnvError::Changed("runtime")));
        let mut forged = env.clone();
        forged.environment_id = "env.other".into();
        assert_eq!(forged.verify(tmp.path()), Err(EnvError::Changed("record")));
    }

    #[test]
    fn tree_digest_ignores_bytecode_only() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("p/__pycache__")).unwrap();
        std::fs::write(tmp.path().join("p/a.py"), b"x").unwrap();
        let a = tree_sha256(tmp.path()).unwrap();
        std::fs::write(tmp.path().join("p/__pycache__/a.cpython-312.pyc"), b"y").unwrap();
        assert_eq!(a, tree_sha256(tmp.path()).unwrap());
        std::fs::write(tmp.path().join("p/b.py"), b"z").unwrap();
        assert_ne!(a, tree_sha256(tmp.path()).unwrap());
    }
}
