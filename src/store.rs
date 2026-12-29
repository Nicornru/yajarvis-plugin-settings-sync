//! Файлы в каталоге данных плагина (cwd): список слейвов с паролями и кеш применённого.
use crate::api::Slave;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("запись {}: {e}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("переименование {}: {e}", path.display()))
}

pub fn load_slaves(dir: &Path) -> Vec<Slave> {
    let path = dir.join("slaves.json");
    let Ok(bytes) = std::fs::read(&path) else { return Vec::new() };
    #[derive(serde::Deserialize)]
    struct Row {
        #[serde(default)]
        name: String,
        #[serde(default)]
        host: String,
        #[serde(default)]
        password: String,
    }
    let rows: Vec<Row> = serde_json::from_slice(&bytes).unwrap_or_default();
    rows.into_iter()
        .filter(|r| !r.host.trim().is_empty())
        .map(|r| Slave {
            name: if r.name.trim().is_empty() { r.host.trim().to_string() } else { r.name.trim().to_string() },
            host: r.host.trim().to_string(),
            password: r.password,
        })
        .collect()
}

pub fn save_slaves(dir: &Path, slaves: &[Slave]) -> Result<(), String> {
    let rows: Vec<Value> = slaves
        .iter()
        .map(|s| serde_json::json!({ "name": s.name, "host": s.host, "password": s.password }))
        .collect();
    let bytes = serde_json::to_vec_pretty(&rows).map_err(|e| e.to_string())?;
    write_private(&dir.join("slaves.json"), &bytes)
}

fn cache_path(dir: &Path) -> PathBuf {
    dir.join("applied.json")
}

/// Что мы уже отправляли на слейв: ключ — host, значение — память (поле memory).
pub fn load_applied(dir: &Path) -> HashMap<String, Value> {
    let Ok(bytes) = std::fs::read(cache_path(dir)) else { return HashMap::new() };
    let Ok(v) = serde_json::from_slice::<Value>(&bytes) else { return HashMap::new() };
    let mut out = HashMap::new();
    if let Some(obj) = v.get("memory").and_then(Value::as_object) {
        for (host, mem) in obj {
            out.insert(host.clone(), mem.clone());
        }
    }
    out
}

pub fn save_applied(dir: &Path, applied: &HashMap<String, Value>) {
    let obj: serde_json::Map<String, Value> = applied.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let value = serde_json::json!({ "memory": Value::Object(obj) });
    if let Ok(bytes) = serde_json::to_vec_pretty(&value) {
        let _ = write_private(&cache_path(dir), &bytes);
    }
}
