//! Пуш плагинов на слейвы: решения по версии/архитектуре, патч настроек, сборка zip.
use crate::fields::json_eq;
use serde_json::{json, Map, Value};
use std::io::{Cursor, Write};
use std::path::Path;

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Nothing,
    Upload,
    Catalog { update: bool },
    Manual(&'static str),
}

/// a новее b (0.11.10 > 0.11.9; хвост «-test» не учитывается) — как в ядре.
pub fn is_newer(a: &str, b: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> {
        s.trim_start_matches('v')
            .split(['-', '+'])
            .next()
            .unwrap_or("")
            .split('.')
            .map(|x| x.parse().unwrap_or(0))
            .collect()
    };
    let (a, b) = (parse(a), parse(b));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

/// Версия с суффиксом (-test, -rs…) — сборка-форк (Станция 1).
pub fn looks_fork(version: &str) -> bool {
    version.contains('-') || version.contains('+')
}

/// Как ядро маскирует пароль в GET /api/plugins: «•••» + последние 4 символа, если длиннее 8.
pub fn mask_password(pw: &str) -> String {
    let n = pw.chars().count();
    if n <= 8 {
        "•••".into()
    } else {
        let tail: String = pw.chars().skip(n - 4).collect();
        format!("•••{tail}")
    }
}

/// Репозиторий для установки из каталога: пусто — официальный (по id),
/// иначе community-репозиторий вида `owner/name` из source плагина мастера.
pub fn catalog_repo(official: bool, source: &str) -> String {
    if official {
        return String::new();
    }
    let s = source.trim();
    let valid = s.split_once('/').is_some_and(|(o, n)| !o.is_empty() && !n.is_empty())
        && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'));
    if valid { s.to_string() } else { String::new() }
}

/// Что делать с плагином мастера на слейве.
/// `installed_version` — версия плагина на слейве (None — не установлен).
pub fn decide(
    kind: &str,
    master_arch: &str,
    master_version: &str,
    installed_version: Option<&str>,
    slave_arch: &str,
    fork: bool,
) -> Step {
    let outdated = match installed_version {
        None => true,
        Some(v) => is_newer(master_version, v),
    };
    if !outdated {
        return Step::Nothing;
    }
    match kind {
        // Lua одинаков на всех архитектурах: загружаем копию мастера (и локальные тоже).
        "lua" => Step::Upload,
        "rust" => {
            if fork {
                Step::Manual("нативный плагин, колонка-форк — не трогаю")
            } else if !master_arch.is_empty() && master_arch == slave_arch {
                Step::Upload
            } else if installed_version.is_some() {
                Step::Catalog { update: true }
            } else {
                Step::Catalog { update: false }
            }
        }
        _ => Step::Manual("неизвестный тип плагина"),
    }
}

/// Плагин из GitHub (community или official): ставит сам слейв из релиза, чтобы
/// ядро проверило SHA256SUMS. `upload` для таких не используем.
pub fn remote_step(
    kind: &str,
    master_version: &str,
    installed_version: Option<&str>,
    slave_source: &str,
    master_source: &str,
    official: bool,
    fork: bool,
) -> Step {
    let outdated = match installed_version {
        None => true,
        Some(v) => is_newer(master_version, v),
    };
    let switch_source = installed_version == Some(master_version)
        && !master_source.is_empty()
        && !slave_source.eq_ignore_ascii_case(master_source);
    if !(outdated || switch_source) {
        return Step::Nothing;
    }
    if fork && official && kind == "rust" {
        return Step::Manual("официальный плагин, колонка-форк — не трогаю");
    }
    Step::Catalog { update: false }
}

/// Патч настроек плагина: только изменённое, пароли — по совпадению маски хвоста.
/// `defs` — settings[] из plugin.json мастера, `master_settings` — settings из plugins.json мастера,
/// `slave_values` — values из GET /api/plugins слейва (слейв-пароли замаскированы).
pub fn plugin_settings_patch(
    defs: &[Value],
    master_settings: &Map<String, Value>,
    slave_values: &Value,
) -> Map<String, Value> {
    let mut out = Map::new();
    for def in defs {
        let Some(key) = def.get("key").and_then(Value::as_str) else { continue };
        let kind = def.get("type").and_then(Value::as_str).unwrap_or("text");
        let slave_val = slave_values.get(key).cloned().unwrap_or(Value::Null);
        if kind == "password" {
            let master_pw = master_settings.get(key).and_then(Value::as_str).unwrap_or("");
            let slave_masked = slave_val.as_str().unwrap_or("");
            if !master_pw.trim().is_empty() {
                if slave_masked != mask_password(master_pw.trim()) {
                    out.insert(key.to_string(), json!(master_pw.trim()));
                }
            } else if !slave_masked.is_empty() {
                // на мастере пароль убран — убираем и на слейве
                out.insert(key.to_string(), Value::Null);
            }
            continue;
        }
        let desired = master_settings.get(key).or_else(|| def.get("default"));
        let Some(desired) = desired else { continue };
        if !json_eq(desired, &slave_val) {
            out.insert(key.to_string(), desired.clone());
        }
    }
    out
}

fn collect_files(dir: &Path, rel: &str, out: &mut Vec<(String, std::path::PathBuf)>) -> Result<(), String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let path = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        if rel.is_empty() && (name == "data" || name == "data.json") {
            continue; // данные плагина у каждой колонки свои
        }
        if name.ends_with(".tmp") || name.ends_with(".old") || name.ends_with(".write") {
            continue;
        }
        if ft.is_dir() {
            collect_files(&entry.path(), &path, out)?;
        } else if ft.is_file() {
            out.push((path, entry.path()));
        }
    }
    Ok(())
}

/// Zip с файлами плагина (plugin.json, main.*, бинарник, прочее), без data/ и data.json.
pub fn build_plugin_zip(dir: &Path) -> Result<Vec<u8>, String> {
    let mut files = Vec::new();
    collect_files(dir, "", &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut zw = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut total = 0usize;
    for (rel, path) in &files {
        let bytes = std::fs::read(path).map_err(|e| format!("чтение {rel}: {e}"))?;
        total += bytes.len();
        if total > 24 << 20 {
            return Err("пакет плагина больше 24 МБ".into());
        }
        zw.start_file(rel.as_str(), opts).map_err(|e| e.to_string())?;
        zw.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    let cursor = zw.finish().map_err(|e| e.to_string())?;
    Ok(cursor.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn catalog_repo_uses_community_source_only() {
        assert_eq!(catalog_repo(true, "xpoh697/yajarvis-plugin-music-assistant"), "");
        assert_eq!(catalog_repo(false, "xpoh697/yajarvis-plugin-music-assistant"), "xpoh697/yajarvis-plugin-music-assistant");
        assert_eq!(catalog_repo(false, "file"), "");
        assert_eq!(catalog_repo(false, "core"), "");
        assert_eq!(catalog_repo(false, ""), "");
        assert_eq!(catalog_repo(false, "bad name/repo"), "");
    }

    #[test]
    fn versions_and_fork_detection() {
        assert!(is_newer("0.11.10", "0.11.9"));
        assert!(is_newer("1.2.0", "1.1.9"));
        assert!(!is_newer("0.11.9", "0.11.9"));
        assert!(!is_newer("0.11.9", "0.11.10"));
        assert!(looks_fork("0.11.8-test"));
        assert!(!looks_fork("0.11.9"));
    }

    #[test]
    fn mask_matches_core() {
        assert_eq!(mask_password("short"), "•••");
        assert_eq!(mask_password("12345678"), "•••");
        assert_eq!(mask_password("123456789"), "•••6789");
        assert_eq!(mask_password("sk-abcdef123456"), "•••3456");
    }

    #[test]
    fn remote_plugins_install_from_github_even_on_same_arch() {
        // отсутствует или старее — каталог, даже если arch совпадает
        assert_eq!(
            remote_step("rust", "0.3.5", None, "", "xpoh697/yajarvis-plugin-music-assistant", false, false),
            Step::Catalog { update: false }
        );
        assert_eq!(
            remote_step("lua", "1.1.0", Some("1.0.0"), "justvladcreate/yajarvis-plugin-deepseek", "justvladcreate/yajarvis-plugin-deepseek", false, false),
            Step::Catalog { update: false }
        );
        // та же версия, но на слейве файловая установка — переставляем из GitHub ради проверки
        assert_eq!(
            remote_step("rust", "0.3.5", Some("0.3.5"), "file", "xpoh697/yajarvis-plugin-music-assistant", false, false),
            Step::Catalog { update: false }
        );
        // уже из того же репозитория и версия не старее — ничего
        assert_eq!(
            remote_step("rust", "0.3.5", Some("0.3.5"), "xpoh697/yajarvis-plugin-music-assistant", "xpoh697/yajarvis-plugin-music-assistant", false, false),
            Step::Nothing
        );
        assert_eq!(
            remote_step("rust", "0.3.5", Some("0.3.6"), "xpoh697/yajarvis-plugin-music-assistant", "xpoh697/yajarvis-plugin-music-assistant", false, false),
            Step::Nothing
        );
        // официальный Rust на форке не трогаем
        assert!(matches!(remote_step("rust", "1.0.0", None, "", "newfpv/YaJarvis", true, true), Step::Manual(_)));
    }

    #[test]
    fn decision_matrix() {
        // Lua: ставим и обновляем копией мастера на любой архитектуре
        assert_eq!(decide("lua", "", "1.0.0", None, "armv7", false), Step::Upload);
        assert_eq!(decide("lua", "", "1.1.0", Some("1.0.0"), "arm64", true), Step::Upload);
        assert_eq!(decide("lua", "", "1.0.0", Some("1.0.0"), "arm64", false), Step::Nothing);
        // Rust: та же архитектура — копия мастера
        assert_eq!(decide("rust", "arm64", "1.0.0", None, "arm64", false), Step::Upload);
        assert_eq!(decide("rust", "arm64", "1.1.0", Some("1.0.0"), "arm64", false), Step::Upload);
        // Rust: другая архитектура — из каталога
        assert_eq!(decide("rust", "arm64", "1.0.0", None, "armv7", false), Step::Catalog { update: false });
        assert_eq!(decide("rust", "arm64", "1.1.0", Some("1.0.0"), "armv7", false), Step::Catalog { update: true });
        // Rust на форке — не трогаем
        assert!(matches!(decide("rust", "arm64", "1.0.0", None, "arm64", true), Step::Manual(_)));
        // Актуальная версия — ничего
        assert_eq!(decide("rust", "arm64", "1.0.0", Some("1.0.0"), "armv7", true), Step::Nothing);
    }

    #[test]
    fn plugin_settings_patch_respects_passwords_and_defaults() {
        let defs = vec![
            json!({"key": "url", "type": "text"}),
            json!({"key": "enabled", "type": "bool", "default": true}),
            json!({"key": "user", "type": "text", "default": "admin"}),
            json!({"key": "password", "type": "password"}),
            json!({"key": "list", "type": "table", "default": [{"a": 1}]}),
        ];
        let mut master = Map::new();
        master.insert("url".into(), json!("http://nas"));
        master.insert("password".into(), json!("supersecret1234"));
        master.insert("list".into(), json!([{"a": 2}]));
        let slave = json!({
            "url": "http://old", "enabled": true, "user": "admin", "list": [{"a": 1}],
            "password": "•••1234"
        });
        let patch = plugin_settings_patch(&defs, &master, &slave);
        assert_eq!(patch.get("url"), Some(&json!("http://nas")));
        assert_eq!(patch.get("list"), Some(&json!([{"a": 2}])));
        // пароль с тем же хвостом не трогаем
        assert!(!patch.contains_key("password"));
        assert!(!patch.contains_key("enabled"));
        assert!(!patch.contains_key("user"));

        // новый пароль — хвост не совпал — отправляем
        let mut m2 = master.clone();
        m2.insert("password".into(), json!("newsecret5678"));
        let patch = plugin_settings_patch(&defs, &m2, &slave);
        assert_eq!(patch.get("password"), Some(&json!("newsecret5678")));

        // на мастере пароля нет — очищаем у слейва
        let mut m3 = master.clone();
        m3.remove("password");
        let patch = plugin_settings_patch(&defs, &m3, &slave);
        assert_eq!(patch.get("password"), Some(&Value::Null));
    }
}
