//! Характеры: подбор слейв-профиля и сборка payload для PUT /api/profile.
use crate::fields::json_eq;
use serde_json::Value;
use std::collections::HashMap;

fn name_of(v: &Value) -> String {
    v.get("name").and_then(Value::as_str).unwrap_or("").trim().to_lowercase()
}

/// Профиль слейва для профиля мастера: сначала по id, потом по имени без учёта регистра.
pub fn find_slave_profile<'a>(master: &Value, slaves: &'a [Value]) -> Option<&'a Value> {
    let mid = master.get("id").and_then(Value::as_str).unwrap_or("");
    if !mid.is_empty() {
        if let Some(s) = slaves.iter().find(|s| s.get("id").and_then(Value::as_str) == Some(mid)) {
            return Some(s);
        }
    }
    let mname = name_of(master);
    if mname.is_empty() {
        return None;
    }
    slaves.iter().find(|s| name_of(s) == mname)
}

/// Payload профиля: поля мастера + id слейва (пусто — создать),
/// volume и led остаются у слейва, prompt/fallback переводятся на id слейва.
pub fn build_profile_payload(
    master: &Value,
    slave: Option<&Value>,
    target_id: &str,
    prompt_map: &HashMap<String, String>,
    profile_map: &HashMap<String, String>,
) -> Value {
    let mut payload = master.clone();
    let Some(obj) = payload.as_object_mut() else { return payload };
    obj.insert("id".into(), Value::String(target_id.to_string()));
    if let Some(mp) = master.get("prompt").and_then(Value::as_str) {
        let mapped = prompt_map.get(mp).cloned().unwrap_or_else(|| mp.to_string());
        obj.insert("prompt".into(), Value::String(mapped));
    }
    let mf = master.get("fallback").and_then(Value::as_str).unwrap_or("");
    let mapped_fb = if mf.is_empty() { String::new() } else { profile_map.get(mf).cloned().unwrap_or_default() };
    obj.insert("fallback".into(), Value::String(mapped_fb));
    if let Some(sp) = slave {
        let so = sp.as_object();
        // Громкость и подсветка профиля — железо слейва.
        match so.and_then(|s| s.get("volume")) {
            Some(v) => {
                obj.insert("volume".into(), v.clone());
            }
            None => {
                obj.remove("volume");
            }
        }
        match so.and_then(|s| s.get("led")) {
            Some(v) if !v.is_null() => {
                obj.insert("led".into(), v.clone());
            }
            _ => {
                obj.remove("led");
            }
        }
    }
    payload
}

/// Совпадает ли payload с текущим профилем слейва (чтобы не дёргать PUT зря:
/// каждый PUT перезагружает слушателя на колонке).
pub fn payload_matches(payload: &Value, slave: &Value) -> bool {
    let (Some(p), Some(s)) = (payload.as_object(), slave.as_object()) else { return false };
    let mut keys: Vec<&String> = p.keys().collect();
    for k in s.keys() {
        if !p.contains_key(k) {
            keys.push(k);
        }
    }
    keys.iter().all(|k| {
        let pv = p.get(*k).cloned().unwrap_or(Value::Null);
        let sv = s.get(*k).cloned().unwrap_or(Value::Null);
        // null и отсутствие ключа в Option-полях ядра равнозначны
        if pv.is_null() && sv.is_null() {
            return true;
        }
        json_eq(&pv, &sv)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn master_profile() -> Value {
        json!({
            "id": "p2973d57c", "name": "Джарвис", "color": 2, "mode": "classic", "engine": "classic",
            "voice": "valtz", "prompt": "c1111", "llm_engine": "opencode-go", "llm_model": "hy4-flash",
            "tts_engine": "station-voice", "tts_voice": "valtz", "stt_engine": "tinyasr-classic",
            "volume": 90, "idle_s": 8.0, "single_reply": false, "stt_silence_s": 0.7,
            "city": "Москва", "timezone": "Europe/Moscow", "wake_words": ["jarvis"],
            "fallback": "p1",
            "led": {"enabled": true, "brightness": 45}
        })
    }

    #[test]
    fn matches_by_id_then_name() {
        let slaves = vec![json!({"id": "px", "name": "Алиса"}), json!({"id": "py", "name": " джарвис "})];
        let m = master_profile();
        // id нет на слейве — находим по имени
        assert_eq!(find_slave_profile(&m, &slaves).unwrap()["id"], json!("py"));
        let by_id = vec![json!({"id": "p2973d57c", "name": "Другое имя"})];
        assert_eq!(find_slave_profile(&m, &by_id).unwrap()["id"], json!("p2973d57c"));
        let none: Vec<Value> = vec![];
        assert!(find_slave_profile(&m, &none).is_none());
    }

    #[test]
    fn payload_keeps_slave_volume_and_led_and_maps_ids() {
        let m = master_profile();
        let slave = json!({"id": "pslave", "name": "Джарвис", "volume": 42, "led": {"enabled": false, "brightness": 15},
                           "prompt": "cold", "fallback": "pold"});
        let mut prompts = HashMap::new();
        prompts.insert("c1111".into(), "cnew".into());
        let mut profiles = HashMap::new();
        profiles.insert("p1".into(), "p1".into());
        let p = build_profile_payload(&m, Some(&slave), "pslave", &prompts, &profiles);
        assert_eq!(p["id"], json!("pslave"));
        assert_eq!(p["volume"], json!(42));
        assert_eq!(p["led"], json!({"enabled": false, "brightness": 15}));
        assert_eq!(p["prompt"], json!("cnew"));
        assert_eq!(p["fallback"], json!("p1"));
        assert_eq!(p["llm_engine"], json!("opencode-go"));
        assert_eq!(p["wake_words"], json!(["jarvis"]));
    }

    #[test]
    fn unknown_fallback_is_cleared_and_new_profile_keeps_master_volume() {
        let m = master_profile();
        let p = build_profile_payload(&m, None, "", &HashMap::new(), &HashMap::new());
        assert_eq!(p["id"], json!(""));
        assert_eq!(p["volume"], json!(90));
        assert_eq!(p["fallback"], json!(""));
    }

    #[test]
    fn payload_matches_slave_profile_when_equal() {
        let m = master_profile();
        let p = build_profile_payload(&m, None, "p1", &HashMap::new(), &HashMap::new());
        let mut s = p.clone();
        s["fallback"] = json!("");
        // master fallback "p1" не отображён (profile_map пуст) -> payload fallback ""
        assert_eq!(p["fallback"], json!(""));
        assert!(payload_matches(&p, &s));
        s["city"] = json!("Питер");
        assert!(!payload_matches(&p, &s));
    }
}
