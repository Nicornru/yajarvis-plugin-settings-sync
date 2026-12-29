//! Сборка patch для PUT /api/settings: только переносимое, только изменённое,
//! с по-полевым мержем составных night/modes и сохранением железных полей слейва.
use serde_json::{json, Map, Value};
use std::collections::HashSet;

/// Список исключений из настроек плагина: что не трогать на слейвах.
#[derive(Clone, Debug, Default)]
pub struct Exclude {
    pub plugins: HashSet<String>,
    pub settings: HashSet<String>,
}

fn norm(s: &str) -> String {
    s.trim().to_lowercase()
}

impl Exclude {
    pub fn from_rows(rows: &[Value]) -> Self {
        let mut ex = Self::default();
        for row in rows {
            let kind = norm(row.get("kind").and_then(Value::as_str).unwrap_or(""));
            let value = norm(row.get("value").and_then(Value::as_str).unwrap_or(""));
            if value.is_empty() {
                continue;
            }
            match kind.as_str() {
                "плагин" | "plugin" => {
                    ex.plugins.insert(value);
                }
                "настройка" | "setting" => {
                    ex.settings.insert(value);
                }
                _ => {}
            }
        }
        ex
    }

    pub fn from_settings(s: &Map<String, Value>) -> Self {
        let mut ex = Self::default();
        for row in s.get("exclude").and_then(Value::as_array).into_iter().flatten() {
            if let Some(what) = row.get("what").and_then(Value::as_str) {
                if let Some((kind, value)) = what.split_once(':') {
                    ex.add(kind, value);
                }
            } else if let Some(rows) = row.as_object() {
                // старая таблица kind/value (до 1.2.1)
                let kind = rows.get("kind").and_then(Value::as_str).unwrap_or("");
                let value = rows.get("value").and_then(Value::as_str).unwrap_or("");
                ex.add(kind, value);
            }
        }
        ex
    }

    pub fn add(&mut self, kind: &str, value: &str) -> bool {
        let v = norm(value);
        if v.is_empty() {
            return false;
        }
        match norm(kind).as_str() {
            "плагин" | "plugin" => self.plugins.insert(v),
            "настройка" | "setting" => self.settings.insert(v),
            _ => false,
        }
    }

    pub fn remove(&mut self, kind: &str, value: &str) -> bool {
        let v = norm(value);
        match norm(kind).as_str() {
            "плагин" | "plugin" => self.plugins.remove(&v),
            "настройка" | "setting" => self.settings.remove(&v),
            _ => false,
        }
    }

    /// Канонические строки для таблицы `exclude` в настройках плагина.
    pub fn rows(&self) -> Vec<Value> {
        let mut plugins: Vec<&String> = self.plugins.iter().collect();
        plugins.sort();
        let mut settings: Vec<&String> = self.settings.iter().collect();
        settings.sort();
        let mut out = Vec::with_capacity(plugins.len() + settings.len());
        for id in plugins {
            out.push(json!({"kind": "Плагин", "value": id}));
        }
        for key in settings {
            out.push(json!({"kind": "Настройка", "value": key}));
        }
        out
    }

    pub fn skips_plugin(&self, id: &str) -> bool {
        self.plugins.contains(&norm(id))
    }

    /// Путь через точку: `city`, `memory`, `night.from`, `vpn.openai`.
    /// Верхний ключ исключает всё вложенное: `night` скрывает и `night.from`.
    pub fn skips(&self, path: &str) -> bool {
        let p = norm(path);
        if self.settings.contains(&p) {
            return true;
        }
        p.split('.').next().is_some_and(|top| self.settings.contains(top))
    }
}

pub const GENERAL_KEYS: &[&str] = &[
    "wake_enabled",
    "wake_interrupt",
    "voice_barge_in",
    "end_chime",
    "wake_reply_enabled",
    "wake_reply_instant",
    "wake_reply_sound",
    "voice_error_alice",
    "wake_check",
    "follow_up_s",
    "city",
    "timezone",
    "language",
    "music_source",
    "alarm_prep",
    "bio_enabled",
    "counteractivation_enabled",
    "gemini_voice_likes",
];

/// Что можно исключить из синхронизации: ключ и человеческое название для списка.
pub const SETTING_LABELS: &[(&str, &str)] = &[
    ("wake_enabled", "Слово пробуждения"),
    ("wake_interrupt", "Перебивать ответ"),
    ("voice_barge_in", "Голосовое перебивание"),
    ("end_chime", "Звук окончания ответа"),
    ("wake_reply_enabled", "Ответ на пробуждение"),
    ("wake_reply_instant", "Мгновенный ответ"),
    ("wake_reply_sound", "Звук ответа"),
    ("voice_error_alice", "Голос ошибки Алисы"),
    ("wake_check", "Проверка пробуждения"),
    ("follow_up_s", "Пауза продолжения разговора"),
    ("city", "Город"),
    ("timezone", "Часовой пояс"),
    ("language", "Язык"),
    ("music_source", "Источник музыки"),
    ("radio", "Радио"),
    ("memory", "Память"),
    ("bio_enabled", "Биометрия"),
    ("bio_thresholds", "Пороги биометрии"),
    ("counteractivation_enabled", "Контрпробуждение"),
    ("gemini_voice_likes", "Лайки голосов Gemini"),
    ("alarm_prep", "Подготовка будильника"),
    ("night", "Ночной режим (весь)"),
    ("night.enabled", "Ночной режим: включён"),
    ("night.from", "Ночной режим: с"),
    ("night.to", "Ночной режим: до"),
    ("modes", "Режимы (все)"),
    ("modes.dnd", "Режим «Не беспокоить»"),
    ("modes.from", "Режим DND: с"),
    ("modes.to", "Режим DND: до"),
    ("modes.clock_in_dnd", "Часы в DND"),
    ("modes.offline_speech", "Офлайн-ответы"),
    ("modes.alice_confirmations", "Подтверждения Алисы"),
    ("dns_servers", "DNS-серверы"),
    ("dns_mode", "Режим DNS"),
    ("local_domain", "Локальный домен"),
    ("lan_only", "Только из домашней сети"),
    ("home_via", "Домашние команды через"),
    ("home_use", "Дом: все сервисы"),
    ("vpn", "VPN: все сервисы"),
    ("vpn_auto_switch", "VPN: автопереключение"),
];

pub fn setting_label(key: &str) -> String {
    let k = norm(key);
    SETTING_LABELS
        .iter()
        .find(|(key, _)| *key == k)
        .map(|(_, label)| (*label).to_owned())
        .unwrap_or_else(|| key.to_owned())
}

/// Пары (ключ, подпись) для списка исключений: обычные настройки плюс
/// реальные сервисы из `vpn` и `home_use`, если они есть у мастера.
pub fn setting_choices(master: &Value) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = SETTING_LABELS
        .iter()
        .map(|(k, l)| ((*k).to_owned(), (*l).to_owned()))
        .collect();
    for (group, title) in [("vpn", "VPN"), ("home_use", "Дом")] {
        let Some(obj) = master.get(group).and_then(Value::as_object) else { continue };
        let mut keys: Vec<&String> = obj.keys().collect();
        keys.sort();
        for k in keys {
            let path = format!("{group}.{}", norm(k));
            if out.iter().any(|(p, _)| p == &path) {
                continue;
            }
            out.push((path, format!("{title}: {k}")));
        }
    }
    out
}

/// Числовое равенство (5.0 == 5), вложенные объекты/массивы — рекурсивно.
pub fn json_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| json_eq(v, w)))
        }
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(v, w)| json_eq(v, w)),
        _ => a == b,
    }
}

pub struct Patch {
    /// Для PUT /api/settings (без bio_thresholds — он уходит отдельным запросом).
    pub core: Value,
    pub bio: Option<Value>,
    /// Значение memory, если его отправили (сохранить в кеш для этого слейва).
    pub memory_sent: Option<Value>,
}

pub fn compute_dns_effective(mode: &str, servers: &str) -> String {
    let m = mode.trim().to_ascii_lowercase();
    if !m.is_empty() {
        m
    } else if servers.trim().is_empty() {
        "auto".into()
    } else {
        "custom".into()
    }
}

/// Строит patch настроек.
/// `master` — settings.json мастера, `slave_state` — GET /api/state слейва,
/// `memory_last` — последнее отправленное на слейв значение memory (его нет в /api/state).
pub fn build_patch(
    master: &Value,
    slave_state: &Value,
    want_general: bool,
    want_network: bool,
    memory_last: Option<&Value>,
    exclude: &Exclude,
) -> Patch {
    let mut patch = Map::new();
    let mut bio = None;
    let mut memory_sent = None;
    let ss = &slave_state["settings"];
    let sm = ss.as_object();
    let mm = master.as_object();

    if want_general {
        for &k in GENERAL_KEYS {
            if exclude.skips(k) {
                continue;
            }
            // Трогаем только то, что слейв знает и показывает в /api/state:
            // у старых прошивок нет новых полей, и PUT с ними отклонил бы весь патч.
            let slave_known = sm.and_then(|s| s.get(k)).is_some() || k == "gemini_voice_likes";
            if !slave_known {
                continue;
            }
            let mval = if k == "gemini_voice_likes" {
                mm.and_then(|m| m.get(k)).cloned().unwrap_or_else(|| json!([]))
            } else {
                match mm.and_then(|m| m.get(k)) {
                    Some(v) => v.clone(),
                    None => continue,
                }
            };
            let sval_raw = sm.and_then(|s| s.get(k)).cloned().unwrap_or(Value::Null);
            let sval = if k == "gemini_voice_likes" && sval_raw.is_null() { json!([]) } else { sval_raw };
            if !json_eq(&mval, &sval) {
                patch.insert(k.to_string(), mval);
            }
        }
        // memory: в /api/state его нет — сравниваем с тем, что отправляли в прошлый раз.
        let desired_memory = mm.and_then(|m| m.get("memory")).cloned().unwrap_or_else(|| json!({}));
        if !exclude.skips("memory") && memory_last != Some(&desired_memory) {
            patch.insert("memory".into(), desired_memory.clone());
            memory_sent = Some(desired_memory);
        }
        // radio: в настройках radio_off, в API и /api/state — radio (true = включено).
        if sm.and_then(|s| s.get("radio")).is_some() && !(exclude.skips("radio") || exclude.skips("radio_off")) {
            let radio_off = mm.and_then(|m| m.get("radio_off")).and_then(Value::as_bool).unwrap_or(false);
            let desired_radio = !radio_off;
            if sm.and_then(|s| s.get("radio")).and_then(Value::as_bool) != Some(desired_radio) {
                patch.insert("radio".into(), json!(desired_radio));
            }
        }
        // night: от мастера только enabled/from/to; голос, яркость и громкость — слейва.
        let m_night = &master["night"];
        let s_night = &ss["night"];
        if let (Some(m_obj), Some(s_obj)) = (m_night.as_object(), s_night.as_object()) {
            let mut merged = s_obj.clone();
            for k in ["enabled", "from", "to"] {
                if merged.contains_key(k) && !exclude.skips(&format!("night.{k}")) {
                    if let Some(v) = m_obj.get(k) {
                        merged.insert(k.to_string(), v.clone());
                    }
                }
            }
            if !json_eq(&Value::Object(merged.clone()), s_night) {
                patch.insert("night".into(), Value::Object(merged));
            }
        }
        // modes: от мастера dnd/from/to/clock_in_dnd/offline_speech/alice_confirmations;
        // часы, яркость и блокировка кнопок — слейва. Ключи, которых нет у слейва, не шлём.
        let m_modes = &master["modes"];
        let s_modes = &ss["modes"];
        if let (Some(m_obj), Some(s_obj)) = (m_modes.as_object(), s_modes.as_object()) {
            let mut merged = s_obj.clone();
            for k in ["dnd", "from", "to", "clock_in_dnd", "offline_speech", "alice_confirmations"] {
                if merged.contains_key(k) && !exclude.skips(&format!("modes.{k}")) {
                    if let Some(v) = m_obj.get(k) {
                        merged.insert(k.to_string(), v.clone());
                    }
                }
            }
            if !json_eq(&Value::Object(merged.clone()), s_modes) {
                patch.insert("modes".into(), Value::Object(merged));
            }
        }
        // bio_thresholds: отдельным запросом, чтобы ошибка профиля не срывала остальное.
        if ss.get("bio_thresholds").is_some() && !exclude.skips("bio_thresholds") {
            if let Some(mval) = mm.and_then(|m| m.get("bio_thresholds")) {
                if !json_eq(mval, &ss["bio_thresholds"]) {
                    bio = Some(mval.clone());
                }
            }
        }
    }

    if want_network {
        if ss.get("dns_servers").is_some() && !exclude.skips("dns_servers") {
            let s_servers = ss.get("dns_servers").and_then(Value::as_str).unwrap_or("");
            let m_servers = mm.and_then(|m| m.get("dns_servers")).and_then(Value::as_str).unwrap_or("");
            if m_servers.trim() != s_servers.trim() {
                patch.insert("dns_servers".into(), json!(m_servers));
            }
            if ss.get("dns_mode").is_some() && !exclude.skips("dns_mode") {
                let m_mode_raw = mm.and_then(|m| m.get("dns_mode")).and_then(Value::as_str).unwrap_or("");
                let s_mode = ss.get("dns_mode").and_then(Value::as_str).unwrap_or("");
                let desired_mode = compute_dns_effective(m_mode_raw, m_servers);
                if desired_mode != s_mode && !(desired_mode == "custom" && m_servers.trim().is_empty()) {
                    patch.insert("dns_mode".into(), json!(desired_mode));
                }
            }
        }
        if ss.get("local_domain").is_some() && !exclude.skips("local_domain") {
            let desired = mm.and_then(|m| m.get("local_domain")).and_then(Value::as_str).unwrap_or("");
            if ss.get("local_domain").and_then(Value::as_str) != Some(desired) {
                patch.insert("local_domain".into(), json!(desired));
            }
        }
        for k in ["lan_only", "home_via"] {
            if ss.get(k).is_none() || exclude.skips(k) {
                continue;
            }
            if let Some(mval) = mm.and_then(|m| m.get(k)) {
                if ss.get(k) != Some(mval) {
                    patch.insert(k.to_string(), mval.clone());
                }
            }
        }
        // home_use: patch сливает ключи; сравниваем каждый ключ мастера с состоянием слейва.
        if ss.get("home_use").is_some() {
            if let Some(m_home) = mm.and_then(|m| m.get("home_use")).and_then(Value::as_object) {
                let s_home = ss.get("home_use").cloned().unwrap_or_else(|| json!({}));
                let mut changed = Map::new();
                for (k, v) in m_home {
                    if exclude.skips(&format!("home_use.{k}")) {
                        continue;
                    }
                    if s_home.get(k) != Some(v) {
                        changed.insert(k.clone(), v.clone());
                    }
                }
                if !changed.is_empty() {
                    patch.insert("home_use".into(), Value::Object(changed));
                }
            }
        }
        // vpn: patch сливает ключи; состояние слейва — эффективные значения use_vpn.
        if slave_state.get("vpn").and_then(Value::as_object).is_some() {
            if let Some(m_vpn) = mm.and_then(|m| m.get("vpn")).and_then(Value::as_object) {
                let s_vpn = &slave_state["vpn"];
                let mut changed = Map::new();
                for (k, v) in m_vpn {
                    if exclude.skips(&format!("vpn.{k}")) {
                        continue;
                    }
                    if s_vpn.get(k) != Some(v) {
                        changed.insert(k.clone(), v.clone());
                    }
                }
                if !changed.is_empty() {
                    patch.insert("vpn".into(), Value::Object(changed));
                }
            }
        }
        if slave_state.get("vpn_auto_switch").is_some() && !exclude.skips("vpn_auto_switch") {
            let desired = mm.and_then(|m| m.get("vpn_auto_switch")).and_then(Value::as_bool).unwrap_or(false);
            if slave_state.get("vpn_auto_switch").and_then(Value::as_bool) != Some(desired) {
                patch.insert("vpn_auto_switch".into(), json!(desired));
            }
        }
    }

    Patch { core: Value::Object(patch), bio, memory_sent }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn master() -> Value {
        json!({
            "wake_enabled": true, "wake_interrupt": true, "voice_barge_in": false, "end_chime": true,
            "wake_reply_enabled": true, "wake_reply_instant": false, "wake_reply_sound": "voice",
            "voice_error_alice": true, "wake_check": false,
            "follow_up_s": 5.0, "city": "Москва", "timezone": "Europe/Moscow", "language": "ru",
            "music_source": "navidrome", "alarm_prep": {"minutes": 15, "devices": [], "summary": false},
            "bio_enabled": false, "counteractivation_enabled": false,
            "gemini_voice_likes": [],
            "radio_off": false,
            "memory": {"separate": true, "model": "x"},
            "bio_thresholds": {"p1": 80.0},
            "night": {"enabled": true, "from": "23:30", "to": "07:30", "voice": 20, "bright": 10, "speaker": 3},
            "modes": {"clock": true, "brightness": 60, "dnd": true, "from": "22:00", "to": "08:00",
                      "clock_in_dnd": true, "lock_buttons": false, "offline_speech": false, "alice_confirmations": true},
            "dns_servers": "1.1.1.1", "dns_mode": "custom", "local_domain": "home",
            "lan_only": true, "home_via": "jarvis", "home_use": {"yandex": true},
            "vpn": {"openai": false}, "vpn_auto_switch": true,
            "mic_gain_db": 99, "volume": 99, "wake_sensitivity": 9
        })
    }

    fn slave_state() -> Value {
        json!({
            "settings": {
                "wake_enabled": true, "wake_interrupt": true, "voice_barge_in": true, "end_chime": false,
                "wake_reply_enabled": true, "wake_reply_instant": false, "wake_reply_sound": "voice",
                "voice_error_alice": true, "wake_check": true,
                "follow_up_s": 5, "city": "Санкт-Петербург", "timezone": "Europe/Moscow", "language": "ru",
                "music_source": "alice", "alarm_prep": {"minutes": 15, "devices": [], "summary": false},
                "bio_enabled": false, "counteractivation_enabled": true,
                "radio": false,
                "bio_thresholds": {"p1": 81.5},
                "night": {"enabled": false, "from": "23:00", "to": "08:00", "voice": 35, "bright": 5, "speaker": 8},
                "modes": {"clock": false, "brightness": 30, "dnd": false, "from": "23:00", "to": "07:00",
                          "clock_in_dnd": false, "lock_buttons": true, "offline_speech": true, "alice_confirmations": false},
                "dns_servers": "", "dns_mode": "auto", "local_domain": "",
                "lan_only": false, "home_via": "alice", "home_use": {"yandex": false},
                "mic_gain_db": 20, "volume": 30
            },
            "vpn": {"openai": true},
            "vpn_auto_switch": false
        })
    }

    #[test]
    fn patch_contains_only_transferable_differences_and_keeps_slave_hardware() {
        let p = build_patch(&master(), &slave_state(), true, true, None, &Exclude::default());
        let core = p.core.as_object().unwrap();
        // железо мастера не попадает
        for k in ["mic_gain_db", "volume", "wake_sensitivity"] {
            assert!(!core.contains_key(k), "{k}");
        }
        // равное не шлётся
        for k in ["wake_enabled", "timezone", "follow_up_s", "voice_error_alice", "alarm_prep"] {
            assert!(!core.contains_key(k), "{k}");
        }
        // различающееся шлётся
        assert_eq!(core["city"], json!("Москва"));
        assert_eq!(core["voice_barge_in"], json!(false));
        assert_eq!(core["end_chime"], json!(true));
        assert_eq!(core["wake_check"], json!(false));
        assert_eq!(core["music_source"], json!("navidrome"));
        assert_eq!(core["counteractivation_enabled"], json!(false));
        assert_eq!(core["radio"], json!(true));
        assert_eq!(core["memory"], json!({"separate": true, "model": "x"}));
        assert_eq!(p.memory_sent, Some(json!({"separate": true, "model": "x"})));
        // night: мастер приносит enabled/from/to, слейв сохраняет voice/bright/speaker
        assert_eq!(core["night"], json!({"enabled": true, "from": "23:30", "to": "07:30", "voice": 35, "bright": 5, "speaker": 8}));
        // modes: мастер приносит dnd/from/to/clock_in_dnd/offline_speech/alice_confirmations,
        // слейв сохраняет clock/brightness/lock_buttons
        assert_eq!(
            core["modes"],
            json!({"clock": false, "brightness": 30, "dnd": true, "from": "22:00", "to": "08:00",
                   "clock_in_dnd": true, "lock_buttons": true, "offline_speech": false, "alice_confirmations": true})
        );
        // сеть
        assert_eq!(core["dns_servers"], json!("1.1.1.1"));
        assert_eq!(core["dns_mode"], json!("custom"));
        assert_eq!(core["local_domain"], json!("home"));
        assert_eq!(core["lan_only"], json!(true));
        assert_eq!(core["home_via"], json!("jarvis"));
        assert_eq!(core["home_use"], json!({"yandex": true}));
        assert_eq!(core["vpn"], json!({"openai": false}));
        assert_eq!(core["vpn_auto_switch"], json!(true));
        // bio — отдельно
        assert_eq!(p.bio, Some(json!({"p1": 80.0})));
        assert!(!core.contains_key("bio_thresholds"));
    }

    #[test]
    fn matching_state_produces_empty_patch_and_memory_cache_skips_repeat() {
        let m = master();
        let mut s = slave_state();
        // приведём слейв к мастеру
        s["settings"]["voice_barge_in"] = json!(false);
        s["settings"]["end_chime"] = json!(true);
        s["settings"]["wake_check"] = json!(false);
        s["settings"]["city"] = json!("Москва");
        s["settings"]["music_source"] = json!("navidrome");
        s["settings"]["counteractivation_enabled"] = json!(false);
        s["settings"]["radio"] = json!(true);
        s["settings"]["bio_thresholds"] = json!({"p1": 80.0});
        s["settings"]["night"] = json!({"enabled": true, "from": "23:30", "to": "07:30", "voice": 35, "bright": 5, "speaker": 8});
        s["settings"]["modes"] = json!({"clock": false, "brightness": 30, "dnd": true, "from": "22:00", "to": "08:00",
            "clock_in_dnd": true, "lock_buttons": true, "offline_speech": false, "alice_confirmations": true});
        s["settings"]["dns_servers"] = json!("1.1.1.1");
        s["settings"]["dns_mode"] = json!("custom");
        s["settings"]["local_domain"] = json!("home");
        s["settings"]["lan_only"] = json!(true);
        s["settings"]["home_via"] = json!("jarvis");
        s["settings"]["home_use"] = json!({"yandex": true});
        s["vpn"] = json!({"openai": false});
        s["vpn_auto_switch"] = json!(true);
        // память уже отправляли ранее — повторно не шлём
        let p = build_patch(&m, &s, true, true, Some(&json!({"separate": true, "model": "x"})), &Exclude::default());
        assert_eq!(p.core, json!({}), "patch: {}", p.core);
        assert!(p.bio.is_none());
        assert!(p.memory_sent.is_none());
        // без кеша память отправится один раз
        let p = build_patch(&m, &s, true, true, None, &Exclude::default());
        assert_eq!(p.core, json!({"memory": {"separate": true, "model": "x"}}));
    }

    #[test]
    fn groups_can_be_disabled() {
        let p = build_patch(&master(), &slave_state(), false, false, None, &Exclude::default());
        assert_eq!(p.core, json!({}));
        let p = build_patch(&master(), &slave_state(), true, false, Some(&json!({"separate": true, "model": "x"})), &Exclude::default());
        assert!(p.core.get("dns_servers").is_none());
        assert!(p.core.get("city").is_some());
    }

    #[test]
    fn exclude_skips_plugins_settings_and_nested_paths() {
        let ex = Exclude::from_settings(
            json!({
                "exclude": [
                    {"kind": "Плагин", "value": " Weather "},
                    {"kind": "Настройка", "value": "CITY"},
                    {"kind": "Настройка", "value": "night.from"},
                    {"kind": "Настройка", "value": "vpn.openai"},
                    {"kind": "Настройка", "value": "home_use.yandex"},
                    {"kind": "Настройка", "value": "memory"},
                    {"kind": "Настройка", "value": "radio_off"},
                ]
            })
            .as_object()
            .unwrap(),
        );
        assert!(ex.skips_plugin("weather"));
        assert!(!ex.skips_plugin("navidrome"));
        let p = build_patch(&master(), &slave_state(), true, true, None, &ex);
        let core = p.core.as_object().unwrap();
        for k in ["city", "memory", "radio", "home_use", "vpn"] {
            assert!(!core.contains_key(k), "{k}");
        }
        // night.from оставлен слейву, остальные поля ночного режима — от мастера
        assert_eq!(
            core["night"],
            json!({"enabled": true, "from": "23:00", "to": "07:30", "voice": 35, "bright": 5, "speaker": 8})
        );
        assert!(p.memory_sent.is_none());
        assert!(core.get("end_chime").is_some());

        // верхний ключ исключает всё вложенное
        let ex = Exclude::from_settings(json!({"exclude": [{"kind": "setting", "value": "night"}]}).as_object().unwrap());
        assert!(ex.skips("night.from"));
        let p = build_patch(&master(), &slave_state(), true, true, None, &ex);
        assert!(p.core.get("night").is_none());
    }

    #[test]
    fn exclude_rows_add_remove_and_choices() {
        let mut ex = Exclude::default();
        assert!(ex.add("plugin", "Weather"));
        assert!(ex.add("setting", "City"));
        assert!(!ex.add("plugin", " weather "));
        assert_eq!(
            ex.rows(),
            vec![
                json!({"kind": "Плагин", "value": "weather"}),
                json!({"kind": "Настройка", "value": "city"})
            ]
        );
        assert!(ex.remove("plugin", "WEATHER"));
        assert!(!ex.remove("plugin", "weather"));
        assert!(!ex.remove("setting", "nope"));

        let choices = setting_choices(&json!({
            "vpn": {"openai": true, "anthropic": false},
            "home_use": {"yandex": true}
        }));
        assert!(choices.iter().any(|(k, l)| k == "vpn.openai" && l == "VPN: openai"));
        assert!(choices.iter().any(|(k, _)| k == "home_use.yandex"));
        assert!(choices.iter().any(|(k, _)| k == "night.from"));
        assert_eq!(setting_label("CITY"), "Город");
        assert_eq!(setting_label("custom_unknown"), "custom_unknown");

        // новая таблица Настроек: {what: "plugin:<id>" | "setting:<key>"} + legacy kind/value
        let ex = Exclude::from_settings(
            json!({"exclude": [
                {"what": "plugin:weather"},
                {"what": "setting:night.from"},
                {"kind": "Настройка", "value": "city"},
                {"what": "мусор"}
            ]})
            .as_object()
            .unwrap(),
        );
        assert!(ex.skips_plugin("weather"));
        assert!(ex.skips("night.from"));
        assert!(ex.skips("city"));
    }

    #[test]
    fn dns_effective_modes() {
        assert_eq!(compute_dns_effective("", ""), "auto");
        assert_eq!(compute_dns_effective("", "1.1.1.1"), "custom");
        assert_eq!(compute_dns_effective("DHCP", "1.1.1.1"), "dhcp");
    }
}
