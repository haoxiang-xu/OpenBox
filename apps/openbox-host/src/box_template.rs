//! C3 Box template contract (`openbox.box.template.v1`) and pre-dispatch
//! admission. A template names every executable artifact of a Box by relative
//! path, size and SHA-256; the Host verifies them on disk, checks that the
//! backend can run on this machine and that the requested resources are within
//! policy, before any chat in Box mode may dispatch. Nothing here starts a VM:
//! this slice establishes the contract and the refusal paths, so a Box chat that
//! cannot run in its Box refuses instead of silently running on the host.
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::Read,
    path::{Component, Path},
};

pub const TEMPLATE_INVALID: &str = "OPENBOX_BOX_TEMPLATE_INVALID";
pub const ASSET_MISMATCH: &str = "OPENBOX_BOX_ASSET_MISMATCH";
pub const BACKEND_UNAVAILABLE: &str = "OPENBOX_BOX_BACKEND_UNAVAILABLE";
/// The template and backend are acceptable, but this Host build cannot execute
/// a chat inside a Box yet (later C3 slices).
pub const EXECUTION_UNAVAILABLE: &str = "OPENBOX_BOX_EXECUTION_UNAVAILABLE";

/// Policy caps for one Box instance on a developer Mac (C3 plan §4).
pub const MAX_VCPU: u32 = 2;
pub const MIN_MEMORY_MIB: u32 = 256;
pub const MAX_MEMORY_MIB: u32 = 2048;
pub const MAX_TMPFS_MIB: u32 = 1024;
const MAX_CLOSURE_FILES: usize = 4096;
const MAX_TEMPLATE_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Debug, Deserialize, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}
#[derive(Clone, Debug, Deserialize, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Backend {
    pub name: String,
    pub version: String,
    pub binary: Asset,
}
#[derive(Clone, Debug, Deserialize, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Guest {
    pub kernel: Asset,
    pub initrd: Asset,
    pub modloop: Asset,
    pub agent: Asset,
}
#[derive(Clone, Debug, Deserialize, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Resources {
    pub vcpu: u32,
    pub memory_mib: u32,
    pub tmpfs_mib: u32,
}
#[derive(Clone, Debug, Deserialize, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Guarantees {
    /// `none`: no network device at all; `model_proxy`: no network device,
    /// only a Host-side proxy to the one configured model endpoint.
    pub network: String,
    /// `none`, `read_only` or `read_write` access to the selected workspace.
    pub workspace: String,
}
#[derive(Clone, Debug, Deserialize, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    pub schema: String,
    pub revision: String,
    pub backend: Backend,
    pub guest: Guest,
    /// Harness closure (adapter, CLI, runtime, libraries) mounted read-only.
    pub closure: Vec<Asset>,
    pub resources: Resources,
    pub guarantees: Guarantees,
}

fn digest_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
/// A relative path of normal components only (no `..`, root, or empty parts).
fn safe_relative(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 1024
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        && !path
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == "..")
}

impl Template {
    pub fn assets(&self) -> Vec<&Asset> {
        let mut all = vec![
            &self.backend.binary,
            &self.guest.kernel,
            &self.guest.initrd,
            &self.guest.modloop,
            &self.guest.agent,
        ];
        all.extend(self.closure.iter());
        all
    }
    /// Structural and policy validation; no file access.
    pub fn validate(&self) -> Result<(), &'static str> {
        let revision_ok = !self.revision.is_empty()
            && self.revision.len() <= 128
            && !self.revision.chars().any(char::is_control);
        let assets = self.assets();
        let mut paths = std::collections::HashSet::new();
        if self.schema != "openbox.box.template.v1"
            || !revision_ok
            || self.backend.name != "vfkit"
            || self.backend.version != "0.6.4"
            || self.closure.len() > MAX_CLOSURE_FILES
            || !assets.iter().all(|a| {
                safe_relative(&a.path) && digest_hex(&a.sha256) && paths.insert(a.path.as_str())
            })
            || !matches!(self.guarantees.network.as_str(), "none" | "model_proxy")
            || !matches!(
                self.guarantees.workspace.as_str(),
                "none" | "read_only" | "read_write"
            )
            || !(1..=MAX_VCPU).contains(&self.resources.vcpu)
            || !(MIN_MEMORY_MIB..=MAX_MEMORY_MIB).contains(&self.resources.memory_mib)
            || !(1..=MAX_TMPFS_MIB).contains(&self.resources.tmpfs_mib)
        {
            return Err(TEMPLATE_INVALID);
        }
        Ok(())
    }
    /// Canonical digest of the template (sorted keys), the Box's identity.
    pub fn digest(&self) -> String {
        use sha2::{Digest, Sha256};
        let value = serde_json::to_value(self).unwrap_or(Value::Null);
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&canonical(&value)).unwrap_or_default())
        )
    }
}
fn canonical(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            Value::Object(
                entries
                    .into_iter()
                    .map(|(k, v)| (k.clone(), canonical(v)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

/// Verify one asset under `root`: a regular file (not a symlink) of exactly the
/// declared size and SHA-256.
fn verify_asset(root: &Path, asset: &Asset) -> Result<(), &'static str> {
    use sha2::{Digest, Sha256};
    let path = root.join(&asset.path);
    let meta = std::fs::symlink_metadata(&path).map_err(|_| ASSET_MISMATCH)?;
    if !meta.file_type().is_file() || meta.len() != asset.size {
        return Err(ASSET_MISMATCH);
    }
    let mut file = std::fs::File::open(&path).map_err(|_| ASSET_MISMATCH)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buffer).map_err(|_| ASSET_MISMATCH)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        hasher.update(&buffer[..n]);
    }
    if total != asset.size || format!("{:x}", hasher.finalize()) != asset.sha256 {
        return Err(ASSET_MISMATCH);
    }
    Ok(())
}

/// Whether this machine can run the vfkit backend at all: macOS on arm64 with
/// the hypervisor available to this process (`kern.hv_support` = 1).
pub fn backend_supported() -> bool {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let mut value: libc::c_int = 0;
        let mut size = std::mem::size_of::<libc::c_int>();
        let name = c"kern.hv_support";
        let rc = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                (&mut value as *mut libc::c_int).cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        rc == 0 && value == 1
    }
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    {
        false
    }
}

/// Load and admit a template file. `Ok(digest)` means every check passed; the
/// error is the reason a Box chat must refuse before dispatch. The template is
/// read from an absolute path; its assets resolve against the template's
/// directory. Checks run cheapest first.
pub fn admit(path: &Path, hv_supported: bool) -> Result<String, &'static str> {
    if !path.is_absolute() {
        return Err(TEMPLATE_INVALID);
    }
    let meta = std::fs::symlink_metadata(path).map_err(|_| TEMPLATE_INVALID)?;
    if !meta.file_type().is_file() || meta.len() > MAX_TEMPLATE_BYTES {
        return Err(TEMPLATE_INVALID);
    }
    let bytes = std::fs::read(path).map_err(|_| TEMPLATE_INVALID)?;
    let template: Template = serde_json::from_slice(&bytes).map_err(|_| TEMPLATE_INVALID)?;
    template.validate()?;
    if !hv_supported {
        return Err(BACKEND_UNAVAILABLE);
    }
    let root = path.parent().ok_or(TEMPLATE_INVALID)?;
    for asset in template.assets() {
        verify_asset(root, asset)?;
    }
    Ok(template.digest())
}

/// The instance answer for `/v1/offline/box_capabilities` (CLOSED shape).
pub fn capabilities(admission: Option<&Result<String, &'static str>>) -> Value {
    match admission {
        None => {
            json!({"schema":"openbox.offline.box-capabilities.v1","execution":"not_configured","reason":null,"template_digest":null})
        }
        Some(Ok(digest)) => {
            json!({"schema":"openbox.offline.box-capabilities.v1","execution":"unavailable","reason":EXECUTION_UNAVAILABLE,"template_digest":digest})
        }
        Some(Err(reason)) => {
            json!({"schema":"openbox.offline.box-capabilities.v1","execution":"unavailable","reason":reason,"template_digest":null})
        }
    }
}
/// The refusal every Box-mode session operation returns in this slice.
pub fn refusal(admission: &Result<String, &'static str>) -> &'static str {
    match admission {
        Ok(_) => EXECUTION_UNAVAILABLE,
        Err(reason) => reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn asset(dir: &Path, name: &str, data: &[u8]) -> Asset {
        std::fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
        std::fs::write(dir.join(name), data).unwrap();
        Asset {
            path: name.into(),
            size: data.len() as u64,
            sha256: format!("{:x}", Sha256::digest(data)),
        }
    }
    fn template(dir: &Path) -> Template {
        Template {
            schema: "openbox.box.template.v1".into(),
            revision: "r1".into(),
            backend: Backend {
                name: "vfkit".into(),
                version: "0.6.4".into(),
                binary: asset(dir, "vfkit", b"vfkit"),
            },
            guest: Guest {
                kernel: asset(dir, "guest/kernel", b"kernel"),
                initrd: asset(dir, "guest/initrd", b"initrd"),
                modloop: asset(dir, "guest/modloop", b"modloop"),
                agent: asset(dir, "guest/agent", b"agent"),
            },
            closure: vec![asset(dir, "closure/cli", b"cli")],
            resources: Resources {
                vcpu: 2,
                memory_mib: 2048,
                tmpfs_mib: 256,
            },
            guarantees: Guarantees {
                network: "model_proxy".into(),
                workspace: "read_write".into(),
            },
        }
    }
    fn write(dir: &Path, t: &Template) -> std::path::PathBuf {
        let path = dir.join("template.json");
        std::fs::write(&path, serde_json::to_vec(t).unwrap()).unwrap();
        path
    }

    #[test]
    fn valid_template_is_admitted_with_a_stable_digest() {
        let dir = tempfile::tempdir().unwrap();
        let t = template(dir.path());
        let path = write(dir.path(), &t);
        let digest = admit(&path, true).unwrap();
        assert_eq!(digest, t.digest());
        assert_eq!(admit(&path, true).unwrap(), digest);
        let mut other = t.clone();
        other.revision = "r2".into();
        assert_ne!(other.digest(), digest);
    }

    #[test]
    fn backend_without_hypervisor_refuses_before_reading_assets() {
        let dir = tempfile::tempdir().unwrap();
        let t = template(dir.path());
        let path = write(dir.path(), &t);
        std::fs::remove_file(dir.path().join("vfkit")).unwrap();
        assert_eq!(admit(&path, false), Err(BACKEND_UNAVAILABLE));
    }

    #[test]
    fn every_asset_must_match_size_digest_and_be_a_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        let t = template(dir.path());
        let path = write(dir.path(), &t);
        for victim in ["vfkit", "guest/initrd", "closure/cli"] {
            let file = dir.path().join(victim);
            let original = std::fs::read(&file).unwrap();
            // same size, different bytes
            let mut changed = original.clone();
            changed[0] ^= 0xff;
            std::fs::write(&file, &changed).unwrap();
            assert_eq!(admit(&path, true), Err(ASSET_MISMATCH), "{victim} digest");
            // different size
            std::fs::write(&file, [original.as_slice(), b"x"].concat()).unwrap();
            assert_eq!(admit(&path, true), Err(ASSET_MISMATCH), "{victim} size");
            // missing
            std::fs::remove_file(&file).unwrap();
            assert_eq!(admit(&path, true), Err(ASSET_MISMATCH), "{victim} missing");
            // symlink to the right bytes
            let real = dir.path().join("real-copy");
            std::fs::write(&real, &original).unwrap();
            std::os::unix::fs::symlink(&real, &file).unwrap();
            assert_eq!(admit(&path, true), Err(ASSET_MISMATCH), "{victim} symlink");
            std::fs::remove_file(&file).unwrap();
            std::fs::write(&file, &original).unwrap();
            assert!(admit(&path, true).is_ok());
        }
    }

    #[test]
    fn closed_schema_paths_and_policy_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let base = template(dir.path());
        assert!(base.validate().is_ok());
        let mut cases: Vec<Template> = Vec::new();
        let mut t = base.clone();
        t.schema = "openbox.box.template.v2".into();
        cases.push(t);
        let mut t = base.clone();
        t.backend.version = "0.6.5".into();
        cases.push(t);
        for bad in ["../vfkit", "/abs", "a//b", "./a", "", "a\\b"] {
            let mut t = base.clone();
            t.guest.agent.path = bad.into();
            cases.push(t);
        }
        let mut t = base.clone();
        t.closure.push(t.guest.kernel.clone()); // duplicate path
        cases.push(t);
        let mut t = base.clone();
        t.closure[0].sha256 = "X".repeat(64);
        cases.push(t);
        let mut t = base.clone();
        t.resources.vcpu = MAX_VCPU + 1;
        cases.push(t);
        let mut t = base.clone();
        t.resources.vcpu = 0;
        cases.push(t);
        let mut t = base.clone();
        t.resources.memory_mib = MAX_MEMORY_MIB + 1;
        cases.push(t);
        let mut t = base.clone();
        t.resources.memory_mib = MIN_MEMORY_MIB - 1;
        cases.push(t);
        let mut t = base.clone();
        t.resources.tmpfs_mib = 0;
        cases.push(t);
        let mut t = base.clone();
        t.guarantees.network = "full".into();
        cases.push(t);
        let mut t = base.clone();
        t.guarantees.workspace = "host".into();
        cases.push(t);
        for (i, t) in cases.iter().enumerate() {
            assert_eq!(t.validate(), Err(TEMPLATE_INVALID), "case {i}");
        }
        // unknown field is rejected by the closed schema
        let mut raw = serde_json::to_value(&base).unwrap();
        raw["extra"] = json!(true);
        let path = dir.path().join("extra.json");
        std::fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
        assert_eq!(admit(&path, true), Err(TEMPLATE_INVALID));
        assert_eq!(
            admit(Path::new("relative.json"), true),
            Err(TEMPLATE_INVALID)
        );
    }

    #[test]
    fn capability_answers_never_claim_execution() {
        assert_eq!(capabilities(None)["execution"], "not_configured");
        let ok: Result<String, &'static str> = Ok("d".repeat(64));
        assert_eq!(capabilities(Some(&ok))["execution"], "unavailable");
        assert_eq!(capabilities(Some(&ok))["reason"], EXECUTION_UNAVAILABLE);
        assert_eq!(refusal(&ok), EXECUTION_UNAVAILABLE);
        let bad: Result<String, &'static str> = Err(ASSET_MISMATCH);
        assert_eq!(capabilities(Some(&bad))["reason"], ASSET_MISMATCH);
        assert_eq!(refusal(&bad), ASSET_MISMATCH);
    }
}
