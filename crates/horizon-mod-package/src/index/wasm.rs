//! WebAssembly compatibility metadata recorded in `index.json` for `.hmod` packages with `[wasm]`.
use super::MAX_NATIVE_BUILD;
use crate::{Package, manifest};
use serde::{Deserialize, Serialize};
use std::{io::Read, path::Path};

/// Wasm compatibility metadata recorded by the registry when inspecting a `.hmod` with `[wasm]`.
/// Absent for non-Wasm mods and older index entries built before this field existed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wasm {
    /// `Owner::method` imports this Horizon refuses to link (e.g. removed Wasm calls).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub denied_calls: Vec<String>,
    /// Built before named Wasm calls (#18253): imports `horizon::host` / `horizon::host_reply`
    /// without any named `Owner::method#<sig>` imports.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy_transport: bool,
    /// SDK build id from `uses.json` (`made_for`), when present in the `.hmod`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdk: Option<String>,
}

/// Why a Wasm mod version is known incompatible with this Horizon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WasmIncompatible {
    /// Imports one or more Wasm host calls this Horizon refuses to link.
    DeniedCalls(Vec<String>),
    /// Uses the pre-named-calls Wasm transport (`horizon::host` without named call imports).
    LegacyTransport,
}

impl Wasm {
    /// Builds index Wasm metadata from inspected `mod.wasm` imports and an optional SDK build id.
    ///
    /// Current SDK builds (`uses.json` present, `sdk.is_some()`) may legitimately import only
    /// `horizon::host` / `horizon::host_reply` for reserved control calls (`HOST_LOG`), so
    /// reserved-only imports are classified as legacy transport only when `sdk` is absent.
    pub fn from_imports(imports: manifest::WasmImports, sdk: Option<String>) -> Self {
        let legacy_transport = imports.legacy_transport && sdk.is_none();
        Self {
            denied_calls: imports.denied_calls,
            legacy_transport,
            sdk,
        }
    }

    /// Inspects a `.hmod` package (or unpacked directory) for Wasm compatibility metadata.
    pub fn inspect(package: &Package, path: &Path) -> Result<Option<Self>, String> {
        inspect(package, path)
    }

    /// Why a Wasm mod with this metadata won't load on this Horizon, if known.
    pub fn incompatible(&self) -> Option<WasmIncompatible> {
        if !self.denied_calls.is_empty() {
            Some(WasmIncompatible::DeniedCalls(self.denied_calls.clone()))
        } else if self.legacy_transport {
            Some(WasmIncompatible::LegacyTransport)
        } else {
            None
        }
    }
}

fn valid_text(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_NATIVE_BUILD
        && value.trim() == value
        && !value.bytes().any(|c| c.is_ascii_control())
}

pub(super) fn check(wasm: &Wasm) -> Result<(), String> {
    if wasm.sdk.as_deref().is_some_and(|sdk| !valid_text(sdk))
        || wasm.denied_calls.iter().any(|call| !valid_text(call))
    {
        return Err("invalid wasm metadata".into());
    }
    Ok(())
}

pub(super) fn matches(actual: Option<&Wasm>, listed: Option<&Wasm>) -> bool {
    match (actual, listed) {
        (_, None) => true,
        (None, Some(_)) => false,
        (Some(actual), Some(listed)) => {
            actual.legacy_transport == listed.legacy_transport
                && actual.sdk == listed.sdk
                && actual
                    .denied_calls
                    .iter()
                    .all(|call| listed.denied_calls.contains(call))
        }
    }
}

pub(super) fn inspect(package: &Package, path: &Path) -> Result<Option<Wasm>, String> {
    if package.manifest.wasm.is_none() {
        return Ok(None);
    }
    let bytes = package.wasm(path)?;
    let imports = manifest::inspect_wasm_imports(&bytes).map_err(|e| e.to_string())?;
    let uses_bytes = if path.is_dir() {
        match std::fs::File::open(path.join(mod_surface::uses::USES_FILE)) {
            Ok(file) => {
                let mut buf = Vec::new();
                file.take(manifest::MAX_USES + 1)
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("{}: {e}", mod_surface::uses::USES_FILE))?;
                (buf.len() as u64 <= manifest::MAX_USES).then_some(buf)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("{}: {e}", mod_surface::uses::USES_FILE)),
        }
    } else {
        Package::entry(path, mod_surface::uses::USES_FILE, manifest::MAX_USES)?
    };
    let sdk = uses_bytes
        .and_then(|bytes| mod_surface::uses::UsesTable::read(&bytes).ok())
        .map(|table| table.made_for)
        .filter(|sdk| valid_text(sdk));
    Ok(Some(Wasm::from_imports(imports, sdk)))
}
