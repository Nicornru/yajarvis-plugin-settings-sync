//! Кнопка «Перенести ключи»: разбор бэкапа слейва, merge настроек и сборка минимального
//! bэкапа (backup.json + data/settings.json) для POST /api/backup/restore.
use crate::fields::Exclude;
use crate::profiles::find_slave_profile;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read, Write};

pub const FORMAT: &str = "yajarvis-backup";

/// Ключи, которые при restore остаются от слейва (железо, станция, форк, вход в панель).
const PRESERVE: &[&str] = &[
    "password_hash",
    "session_key",
    "mic_gain_db",
    "mic_boost_db",
    "wake_sensitivity",
    "wake_sensitivity_music",
    "wake_sensitivity_reply",
    "smart_volume",
    "smart_speaker_volume",
    "music_eq",
    "room_eq",
    "volume",
    "music_volume",
    "alice_duck",
    "alice_duck_db",
    "vol_scale",
    "led",
    "double_tap_scene",
    "alarm_button_only",
    "alarm_stream_url",
    "standalone_no_alice",
    "native_timers",
    "wake_profile",
    "train_mode",
    "train_voice_review",
    "train_limit_mb",
    "speaker_room",
    "ha_sound_target",
    "update_repo",
    "update_check",
    "update_auto",
    "update_auto_official",
    "update_auto_community",
    "no_stats",
    "auto_once",
    "dev_mode",
    "onboarded",
    "plugins_warned",
    "maintenance",
    "watchdog",
    "place_moved",
    "gemini4_added",
    "wake_words_migrated",
];

pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Достаёт манифест и settings.json из zip, скачанного через GET /api/backup.
pub fn read_backup_zip(bytes: &[u8]) -> Result<(Value, Value), String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("бэкап не zip: {e}"))?;
    let mut manifest = {
        let mut f = archive.by_name("backup.json").map_err(|_| "в бэкапе нет backup.json".to_string())?;
        let mut s = String::new();
        f.read_to_string(&mut s).map_err(|e| e.to_string())?;
        serde_json::from_str::<Value>(&s).map_err(|e| format!("backup.json: {e}"))?
    };
    let mut raw = {
        let mut f = archive.by_name("data/settings.json").map_err(|_| "в бэкапе нет settings.json".to_string())?;
        let mut b = Vec::new();
        f.read_to_end(&mut b).map_err(|e| e.to_string())?;
        b
    };
    let settings: Value = serde_json::from_slice(&raw).map_err(|e| format!("settings.json в бэкапе: {e}"))?;
    raw.clear();
    manifest = json!({
        "format": manifest.get("format").and_then(Value::as_str).unwrap_or(FORMAT),
        "schema_version": manifest.get("schema_version").and_then(Value::as_u64).unwrap_or(1),
        "app_version": manifest.get("app_version").and_then(Value::as_str).unwrap_or(""),
        "created_at": manifest.get("created_at").and_then(Value::as_str).unwrap_or(""),
        "model": manifest.get("model").and_then(Value::as_str).unwrap_or(""),
        "arch": manifest.get("arch").and_then(Value::as_str).unwrap_or(""),
    });
    Ok((manifest, settings))
}

fn copy_if_present(out: &mut Map<String, Value>, slave: &Map<String, Value>, key: &str) {
    match slave.get(key) {
        Some(v) if !v.is_null() => {
            out.insert(key.to_string(), v.clone());
        }
        _ => {
            out.remove(key);
        }
    }
}

/// Итоговые настройки для restore: мастер приносит всё (включая ключи), слейв сохраняет
/// перечисленное в PRESERVE, bt_*, железные части night/modes и громкость/подсветку профилей.
pub fn merge_for_keys(master: &Value, slave: &Value, exclude: &Exclude) -> Value {
    let mut out = master.as_object().cloned().unwrap_or_default();
    let sl = slave.as_object().cloned().unwrap_or_default();

    for &key in PRESERVE {
        copy_if_present(&mut out, &sl, key);
    }
    // всё, что начинается с bt_ (Bluetooth конкретной колонки)
    let bt_keys: Vec<String> = out.keys().filter(|k| k.starts_with("bt_")).cloned().collect();
    for k in bt_keys {
        copy_if_present(&mut out, &sl, &k);
    }

    // night: enabled/from/to от мастера, voice/bright/speaker — слейва
    if let Some(m_night) = master.get("night").and_then(Value::as_object) {
        let mut night = m_night.clone();
        if let Some(s_night) = slave.get("night").and_then(Value::as_object) {
            for k in ["voice", "bright", "speaker"] {
                if let Some(v) = s_night.get(k) {
                    night.insert(k.to_string(), v.clone());
                }
            }
        }
        out.insert("night".into(), Value::Object(night));
    }
    // modes: dnd/from/to/clock_in_dnd/offline_speech/alice_confirmations от мастера,
    // clock/brightness/lock_buttons — слейва
    if let Some(m_modes) = master.get("modes").and_then(Value::as_object) {
        let mut modes = m_modes.clone();
        if let Some(s_modes) = slave.get("modes").and_then(Value::as_object) {
            for k in ["clock", "brightness", "lock_buttons"] {
                if let Some(v) = s_modes.get(k) {
                    modes.insert(k.to_string(), v.clone());
                }
            }
        }
        out.insert("modes".into(), Value::Object(modes));
    }

    // profiles: список мастера; volume и led каждого — со слейва (по id или имени)
    if let Some(m_profiles) = master.get("profiles").and_then(Value::as_array) {
        let s_profiles = slave.get("profiles").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut profiles = Vec::with_capacity(m_profiles.len());
        for mp in m_profiles {
            let mut p = mp.clone();
            if let Some(obj) = p.as_object_mut() {
                if let Some(sp) = find_slave_profile(mp, &s_profiles) {
                    if let Some(v) = sp.get("volume") {
                        obj.insert("volume".into(), v.clone());
                    }
                    match sp.get("led") {
                        Some(v) if !v.is_null() => {
                            obj.insert("led".into(), v.clone());
                        }
                        _ => {
                            obj.remove("led");
                        }
                    }
                }
            }
            profiles.push(p);
        }
        // active: из мастера, но только на существующий профиль
        let active = master.get("active").and_then(Value::as_str).unwrap_or("");
        let exists = profiles.iter().any(|p| p.get("id").and_then(Value::as_str) == Some(active));
        let active = if exists || active.is_empty() {
            active.to_string()
        } else {
            profiles.first().and_then(|p| p.get("id")).and_then(Value::as_str).unwrap_or("").to_string()
        };
        out.insert("active".into(), Value::String(active));
        out.insert("profiles".into(), Value::Array(profiles));
    }
    let mut out = Value::Object(out);
    keep_excluded(&mut out, slave, exclude);
    out
}

fn get_ci<'a>(map: &'a Map<String, Value>, key: &str) -> Option<(&'a String, &'a Value)> {
    if let Some((k, v)) = map.get_key_value(key) {
        return Some((k, v));
    }
    map.iter().find(|(k, _)| k.eq_ignore_ascii_case(key))
}

fn get_path<'a>(v: &'a Value, segs: &[&str]) -> Option<&'a Value> {
    let (first, rest) = segs.split_first()?;
    let (_, child) = get_ci(v.as_object()?, first)?;
    if rest.is_empty() { Some(child) } else { get_path(child, rest) }
}

fn set_path(v: &mut Value, segs: &[&str], val: Value) {
    let Some((first, rest)) = segs.split_first() else {
        *v = val;
        return;
    };
    let Some(map) = v.as_object_mut() else { return };
    let key = get_ci(map, first).map(|(k, _)| k.clone()).unwrap_or_else(|| first.to_string());
    if rest.is_empty() {
        map.insert(key, val);
        return;
    }
    if !map.contains_key(&key) {
        map.insert(key.clone(), json!({}));
    }
    if let Some(child) = map.get_mut(&key) {
        set_path(child, rest, val);
    }
}

fn remove_path(v: &mut Value, segs: &[&str]) {
    let Some((first, rest)) = segs.split_first() else { return };
    let Some(map) = v.as_object_mut() else { return };
    let Some(key) = get_ci(map, first).map(|(k, _)| k.clone()) else { return };
    if rest.is_empty() {
        map.remove(&key);
    } else if let Some(child) = map.get_mut(&key) {
        remove_path(child, rest);
    }
}

/// Исключённые настройки при переносе ключей остаются слейва; если у слейва ключа нет,
/// убираем мастерский — тогда подставится значение по умолчанию, как и было на слейве.
fn keep_excluded(out: &mut Value, slave: &Value, exclude: &Exclude) {
    for path in &exclude.settings {
        let mut segs: Vec<&str> = path.split('.').filter(|s| !s.is_empty()).collect();
        if segs.is_empty() {
            continue;
        }
        if segs.len() == 1 && segs[0] == "radio" {
            segs[0] = "radio_off"; // в settings.json ключ называется radio_off
        }
        match get_path(slave, &segs) {
            Some(v) => set_path(out, &segs, v.clone()),
            None => remove_path(out, &segs),
        }
    }
}

/// Минимальный бэкап для restore: backup.json + data/settings.json, без плагинов
/// (иначе ядро запланирует переустановку нативных плагинов).
pub fn build_backup_zip(merged: &Value, manifest_template: &Value) -> Result<Vec<u8>, String> {
    let settings = serde_json::to_vec_pretty(merged).map_err(|e| e.to_string())?;
    let sha = sha256_hex(&settings);
    let manifest = json!({
        "format": manifest_template.get("format").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(FORMAT),
        "schema_version": manifest_template.get("schema_version").and_then(Value::as_u64).filter(|v| *v >= 1).unwrap_or(1),
        "app_version": manifest_template.get("app_version").and_then(Value::as_str).unwrap_or(""),
        "created_at": manifest_template.get("created_at").and_then(Value::as_str).unwrap_or(""),
        "model": manifest_template.get("model").and_then(Value::as_str).unwrap_or(""),
        "arch": manifest_template.get("arch").and_then(Value::as_str).unwrap_or(""),
        "files": [{"path": "settings.json", "sha256": sha, "size": settings.len()}],
        "plugins": []
    });
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut zw = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zw.start_file("backup.json", opts).map_err(|e| e.to_string())?;
    zw.write_all(&manifest_bytes).map_err(|e| e.to_string())?;
    zw.start_file("data/settings.json", opts).map_err(|e| e.to_string())?;
    zw.write_all(&settings).map_err(|e| e.to_string())?;
    let cursor = zw.finish().map_err(|e| e.to_string())?;
    Ok(cursor.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn master() -> Value {
        json!({
            "password_hash": "master-hash", "session_key": "master-key",
            "openai_key": "sk-openai", "yandex_token": "yandex-token", "vless": "vless://x",
            "home_assistant": {"url": "http://ha", "token": "ha-token", "aliases": {"a": "b"}},
            "ha_bridge_token": "bridge", "ha_phrases": [{"id": "h1", "text": "привет"}],
            "mic_gain_db": 10, "volume": 80, "led": {"enabled": true, "brightness": 90},
            "speaker_room": "Спальня", "update_repo": "newfpv/YaJarvis",
            "bt_name": "Jarvis", "bt_mode": "sink",
            "night": {"enabled": true, "from": "23:00", "to": "08:00", "voice": 20, "bright": 10, "speaker": 3},
            "modes": {"clock": true, "brightness": 60, "dnd": true, "from": "22:00", "to": "08:00",
                      "clock_in_dnd": true, "lock_buttons": false, "offline_speech": false, "alice_confirmations": true},
            "profiles": [
                {"id": "p1", "name": "Джарвис", "volume": 90, "led": {"enabled": true, "brightness": 90}, "fallback": ""},
                {"id": "p2", "name": "Алиса", "volume": 70}
            ],
            "active": "p2", "city": "Москва", "dns_servers": "1.1.1.1"
        })
    }

    fn slave() -> Value {
        json!({
            "password_hash": "slave-hash", "session_key": "slave-key",
            "openai_key": "", "yandex_token": "", "vless": "",
            "home_assistant": {}, "ha_bridge_token": "", "ha_phrases": [],
            "mic_gain_db": 25, "volume": 35, "led": {"enabled": false, "brightness": 15},
            "speaker_room": "Кухня", "update_repo": "Nicornru/YaJarvis",
            "bt_name": "Станция 1", "bt_mode": "source",
            "night": {"enabled": false, "from": "00:00", "to": "06:00", "voice": 55, "bright": 4, "speaker": 9},
            "modes": {"clock": false, "brightness": 20, "dnd": false, "from": "01:00", "to": "05:00",
                      "clock_in_dnd": false, "lock_buttons": true, "offline_speech": true, "alice_confirmations": false},
            "profiles": [
                {"id": "pslave", "name": " джарвис ", "volume": 50, "led": {"enabled": false, "brightness": 15}},
                {"id": "pold", "name": "Старый", "volume": 60}
            ],
            "active": "pold", "city": "Питер", "dns_servers": ""
        })
    }

    #[test]
    fn key_transfer_keeps_slave_hardware_and_identity() {
        let merged = merge_for_keys(&master(), &slave(), &Exclude::default());
        // мастер приносит секреты
        assert_eq!(merged["openai_key"], json!("sk-openai"));
        assert_eq!(merged["yandex_token"], json!("yandex-token"));
        assert_eq!(merged["vless"], json!("vless://x"));
        assert_eq!(merged["home_assistant"]["token"], json!("ha-token"));
        assert_eq!(merged["ha_bridge_token"], json!("bridge"));
        assert_eq!(merged["city"], json!("Москва"));
        assert_eq!(merged["dns_servers"], json!("1.1.1.1"));
        // слейв сохраняет вход в панель, железо, станцию и форк
        assert_eq!(merged["password_hash"], json!("slave-hash"));
        assert_eq!(merged["session_key"], json!("slave-key"));
        assert_eq!(merged["mic_gain_db"], json!(25));
        assert_eq!(merged["volume"], json!(35));
        assert_eq!(merged["led"], json!({"enabled": false, "brightness": 15}));
        assert_eq!(merged["speaker_room"], json!("Кухня"));
        assert_eq!(merged["update_repo"], json!("Nicornru/YaJarvis"));
        assert_eq!(merged["bt_name"], json!("Станция 1"));
        assert_eq!(merged["bt_mode"], json!("source"));
        // night/modes — гибрид
        assert_eq!(merged["night"], json!({"enabled": true, "from": "23:00", "to": "08:00", "voice": 55, "bright": 4, "speaker": 9}));
        assert_eq!(merged["modes"], json!({"clock": false, "brightness": 20, "dnd": true, "from": "22:00", "to": "08:00",
            "clock_in_dnd": true, "lock_buttons": true, "offline_speech": false, "alice_confirmations": true}));
        // профили мастера, volume/led — со слейва по имени/id
        assert_eq!(merged["profiles"][0]["id"], json!("p1"));
        assert_eq!(merged["profiles"][0]["volume"], json!(50));
        assert_eq!(merged["profiles"][0]["led"], json!({"enabled": false, "brightness": 15}));
        assert_eq!(merged["profiles"][1]["volume"], json!(70));
        assert_eq!(merged["profiles"].as_array().unwrap().len(), 2);
        assert_eq!(merged["active"], json!("p2"));
    }

    #[test]
    fn excluded_settings_stay_with_slave_on_key_transfer() {
        let ex = Exclude::from_settings(
            json!({
                "exclude": [
                    {"kind": "Настройка", "value": "city"},
                    {"kind": "Настройка", "value": "night.from"},
                    {"kind": "Настройка", "value": "openai_key"}
                ]
            })
            .as_object()
            .unwrap(),
        );
        let merged = merge_for_keys(&master(), &slave(), &ex);
        assert_eq!(merged["city"], json!("Питер"));
        assert_eq!(merged["openai_key"], json!(""));
        assert_eq!(merged["night"]["from"], json!("00:00"));
        assert_eq!(merged["night"]["enabled"], json!(true));
        assert_eq!(merged["night"]["voice"], json!(55));
        assert_eq!(merged["yandex_token"], json!("yandex-token"));
    }

    #[test]
    fn minimal_backup_zip_has_valid_manifest_and_roundtrips() {
        let merged = merge_for_keys(&master(), &slave(), &Exclude::default());
        let template = json!({"format": "yajarvis-backup", "schema_version": 1, "app_version": "0.11.6",
                              "created_at": "2026-12-29T10:00:00Z", "model": "mini1", "arch": "armv7"});
        let bytes = build_backup_zip(&merged, &template).unwrap();
        let (tpl, settings) = read_backup_zip(&bytes).unwrap();
        assert_eq!(tpl["format"], json!("yajarvis-backup"));
        assert_eq!(tpl["schema_version"], json!(1));
        assert_eq!(settings["openai_key"], json!("sk-openai"));
        assert_eq!(settings["password_hash"], json!("slave-hash"));
        // полный манифест внутри zip — как его увидит ядро при restore
        let mut archive = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
        let mut raw_text = String::new();
        archive.by_name("backup.json").unwrap().read_to_string(&mut raw_text).unwrap();
        let manifest: Value = serde_json::from_str(&raw_text).unwrap();
        assert_eq!(manifest["format"], json!("yajarvis-backup"));
        assert_eq!(manifest["schema_version"], json!(1));
        assert_eq!(manifest["app_version"], json!("0.11.6"));
        assert_eq!(manifest["model"], json!("mini1"));
        assert_eq!(manifest["arch"], json!("armv7"));
        assert_eq!(manifest["plugins"], json!([]));
        let files = manifest["files"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["path"], json!("settings.json"));
        let raw = serde_json::to_vec_pretty(&settings).unwrap();
        assert_eq!(files[0]["sha256"], json!(sha256_hex(&raw)));
        assert_eq!(files[0]["size"], json!(raw.len()));
    }
}
