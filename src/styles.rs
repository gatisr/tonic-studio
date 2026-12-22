//! Voice style store shared by API (list/import) and engine.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{Context, anyhow, bail};
use ndarray::Array3;
use serde_json::Value;

use crate::engine::SynthError;

#[derive(Debug, Clone)]
pub struct Style {
    pub ttl: Array3<f32>,
    pub dp: Array3<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum StyleKind {
    Builtin,
    Custom,
    Cloned,
}

#[derive(Debug, Clone)]
pub struct StyleEntry {
    pub style: Arc<Style>,
    pub kind: StyleKind,
    /// `None` for builtin (matches `supertonic serve` wire output `"path": null`).
    pub path: Option<PathBuf>,
}

#[derive(Debug, Default)]
pub struct StyleStore {
    pub entries: RwLock<BTreeMap<String, StyleEntry>>,
}

fn json_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    v.sort();
    v
}

fn flatten(v: &Value, out: &mut Vec<f32>) -> anyhow::Result<()> {
    match v {
        Value::Array(a) => a.iter().try_for_each(|x| flatten(x, out)),
        Value::Number(n) => {
            let f = n.as_f64().ok_or_else(|| anyhow!("bad number"))? as f32;
            anyhow::ensure!(f.is_finite(), "style numbers must fit in f32"); // 1e39 → inf
            out.push(f);
            Ok(())
        }
        _ => bail!("style data must contain only numbers"),
    }
}

fn parse_tensor(v: &Value, key: &str) -> anyhow::Result<Array3<f32>> {
    let t = v.get(key).ok_or_else(|| anyhow!("missing '{key}'"))?;
    let dims: Vec<usize> = t
        .get("dims")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("'{key}.dims' missing"))?
        .iter()
        .map(|d| d.as_u64().map(|d| d as usize))
        .collect::<Option<_>>()
        .ok_or_else(|| anyhow!("'{key}.dims' must be integers"))?;
    let [a, b, c] = dims[..] else {
        bail!("'{key}.dims' must have 3 entries");
    };
    // No pre-allocation from `dims`: they are untrusted (import), from_shape_vec checks the size.
    let mut data = Vec::new();
    flatten(
        t.get("data")
            .ok_or_else(|| anyhow!("'{key}.data' missing"))?,
        &mut data,
    )?;
    Array3::from_shape_vec((a, b, c), data)
        .with_context(|| format!("'{key}' data does not match dims"))
}

fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

impl StyleStore {
    /// Load `<models_dir>/voice_styles/*.json` (builtin) + `custom_dir/*.json` (custom).
    /// Unparseable custom files are skipped with a warning; custom names never shadow builtins.
    pub fn load(models_dir: &Path, custom_dir: &Path) -> anyhow::Result<Self> {
        let mut map = BTreeMap::new();
        for (dir, kind) in [
            (models_dir.join("voice_styles"), StyleKind::Builtin),
            (custom_dir.to_path_buf(), StyleKind::Custom),
        ] {
            for path in json_files(&dir) {
                let Some(name) = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::to_string)
                else {
                    continue;
                };
                let parsed = std::fs::read_to_string(&path)
                    .map_err(anyhow::Error::from)
                    .and_then(|s| Ok(serde_json::from_str::<Value>(&s)?))
                    .and_then(|v| Self::parse_style(&v));
                match parsed {
                    Ok(style) if !map.contains_key(&name) => {
                        let path = (kind == StyleKind::Custom).then_some(path);
                        map.insert(
                            name,
                            StyleEntry {
                                style: Arc::new(style),
                                kind,
                                path,
                            },
                        );
                    }
                    Ok(_) => {
                        tracing::warn!("style {name} already loaded, skipping {}", path.display())
                    }
                    Err(e) if kind == StyleKind::Builtin => {
                        return Err(e.context(format!("loading {}", path.display())));
                    }
                    Err(e) => tracing::warn!("skipping custom style {}: {e:#}", path.display()),
                }
            }
        }
        // A hand-copied custom voice gets `import`'s dims check: a mismatch fails every synthesis.
        let reference = map
            .values()
            .find(|e| e.kind == StyleKind::Builtin)
            .map(|e| (e.style.ttl.dim(), e.style.dp.dim()));
        if let Some(dims) = reference {
            map.retain(|name, e| {
                let ok =
                    e.kind == StyleKind::Builtin || (e.style.ttl.dim(), e.style.dp.dim()) == dims;
                if !ok {
                    tracing::warn!(
                        "skipping custom style {name}: dims differ from the builtin voices"
                    );
                }
                ok
            });
        }
        Ok(Self {
            entries: RwLock::new(map),
        })
    }

    /// Replace the store's contents with a fresh `load` (used after first-run model download).
    pub fn reload(&self, models_dir: &Path, custom_dir: &Path) -> anyhow::Result<()> {
        // Write lock across disk read + replace: serializes with import/remove.
        let mut map = self
            .entries
            .write()
            .map_err(|_| anyhow!("style store poisoned"))?;
        *map = Self::load(models_dir, custom_dir)?
            .entries
            .into_inner()
            .map_err(|_| anyhow!("poisoned"))?;
        Ok(())
    }

    pub fn get(&self, name: &str) -> Option<Arc<Style>> {
        self.entries.read().ok()?.get(name).map(|e| e.style.clone())
    }

    /// Sorted list of (name, kind, path).
    pub fn list(&self) -> Vec<(String, StyleKind, Option<PathBuf>)> {
        self.entries
            .read()
            .map(|m| {
                m.iter()
                    .map(|(n, e)| (n.clone(), e.kind, e.path.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn len(&self) -> usize {
        self.entries.read().map(|m| m.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Delete a custom style (file + memory). Builtin styles can't be removed.
    pub fn remove(&self, name: &str) -> Result<(), SynthError> {
        let mut map = self
            .entries
            .write()
            .map_err(|_| SynthError::Backend("style store poisoned".into()))?;
        let entry = map
            .get(name)
            .ok_or_else(|| SynthError::UnknownVoice(name.to_string()))?;
        if entry.kind == StyleKind::Builtin {
            return Err(SynthError::InvalidInput(format!(
                "'{name}' is a builtin style"
            )));
        }
        if let Some(p) = &entry.path {
            match std::fs::remove_file(p) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(SynthError::Backend(format!("failed to delete style: {e}"))),
            }
        }
        map.remove(name);
        Ok(())
    }

    /// Parse a style JSON (`{"style_ttl": {"data", "dims", ...}, "style_dp": {...}}`); `data` may be nested or flat.
    pub fn parse_style(json: &Value) -> anyhow::Result<Style> {
        Ok(Style {
            ttl: parse_tensor(json, "style_ttl")?,
            dp: parse_tensor(json, "style_dp")?,
        })
    }

    /// Validate dims against builtin styles (`NotReady` until they are loaded), persist `<custom_dir>/<name>.json`, hot-load.
    /// Errors if name exists and !overwrite (builtins can never be overwritten), name invalid
    /// (only [A-Za-z0-9_-], 1..64), or dims mismatch. Returns stored path.
    pub fn import(
        &self,
        custom_dir: &Path,
        name: &str,
        json: &Value,
        overwrite: bool,
    ) -> Result<PathBuf, SynthError> {
        let bad = |m: String| SynthError::InvalidInput(m);
        if !valid_name(name) {
            return Err(bad(format!(
                "invalid style name '{name}' (use 1-64 chars of A-Z a-z 0-9 _ -)"
            )));
        }
        let style = Self::parse_style(json).map_err(|e| bad(format!("invalid style: {e:#}")))?;
        let mut map = self
            .entries
            .write()
            .map_err(|_| SynthError::Backend("style store poisoned".into()))?;
        // Case-insensitive: on macOS/Windows "mine" and "Mine" would share one file.
        match map.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)) {
            Some((k, e)) if e.kind == StyleKind::Builtin => {
                return Err(bad(format!("'{k}' is a builtin style")));
            }
            Some((k, _)) if !overwrite || k != name => {
                return Err(bad(format!(
                    "custom voice '{k}' already exists (to replace it, import again with \
                     overwrite and the exact name '{k}')"
                )));
            }
            _ => {}
        }
        // Builtins are the reference for the dims: none yet (first-run download) → can't check.
        let b = map
            .values()
            .find(|e| e.kind == StyleKind::Builtin)
            .ok_or(SynthError::NotReady)?;
        if b.style.ttl.dim() != style.ttl.dim() || b.style.dp.dim() != style.dp.dim() {
            return Err(bad(format!(
                "style dims mismatch: expected ttl {:?} dp {:?}, got ttl {:?} dp {:?}",
                b.style.ttl.dim(),
                b.style.dp.dim(),
                style.ttl.dim(),
                style.dp.dim()
            )));
        }
        let path = custom_dir.join(format!("{name}.json"));
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(custom_dir)?;
            let tmp = path.with_extension("json.tmp");
            std::fs::write(
                &tmp,
                serde_json::to_vec(&serde_json::json!({
                    "style_ttl": json["style_ttl"], "style_dp": json["style_dp"]
                }))?,
            )?;
            std::fs::rename(&tmp, &path)
        };
        write().map_err(|e| SynthError::Backend(format!("failed to store style: {e}")))?;
        map.insert(
            name.to_string(),
            StyleEntry {
                style: Arc::new(style),
                kind: StyleKind::Custom,
                path: Some(path.clone()),
            },
        );
        Ok(path)
    }
}

#[cfg(test)]
mod tests;
