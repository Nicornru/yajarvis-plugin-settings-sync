//! settings-sync — Rust-плагин колонки-мастера: держит слейвы синхронными по настройкам,
//! характерам и плагинам. Ключи и токены переносятся только по кнопке «Перенести ключи».
mod api;
mod backup;
mod discover;
mod fields;
mod plugins;
mod profiles;
mod store;

use api::{Client, Slave};
use jarvis_plugin_sdk::{json, process, Map, Plugin, Response, Value};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

macro_rules! log {
    ($($t:tt)*) => { eprintln!("settings-sync: {}", format!($($t)*)) };
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n).collect::<String>() + "…" }
}

/// Предел ядра — 500 символов на message действия; отдаём максимум, не обрезая заранее.
fn message(s: &str) -> Value {
    json!({ "message": clip(s, 499) })
}

fn option_label(s: String) -> String {
    if s.chars().count() <= 120 { s } else { s.chars().take(119).collect::<String>() + "…" }
}

/// Промпты сравниваем без id: на слейве у созданного промпта свой c+hex id.
fn same_prompt(a: &Value, b: &Value) -> bool {
    let (mut a, mut b) = (a.clone(), b.clone());
    if let Some(o) = a.as_object_mut() {
        o.remove("id");
    }
    if let Some(o) = b.as_object_mut() {
        o.remove("id");
    }
    fields::json_eq(&a, &b)
}

#[derive(Clone, Debug)]
struct Config {
    interval_min: u64,
    sync_general: bool,
    sync_profiles: bool,
    sync_plugins: bool,
    sync_network: bool,
    exclude: fields::Exclude,
}

impl Config {
    fn from_settings(s: &Map<String, Value>) -> Self {
        let interval = s.get("interval_min").and_then(Value::as_f64).filter(|v| v.is_finite()).unwrap_or(15.0);
        let flag = |k: &str| s.get(k).and_then(Value::as_bool).unwrap_or(true);
        Self {
            interval_min: (interval as u64).clamp(5, 1440),
            sync_general: flag("sync_general"),
            sync_profiles: flag("sync_profiles"),
            sync_plugins: flag("sync_plugins"),
            sync_network: flag("sync_network"),
            exclude: fields::Exclude::from_settings(s),
        }
    }
}

#[derive(Clone, Default)]
struct PendingAdd {
    host: String,
    name: String,
}

struct Runtime {
    dir: PathBuf,
    data_root: Option<PathBuf>,
    cfg: RwLock<Config>,
    slaves: RwLock<Vec<Slave>>,
    clients: Mutex<HashMap<String, Arc<Client>>>,
    applied: Mutex<HashMap<String, Value>>,
    pending: Mutex<Option<PendingAdd>>,
    found: Mutex<Vec<discover::Discovered>>,
    busy: tokio::sync::Mutex<()>,
}

fn find_data_root(dir: &Path) -> Option<PathBuf> {
    for rel in ["../../..", "../..", "..", "."] {
        let cand = dir.join(rel);
        if cand.join("settings.json").is_file() {
            return Some(cand.canonicalize().unwrap_or(cand));
        }
    }
    None
}

impl Runtime {
    fn new(dir: PathBuf, settings: &Map<String, Value>) -> Self {
        let data_root = find_data_root(&dir);
        let applied = store::load_applied(&dir);
        let slaves = store::load_slaves(&dir);
        let cfg = Config::from_settings(settings);
        Self {
            dir,
            data_root,
            cfg: RwLock::new(cfg),
            slaves: RwLock::new(slaves),
            clients: Mutex::new(HashMap::new()),
            applied: Mutex::new(applied),
            pending: Mutex::new(None),
            found: Mutex::new(Vec::new()),
            busy: tokio::sync::Mutex::new(()),
        }
    }

    fn client(&self, slave: &Slave) -> Option<Arc<Client>> {
        let key = format!("{}\n{}", slave.host, slave.password);
        let mut clients = self.clients.lock().unwrap();
        if let Some(c) = clients.get(&key) {
            return Some(c.clone());
        }
        match Client::new(slave.clone()) {
            Ok(c) => {
                let c = Arc::new(c);
                clients.insert(key, c.clone());
                Some(c)
            }
            Err(e) => {
                log!("клиент {}: {}", slave.name, e);
                None
            }
        }
    }

    fn read_master_settings(&self) -> Result<Value, String> {
        let root = self.data_root.as_ref().ok_or("не найден каталог данных мастера (settings.json)")?;
        let bytes = std::fs::read(root.join("settings.json")).map_err(|e| format!("settings.json мастера: {e}"))?;
        serde_json::from_slice(&bytes).map_err(|e| format!("settings.json мастера: {e}"))
    }

    async fn sync_now(self: &Arc<Self>) -> String {
        match self.busy.try_lock() {
            Ok(_guard) => self.run_sync().await,
            Err(_) => "Уже идёт другая операция, подождите.".into(),
        }
    }

    async fn run_sync(self: &Arc<Self>) -> String {
        let slaves = self.slaves.read().unwrap().clone();
        if slaves.is_empty() {
            return "Слейвы не добавлены. Нажмите «Найти колонки в сети» (или «Добавить слейв» вручную).".into();
        }
        let cfg = self.cfg.read().unwrap().clone();
        let master = match self.read_master_settings() {
            Ok(m) => Some(m),
            Err(e) => {
                log!("{}", e);
                None
            }
        };
        let mut parts = Vec::new();
        for slave in &slaves {
            let Some(c) = self.client(slave) else {
                parts.push(format!("{}: неверный адрес", slave.name));
                continue;
            };
            let msg = self.sync_slave(&c, master.as_ref(), &cfg).await;
            log!("{}: {}", slave.name, msg);
            parts.push(format!("{}: {}", slave.name, msg));
        }
        parts.join("; ")
    }

    async fn sync_slave(&self, c: &Client, master: Option<&Value>, cfg: &Config) -> String {
        let mut state = match c.state().await {
            Ok(s) => s,
            Err(e) => return format!("ошибка — {}", clip(&e, 120)),
        };
        let mut notes: Vec<String> = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        let mut changed = false;

        if cfg.sync_profiles {
            match master {
                Some(m) => {
                    let (n, e, ch) = self.sync_profiles(c, m, &state).await;
                    notes.extend(n);
                    errors.extend(e);
                    if ch {
                        changed = true;
                        if let Ok(s) = c.state().await {
                            state = s;
                        }
                    }
                }
                None => errors.push("нет settings.json мастера".into()),
            }
        }

        if let Some(m) = master {
            if cfg.sync_general || cfg.sync_network {
                let host_key = c.slave.host.clone();
                let last = self.applied.lock().unwrap().get(&host_key).cloned();
                let p = fields::build_patch(m, &state, cfg.sync_general, cfg.sync_network, last.as_ref(), &cfg.exclude);
                let count = p.core.as_object().map(|o| o.len()).unwrap_or(0);
                if count > 0 {
                    match c.put_settings(&p.core).await {
                        Ok(()) => {
                            changed = true;
                            notes.push(format!("настройки: {count}"));
                            if let Some(mem) = p.memory_sent {
                                let mut a = self.applied.lock().unwrap();
                                a.insert(host_key.clone(), mem);
                                store::save_applied(&self.dir, &a);
                            }
                        }
                        Err(e) => errors.push(format!("настройки: {}", clip(&e, 80))),
                    }
                }
                if let Some(bio) = p.bio {
                    match c.put_settings(&json!({ "bio_thresholds": bio })).await {
                        Ok(()) => notes.push("пороги голоса".into()),
                        Err(e) => errors.push(format!("bio_thresholds: {}", clip(&e, 60))),
                    }
                }
            }
        }

        if cfg.sync_plugins {
            let (n, e) = self.sync_plugins(c, &state, &cfg.exclude).await;
            notes.extend(n);
            errors.extend(e);
        }

        if notes.is_empty() && errors.is_empty() {
            return "без изменений".into();
        }
        let _ = changed;
        let mut out = String::new();
        if !notes.is_empty() {
            out.push_str(&format!("обновлено: {}", notes.join(", ")));
        }
        if !errors.is_empty() {
            if !out.is_empty() {
                out.push_str("; ");
            }
            out.push_str(&format!("ошибки: {}", errors.join(", ")));
        }
        out
    }

    /// Зеркалит промпты и характеры мастера на слейв. Возвращает (заметки, ошибки, были_изменения).
    async fn sync_profiles(&self, c: &Client, master: &Value, state: &Value) -> (Vec<String>, Vec<String>, bool) {
        let mut notes = Vec::new();
        let mut errors = Vec::new();
        let mut changed = false;
        let m_profiles = master.get("profiles").and_then(Value::as_array).cloned().unwrap_or_default();
        if m_profiles.is_empty() {
            return (notes, errors, changed);
        }
        let m_prompts = master.get("prompts").and_then(Value::as_array).cloned().unwrap_or_default();
        let s_prompts = state.get("prompts").and_then(Value::as_array).cloned().unwrap_or_default();
        let s_profiles = state.get("profiles").and_then(Value::as_array).cloned().unwrap_or_default();

        // 1. Промпты: ищем у слейва по id мастера, затем по имени (новый промпт ядро
        // создаёт с собственным c+hex id, поэтому по id он с мастером не совпадёт).
        let mut prompt_map: HashMap<String, String> = HashMap::new();
        for mp in &m_prompts {
            let Some(mid) = mp.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) else { continue };
            let mname = mp.get("name").and_then(Value::as_str).unwrap_or("");
            let existing = s_prompts
                .iter()
                .find(|p| p.get("id").and_then(Value::as_str) == Some(mid))
                .or_else(|| s_prompts.iter().find(|p| p.get("name").and_then(Value::as_str) == Some(mname)));
            let Some(sp) = existing else {
                let mut body = mp.clone();
                if let Some(o) = body.as_object_mut() {
                    o.insert("id".into(), Value::String(String::new()));
                }
                match c.put_prompt(&body).await {
                    Ok(id) => {
                        if !id.is_empty() {
                            prompt_map.insert(mid.to_string(), id);
                        }
                        changed = true;
                    }
                    Err(e) => errors.push(format!("промпт «{}»: {}", mname, clip(&e, 80))),
                }
                continue;
            };
            let sid = sp.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            if same_prompt(sp, mp) {
                prompt_map.insert(mid.to_string(), sid);
                continue;
            }
            let mut body = mp.clone();
            if let Some(o) = body.as_object_mut() {
                o.insert("id".into(), Value::String(sid.clone()));
            }
            match c.put_prompt(&body).await {
                Ok(id) => {
                    prompt_map.insert(mid.to_string(), if id.is_empty() { sid } else { id });
                    changed = true;
                }
                Err(e) => errors.push(format!("промпт «{}»: {}", mname, clip(&e, 80))),
            }
        }

        // 2. Какие id мастера уже есть у слейва (по id или по имени).
        let mut profile_map: HashMap<String, String> = HashMap::new();
        for mp in &m_profiles {
            if let (Some(mid), Some(sp)) = (mp.get("id").and_then(Value::as_str), profiles::find_slave_profile(mp, &s_profiles)) {
                if let Some(sid) = sp.get("id").and_then(Value::as_str) {
                    profile_map.insert(mid.to_string(), sid.to_string());
                }
            }
        }

        // 3. Первый проход: создать/обновить. fallback, указывающий вперёд, доклеим вторым проходом.
        struct Sent {
            master_id: String,
            payload: Value,
            sent_fallback: String,
        }
        let mut sent: Vec<Sent> = Vec::new();
        let mut added = false;
        for mp in &m_profiles {
            let mid = mp.get("id").and_then(Value::as_str).unwrap_or("");
            let sp = profiles::find_slave_profile(mp, &s_profiles);
            let target = sp.and_then(|s| s.get("id")).and_then(Value::as_str).unwrap_or("");
            let payload = profiles::build_profile_payload(mp, sp, target, &prompt_map, &profile_map);
            if let Some(sp) = sp {
                if profiles::payload_matches(&payload, sp) {
                    continue;
                }
            }
            let sent_fb = payload.get("fallback").and_then(Value::as_str).unwrap_or("").to_string();
            match c.put_profile(&payload).await {
                Ok(new_id) => {
                    changed = true;
                    if sp.is_none() {
                        added = true;
                    }
                    let real = if new_id.is_empty() { target.to_string() } else { new_id };
                    profile_map.insert(mid.to_string(), real);
                    sent.push(Sent { master_id: mid.to_string(), payload, sent_fallback: sent_fb });
                }
                Err(e) => errors.push(format!(
                    "характер «{}»: {}",
                    mp.get("name").and_then(Value::as_str).unwrap_or(mid),
                    clip(&e, 80)
                )),
            }
        }

        // 4. Второй проход: fallback на профиль, который появился/переименовался позже.
        for s in &sent {
            let Some(mp) = m_profiles.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(s.master_id.as_str())) else { continue };
            let mf = mp.get("fallback").and_then(Value::as_str).unwrap_or("");
            let mapped = if mf.is_empty() { String::new() } else { profile_map.get(mf).cloned().unwrap_or_default() };
            if mapped == s.sent_fallback {
                continue;
            }
            let mut payload = s.payload.clone();
            if let Some(o) = payload.as_object_mut() {
                o.insert("fallback".into(), Value::String(mapped));
            }
            if let Err(e) = c.put_profile(&payload).await {
                errors.push(format!(
                    "fallback «{}»: {}",
                    mp.get("name").and_then(Value::as_str).unwrap_or(&s.master_id),
                    clip(&e, 80)
                ));
            }
        }

        // 5. Активный характер мастера.
        let m_active = master.get("active").and_then(Value::as_str).unwrap_or("");
        let want_active = profile_map.get(m_active).cloned().unwrap_or_default();
        if !want_active.is_empty() && state.get("active").and_then(Value::as_str) != Some(want_active.as_str()) {
            match c.set_active(&want_active).await {
                Ok(()) => changed = true,
                Err(e) => errors.push(format!("активный характер: {}", clip(&e, 80))),
            }
        }

        // 6. Порядок характеров как у мастера.
        let desired_order: Vec<String> = m_profiles
            .iter()
            .filter_map(|p| p.get("id").and_then(Value::as_str))
            .filter_map(|id| profile_map.get(id))
            .cloned()
            .collect();
        let current_order: Vec<String> = s_profiles
            .iter()
            .filter_map(|p| p.get("id").and_then(Value::as_str))
            .map(String::from)
            .filter(|id| desired_order.contains(id))
            .collect();
        if !desired_order.is_empty() && (desired_order != current_order || added) {
            match c.set_order(&desired_order).await {
                Ok(()) => changed = true,
                Err(e) => errors.push(format!("порядок характеров: {}", clip(&e, 80))),
            }
        }

        // 7. Зеркало: лишние профили и промпты слейва удаляем.
        let desired: HashSet<&String> = desired_order.iter().collect();
        for sp in &s_profiles {
            let Some(sid) = sp.get("id").and_then(Value::as_str) else { continue };
            if !desired.contains(&sid.to_string()) {
                match c.delete_profile(sid).await {
                    Ok(()) => changed = true,
                    Err(e) => errors.push(format!(
                        "лишний характер «{}»: {}",
                        sp.get("name").and_then(Value::as_str).unwrap_or(sid),
                        clip(&e, 60)
                    )),
                }
            }
        }
        let mapped_prompts: HashSet<&String> = prompt_map.values().collect();
        for sp in &s_prompts {
            let Some(sid) = sp.get("id").and_then(Value::as_str) else { continue };
            if !mapped_prompts.contains(&sid.to_string()) {
                match c.delete_prompt(sid).await {
                    Ok(()) => changed = true,
                    Err(e) => errors.push(format!(
                        "лишний промпт «{}»: {}",
                        sp.get("name").and_then(Value::as_str).unwrap_or(sid),
                        clip(&e, 60)
                    )),
                }
            }
        }

        if changed {
            notes.push("характеры".into());
        }
        (notes, errors, changed)
    }

    async fn sync_plugins(&self, c: &Client, state: &Value, exclude: &fields::Exclude) -> (Vec<String>, Vec<String>) {
        let mut notes = Vec::new();
        let mut errors = Vec::new();
        let Some(root) = self.data_root.as_deref() else { return (notes, errors) };
        let list = match c.plugins().await {
            Ok(l) => l,
            Err(e) => {
                errors.push(format!("список плагинов слейва: {}", clip(&e, 80)));
                return (notes, errors);
            }
        };
        let slave_arch = list.get("arch").and_then(Value::as_str).unwrap_or("");
        let fork = plugins::looks_fork(state.get("version").and_then(Value::as_str).unwrap_or(""));
        let installed: HashMap<String, Value> = list
            .get("installed")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|p| p.get("id").and_then(Value::as_str).map(|id| (id.to_string(), p.clone())))
                    .collect()
            })
            .unwrap_or_default();
        let bytes = match std::fs::read(root.join("plugins.json")) {
            Ok(b) => b,
            Err(e) => {
                errors.push(format!("plugins.json мастера: {e}"));
                return (notes, errors);
            }
        };
        let pj: Value = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(e) => {
                errors.push(format!("plugins.json мастера: {e}"));
                return (notes, errors);
            }
        };
        let Some(entries) = pj.as_object() else { return (notes, errors) };

        for (id, st) in entries {
            if id == "settings-sync" || exclude.skips_plugin(id) {
                continue;
            }
            if st.get("removed").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let dir = root.join("plugins").join(id);
            let Ok(mb) = std::fs::read(dir.join("plugin.json")) else { continue };
            let Ok(manifest) = serde_json::from_slice::<Value>(&mb) else { continue };
            let kind = manifest.get("kind").and_then(Value::as_str).unwrap_or("");
            if kind != "lua" && kind != "rust" {
                continue;
            }
            let version = manifest.get("version").and_then(Value::as_str).unwrap_or("0.0.0");
            let arch = manifest.get("arch").and_then(Value::as_str).unwrap_or("");
            let source = st.get("source").and_then(Value::as_str).unwrap_or("");
            let official = st.get("official").and_then(Value::as_bool).unwrap_or(false);
            let repo = plugins::catalog_repo(official, source);
            let slave_entry = installed.get(id);
            let installed_ver = slave_entry.and_then(|e| e.get("version")).and_then(Value::as_str);
            let slave_source = slave_entry.and_then(|e| e.get("source")).and_then(Value::as_str).unwrap_or("");
            let remote = official || !repo.is_empty();
            let outdated = match installed_ver {
                None => true,
                Some(v) => plugins::is_newer(version, v),
            };
            let step = if remote {
                plugins::remote_step(kind, version, installed_ver, slave_source, source, official, fork)
            } else {
                plugins::decide(kind, arch, version, installed_ver, slave_arch, fork)
            };
            if step != plugins::Step::Nothing {
                log!(
                    "плагин {id}: kind={kind} arch={arch}/{slave_arch} repo={repo:?} src={slave_source:?} -> {step:?}"
                );
            }
            let master_enabled = st.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            let mut freshly = false;

            match step {
                plugins::Step::Nothing => {}
                plugins::Step::Upload => match plugins::build_plugin_zip(&dir) {
                    Ok(zip) => match upload_with_consent(c, &zip).await {
                        Ok(resp) => {
                            notes.push(format!("плагин {id}"));
                            freshly = resp.get("changed").and_then(Value::as_bool).unwrap_or(true);
                        }
                        Err(e) => match catalog_with_consent(c, id, &repo, installed_ver.is_some()).await {
                            Ok(resp) => {
                                notes.push(format!("плагин {id} (каталог)"));
                                freshly = resp.get("changed").and_then(Value::as_bool).unwrap_or(true);
                            }
                            Err(e2) => errors.push(format!(
                                "плагин {id}: загрузка — {}, каталог — {}",
                                clip(&e, 50),
                                clip(&e2, 50)
                            )),
                        },
                    },
                    Err(e) => errors.push(format!("плагин {id}: архив — {}", clip(&e, 60))),
                },
                plugins::Step::Catalog { update } => match catalog_with_consent(c, id, &repo, update).await {
                    Ok(resp) => {
                        let got = resp
                            .get("plugin")
                            .and_then(|p| p.get("version"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if !got.is_empty() && plugins::is_newer(version, got) {
                            errors.push(format!(
                                "плагин {id}: на GitHub {got}, на мастере {version} — версия мастера новее релиза"
                            ));
                        } else {
                            notes.push(format!("плагин {id} (каталог)"));
                        }
                        freshly = resp.get("changed").and_then(Value::as_bool).unwrap_or(true);
                    }
                    Err(e) if remote && !outdated => {
                        // Переход с файловой установки на GitHub не вышел (например, нестандартные
                        // имена ассетов релиза) — плагин уже стоит и работает, не шумим ошибкой.
                        log!("плагин {id}: GitHub-релиз не подошёл ({}), оставляю как есть", clip(&e, 120));
                    }
                    Err(e) if kind == "lua" || arch == slave_arch => {
                        match plugins::build_plugin_zip(&dir) {
                            Ok(zip) => match upload_with_consent(c, &zip).await {
                                Ok(resp) => {
                                    notes.push(format!("плагин {id} (upload)"));
                                    freshly = resp.get("changed").and_then(Value::as_bool).unwrap_or(true);
                                }
                                Err(e2) => errors.push(format!(
                                    "плагин {id}: GitHub — {}, upload — {}",
                                    clip(&e, 50),
                                    clip(&e2, 50)
                                )),
                            },
                            Err(e2) => errors.push(format!("плагин {id}: архив — {}", clip(&e2, 60))),
                        }
                    }
                    Err(e) => errors.push(format!(
                        "плагин {id}: GitHub/каталог — {} — поставьте вручную",
                        clip(&e, 60)
                    )),
                },
                plugins::Step::Manual(why) => errors.push(format!("плагин {id}: {why}")),
            }

            // Включённость.
            let slave_enabled = slave_entry.and_then(|e| e.get("enabled")).and_then(Value::as_bool);
            let need_enable = if freshly {
                !master_enabled
            } else {
                slave_enabled.is_some_and(|on| on != master_enabled)
            };
            if need_enable {
                match c.enable_plugin(id, master_enabled).await {
                    Ok(()) => notes.push(format!("{id} {}", if master_enabled { "вкл" } else { "выкл" })),
                    Err(e) => errors.push(format!("плагин {id}: включение — {}", clip(&e, 50))),
                }
            }

            // Настройки плагина.
            let defs = manifest.get("settings").and_then(Value::as_array).cloned().unwrap_or_default();
            if !defs.is_empty() {
                let master_settings = st.get("settings").and_then(Value::as_object).cloned().unwrap_or_default();
                let slave_values = if freshly {
                    Value::Null
                } else {
                    slave_entry.and_then(|e| e.get("values")).cloned().unwrap_or(Value::Null)
                };
                let patch = plugins::plugin_settings_patch(&defs, &master_settings, &slave_values);
                if !patch.is_empty() {
                    match c.plugin_settings(id, &Value::Object(patch)).await {
                        Ok(()) => notes.push(format!("настройки {id}")),
                        Err(e) => errors.push(format!("плагин {id}: настройки — {}", clip(&e, 50))),
                    }
                }
            }
        }
        (notes, errors)
    }

    async fn keys_one(&self, c: &Client, master: &Value) -> Result<String, String> {
        let zip = c.backup().await?;
        let (manifest, slave_settings) = backup::read_backup_zip(&zip)?;
        let exclude = self.cfg.read().unwrap().exclude.clone();
        let merged = backup::merge_for_keys(master, &slave_settings, &exclude);
        let out_zip = backup::build_backup_zip(&merged, &manifest)?;
        let res = c.restore(out_zip).await?;
        let restarting = res.get("restarting").and_then(Value::as_bool).unwrap_or(false);
        Ok(if restarting { "ключи перенесены, колонка перезагружается".into() } else { "ключи перенесены".into() })
    }

    async fn transfer_keys(self: &Arc<Self>) -> String {
        match self.busy.try_lock() {
            Ok(_guard) => {}
            Err(_) => return "Уже идёт другая операция, подождите.".into(),
        }
        let slaves = self.slaves.read().unwrap().clone();
        if slaves.is_empty() {
            return "Слейвы не добавлены.".into();
        }
        let master = match self.read_master_settings() {
            Ok(m) => m,
            Err(e) => return format!("Не удалось: {e}"),
        };
        let mut out = Vec::new();
        for s in &slaves {
            let Some(c) = self.client(s) else {
                out.push(format!("{}: неверный адрес", s.name));
                continue;
            };
            let msg = match self.keys_one(&c, &master).await {
                Ok(m) => m,
                Err(e) => format!("ошибка — {}", clip(&e, 300)),
            };
            log!("ключи {}: {}", s.name, msg);
            out.push(format!("{}: {}", s.name, msg));
        }
        out.join("; ")
    }

    async fn check_slaves(self: &Arc<Self>) -> String {
        match self.busy.try_lock() {
            Ok(_guard) => {}
            Err(_) => return "Уже идёт другая операция, подождите.".into(),
        }
        let slaves = self.slaves.read().unwrap().clone();
        if slaves.is_empty() {
            return "Слейвы не добавлены.".into();
        }
        let mut out = Vec::new();
        for s in &slaves {
            let Some(c) = self.client(s) else {
                out.push(format!("{}: неверный адрес", s.name));
                continue;
            };
            match c.state().await {
                Ok(st) => {
                    let version = st.get("version").and_then(Value::as_str).unwrap_or("?");
                    let model = st.pointer("/speaker/model").and_then(Value::as_str).unwrap_or("?");
                    let profiles = st.get("profiles").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
                    out.push(format!("{}: ок (версия {version}, {model}, характеров {profiles})", s.name));
                }
                Err(e) => out.push(format!("{}: ошибка — {}", s.name, clip(&e, 60))),
            }
        }
        out.join("; ")
    }

    async fn handle_action(self: &Arc<Self>, params: &Value) -> Result<Value, String> {
        let action = params.get("action").and_then(Value::as_str).unwrap_or("");
        let step = params.get("step").and_then(Value::as_str).unwrap_or("");
        let value = params.get("value").and_then(Value::as_str).unwrap_or("");
        match action {
            "sync" => {
                let rt = self.clone();
                Ok(message(&run_limited(async move { rt.sync_now().await }).await))
            }
            "keys" => {
                let rt = self.clone();
                Ok(message(&run_limited(async move { rt.transfer_keys().await }).await))
            }
            "check" => {
                let rt = self.clone();
                Ok(message(&run_limited(async move { rt.check_slaves().await }).await))
            }
            "add-slave" => Ok(self.action_add_slave(step, value)),
            "remove-slave" => Ok(self.action_remove_slave(step, value)),
            "discover" => self.action_discover(step, value).await,
            "exclude" => self.action_exclude_flow(step, value).await,
            "exclude-add" | "exclude-remove" | "exclude-list" => self.action_exclude(action, step, value).await,
            _ => Err(format!("Неизвестное действие: {action}")),
        }
    }

    fn known_slave(slaves: &[Slave], d: &discover::Discovered) -> bool {
        let host = d.host();
        slaves.iter().any(|s| {
            let h = s.host.trim();
            if h == d.ip || h == host {
                return true;
            }
            match h.rsplit_once(':') {
                Some((ip, p)) => ip == d.ip && p.parse::<u16>().ok() == Some(d.port),
                None => false,
            }
        })
    }

    async fn action_discover(&self, step: &str, value: &str) -> Result<Value, String> {
        match step {
            "" => {
                let found = tokio::time::timeout(
                    Duration::from_secs(5),
                    tokio::task::spawn_blocking(discover::discover),
                )
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or_default();
                let slaves = self.slaves.read().unwrap().clone();
                let fresh: Vec<discover::Discovered> =
                    found.into_iter().filter(|d| !Self::known_slave(&slaves, d)).collect();
                if fresh.is_empty() {
                    return Ok(message(
                        "Новых колонок в сети не найдено. Колонки должны быть включены и в той же сети (поиск по mDNS). Если колонка не отвечает — добавьте её вручную кнопкой «Добавить слейв».",
                    ));
                }
                if fresh.len() == 1 {
                    let d = &fresh[0];
                    let name = d.display_name();
                    *self.pending.lock().unwrap() = Some(PendingAdd { host: d.host(), name: name.clone() });
                    log!("найдена колонка: {} ({})", name, d.host());
                    return Ok(json!({
                        "message": format!("Найдена колонка: {}. Введите пароль её панели.", d.option_label()),
                        "prompt": { "step": "pass", "type": "password", "label": option_label(format!("Пароль панели «{name}»")) }
                    }));
                }
                let options: Vec<Value> = fresh
                    .iter()
                    .map(|d| json!({"value": d.host(), "label": option_label(d.option_label())}))
                    .collect();
                let n = options.len();
                *self.found.lock().unwrap() = fresh;
                Ok(json!({
                    "message": format!("Найдено колонок: {n}. Выберите, какую добавить."),
                    "prompt": { "step": "pick", "type": "select", "label": "Колонка в сети", "options": options }
                }))
            }
            "pick" => {
                let found = self.found.lock().unwrap().clone();
                let Some(d) = found.into_iter().find(|d| d.host() == value) else {
                    return Ok(message("Колонка уже не в списке — нажмите «Найти колонки в сети» ещё раз."));
                };
                let name = d.display_name();
                *self.pending.lock().unwrap() = Some(PendingAdd { host: d.host(), name: name.clone() });
                log!("выбрана колонка: {} ({})", name, d.host());
                Ok(json!({
                    "message": format!("Колонка: {}. Введите пароль её панели.", d.option_label()),
                    "prompt": { "step": "pass", "type": "password", "label": option_label(format!("Пароль панели «{name}»")) }
                }))
            }
            "pass" => {
                let Some(pending) = self.pending.lock().unwrap().take() else {
                    return Ok(message("Начните поиск заново."));
                };
                if value.is_empty() {
                    return Ok(message("Пароль пустой — добавление отменено."));
                }
                if pending.host.is_empty() {
                    return Ok(message("Потерян адрес — начните поиск заново."));
                }
                let slave = Slave { name: pending.name.clone(), host: pending.host.clone(), password: value.to_string() };
                {
                    let mut slaves = self.slaves.write().unwrap();
                    if let Some(old) = slaves.iter_mut().find(|s| s.host == slave.host) {
                        *old = slave.clone();
                    } else {
                        slaves.push(slave.clone());
                    }
                }
                let count = self.slaves.read().unwrap().len();
                if let Err(e) = store::save_slaves(&self.dir, &self.slaves.read().unwrap()) {
                    return Ok(message(&format!("Не удалось сохранить список слейвов: {e}")));
                }
                let _ = self.client(&slave);
                log!("слейв добавлен (автопоиск): {} ({})", slave.name, slave.host);
                Ok(message(&format!(
                    "Колонка «{}» ({}) добавлена. Всего слейвов: {count}. Синхронизация — кнопкой или в ближайший цикл.",
                    slave.name, slave.host
                )))
            }
            _ => Ok(message("Неизвестный шаг — начните поиск заново.")),
        }
    }

    fn exclude_summary(ex: &fields::Exclude) -> String {
        let mut parts = Vec::new();
        let mut plugins: Vec<&String> = ex.plugins.iter().collect();
        plugins.sort();
        for id in plugins {
            parts.push(format!("плагин {id}"));
        }
        let mut settings: Vec<&String> = ex.settings.iter().collect();
        settings.sort();
        for key in settings {
            parts.push(format!("{} ({key})", fields::setting_label(key)));
        }
        if parts.is_empty() {
            "Исключений нет — синхронизируется всё переносимое.".into()
        } else {
            format!("Исключения ({}): {}", parts.len(), parts.join("; "))
        }
    }

    fn exclude_add_options(&self, current: &fields::Exclude) -> Vec<Value> {
        self.exclude_options(current, 100)
    }

    fn exclude_options(&self, current: &fields::Exclude, limit: usize) -> Vec<Value> {
        let mut out = Vec::new();
        let mut plugins: Vec<(String, String)> = Vec::new();
        if let Some(root) = self.data_root.as_deref() {
            let parsed = std::fs::read(root.join("plugins.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
            if let Some(Value::Object(entries)) = parsed {
                for (id, st) in &entries {
                    if id == "settings-sync"
                        || st.get("removed").and_then(Value::as_bool) == Some(true)
                        || current.skips_plugin(id)
                    {
                        continue;
                    }
                    let name = std::fs::read(root.join("plugins").join(id).join("plugin.json"))
                        .ok()
                        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                        .and_then(|m| m.get("name").and_then(Value::as_str).map(str::to_owned))
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| id.clone());
                    let label = if name.eq_ignore_ascii_case(id) {
                        format!("Плагин · {id}")
                    } else {
                        format!("Плагин · {name} ({id})")
                    };
                    plugins.push((label, format!("plugin:{id}")));
                }
            }
        }
        plugins.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
        for (label, value) in plugins {
            out.push(json!({"value": value, "label": option_label(label)}));
        }
        let master = self.read_master_settings().unwrap_or(Value::Null);
        for (key, label) in fields::setting_choices(&master) {
            if current.skips(&key) {
                continue;
            }
            let text = format!("Настройка · {label} ({key})");
            out.push(json!({"value": format!("setting:{key}"), "label": option_label(text)}));
        }
        out.truncate(limit);
        out
    }

    /// live_page: динамические варианты для select внутри таблицы `exclude` в «Настройках».
    fn page_render(&self, params: &Value) -> Value {
        let mut options = self.exclude_options(&fields::Exclude::default(), 500);
        let mut have: HashSet<String> =
            options.iter().filter_map(|o| o.get("value").and_then(Value::as_str).map(str::to_owned)).collect();
        if let Some(rows) = params.get("values").and_then(|v| v.get("exclude")).and_then(Value::as_array) {
            for row in rows {
                let Some(what) = row.get("what").and_then(Value::as_str).filter(|s| !s.is_empty()) else { continue };
                if !have.insert(what.to_string()) {
                    continue;
                }
                let text = match what.split_once(':') {
                    Some(("plugin", id)) => format!("Плагин · {id}"),
                    Some(("setting", key)) => format!("Настройка · {} ({key})", fields::setting_label(key)),
                    _ => what.to_string(),
                };
                options.push(json!({"value": what, "label": option_label(text)}));
            }
        }
        json!({"fields": {"exclude": {"fields": {"what": {"options": options}}}}})
    }

    fn exclude_remove_options(current: &fields::Exclude) -> Vec<Value> {
        let mut out = Vec::new();
        let mut plugins: Vec<&String> = current.plugins.iter().collect();
        plugins.sort();
        for id in plugins {
            out.push(json!({
                "value": format!("plugin:{id}"),
                "label": option_label(format!("Плагин · {id}"))
            }));
        }
        let mut settings: Vec<&String> = current.settings.iter().collect();
        settings.sort();
        for key in settings {
            let text = format!("Настройка · {} ({key})", fields::setting_label(key));
            out.push(json!({"value": format!("setting:{key}"), "label": option_label(text)}));
        }
        out.truncate(100);
        out
    }

    /// Единая кнопка «Исключения»: добавить из списка плагинов/настроек или убрать уже исключённое.
    async fn action_exclude_flow(&self, step: &str, value: &str) -> Result<Value, String> {
        let describe = |row: String, removed: bool| -> String {
            log!("исключение {}: {row}", if removed { "убрано" } else { "добавлено" });
            format!("{}: {row}. Действует сразу — и в автоцикле, и при переносе ключей.", if removed { "Убрано" } else { "Исключено" })
        };
        match step {
            "" => {
                let current = self.cfg.read().unwrap().exclude.clone();
                let mut options: Vec<Value> = vec![json!({"value": "add", "label": "Добавить исключение…"})];
                let mut plugins: Vec<&String> = current.plugins.iter().collect();
                plugins.sort();
                for id in plugins {
                    if options.len() >= 100 {
                        break;
                    }
                    options.push(json!({
                        "value": format!("remove:plugin:{id}"),
                        "label": option_label(format!("Убрать: Плагин · {id}"))
                    }));
                }
                let mut settings: Vec<&String> = current.settings.iter().collect();
                settings.sort();
                for key in settings {
                    if options.len() >= 100 {
                        break;
                    }
                    let text = format!("Убрать: {} ({key})", fields::setting_label(key));
                    options.push(json!({
                        "value": format!("remove:setting:{key}"),
                        "label": option_label(text)
                    }));
                }
                let total = current.plugins.len() + current.settings.len();
                let msg = if total == 0 {
                    "Исключений пока нет. Добавить первое?"
                } else {
                    "Что сделать с исключениями?"
                };
                Ok(json!({
                    "message": msg,
                    "prompt": { "step": "pick", "type": "select", "label": "Исключения из синхронизации", "options": options }
                }))
            }
            "pick" => {
                let current = self.cfg.read().unwrap().exclude.clone();
                if value == "add" {
                    let options = self.exclude_add_options(&current);
                    if options.is_empty() {
                        return Ok(message("Все плагины и настройки уже исключены."));
                    }
                    return Ok(json!({
                        "message": "Выберите из списка, что не синхронизировать.",
                        "prompt": { "step": "add", "type": "select", "label": "Что не синхронизировать", "options": options }
                    }));
                }
                let Some(rest) = value.strip_prefix("remove:") else {
                    return Ok(message("Непонятный выбор — нажмите «Исключения» ещё раз."));
                };
                let Some((kind, raw)) = rest.split_once(':') else {
                    return Ok(message("Непонятный выбор — нажмите «Исключения» ещё раз."));
                };
                let mut ex = current;
                if !ex.remove(kind, raw) {
                    return Ok(message("Такого исключения уже нет."));
                }
                let row = match kind {
                    "plugin" => format!("плагин {raw}"),
                    _ => format!("{} ({raw})", fields::setting_label(raw)),
                };
                if let Err(e) = store::save_exclude(&self.dir, &ex) {
                    return Ok(message(&format!("Не удалось сохранить исключение: {}", clip(&e, 200))));
                }
                self.cfg.write().unwrap().exclude = ex;
                Ok(message(&describe(row, true)))
            }
            "add" => {
                let Some((kind, raw)) = value.split_once(':') else {
                    return Ok(message("Непонятный выбор — нажмите «Исключения» ещё раз."));
                };
                if !matches!(kind, "plugin" | "setting") {
                    return Ok(message("Непонятный выбор — нажмите «Исключения» ещё раз."));
                }
                let mut ex = self.cfg.read().unwrap().exclude.clone();
                if ex.plugins.len() + ex.settings.len() >= 100 {
                    return Ok(message("Список исключений уже полон (100)."));
                }
                if !ex.add(kind, raw) {
                    return Ok(message("Уже исключено."));
                }
                let row = match kind {
                    "plugin" => format!("плагин {raw}"),
                    _ => format!("{} ({raw})", fields::setting_label(raw)),
                };
                if let Err(e) = store::save_exclude(&self.dir, &ex) {
                    return Ok(message(&format!("Не удалось сохранить исключение: {}", clip(&e, 200))));
                }
                self.cfg.write().unwrap().exclude = ex;
                Ok(message(&describe(row, false)))
            }
            _ => Ok(message("Сессия выбора устарела — нажмите «Исключения» ещё раз.")),
        }
    }

    async fn action_exclude(&self, action: &str, step: &str, value: &str) -> Result<Value, String> {
        if action == "exclude-list" {
            let ex = self.cfg.read().unwrap().exclude.clone();
            return Ok(message(&Self::exclude_summary(&ex)));
        }
        let removing = action == "exclude-remove";
        if step == "pick" {
            let Some((kind, raw)) = value.split_once(':') else {
                return Ok(message("Непонятный выбор — начните заново."));
            };
            if !matches!(kind, "plugin" | "setting") {
                return Ok(message("Непонятный выбор — начните заново."));
            }
            let mut ex = self.cfg.read().unwrap().exclude.clone();
            if !removing && ex.plugins.len() + ex.settings.len() >= 100 {
                return Ok(message("Список исключений уже полон (100)."));
            }
            let changed = if removing { ex.remove(kind, raw) } else { ex.add(kind, raw) };
            let title = if removing { "Убрано" } else { "Добавлено" };
            let row = match kind {
                "plugin" => format!("плагин {raw}"),
                _ => format!("{} ({raw})", fields::setting_label(raw)),
            };
            if !changed {
                return Ok(message(&format!("{title}: {row} — уже было.")));
            }
            return Ok(match store::save_exclude(&self.dir, &ex) {
                Ok(()) => {
                    self.cfg.write().unwrap().exclude = ex;
                    log!("исключение {}: {row}", if removing { "убрано" } else { "добавлено" });
                    message(&format!(
                        "{title}: {row}. Действует сразу — и в автоцикле, и при переносе ключей."
                    ))
                }
                Err(e) => message(&format!("Не удалось сохранить исключение: {}", clip(&e, 200))),
            });
        }
        if step.is_empty() {
            let current = self.cfg.read().unwrap().exclude.clone();
            let options = if removing { Self::exclude_remove_options(&current) } else { self.exclude_add_options(&current) };
            if options.is_empty() {
                let text = if removing {
                    Self::exclude_summary(&current)
                } else {
                    "Все плагины и настройки уже исключены.".into()
                };
                return Ok(message(&text));
            }
            let (msg, label) = if removing {
                ("Выберите, что вернуть в синхронизацию.", "Что вернуть")
            } else {
                ("Выберите из списка, что не синхронизировать.", "Что не синхронизировать")
            };
            return Ok(json!({
                "message": msg,
                "prompt": { "step": "pick", "type": "select", "label": label, "options": options }
            }));
        }
        Ok(message("Неизвестный шаг — начните заново."))
    }

    fn action_add_slave(&self, step: &str, value: &str) -> Value {
        match step {
            "" => {
                *self.pending.lock().unwrap() = Some(PendingAdd::default());
                json!({
                    "message": "Добавление слейва, шаг 1 из 3.",
                    "prompt": { "step": "host", "type": "text", "label": "Адрес слейва: IP или IP:порт (по умолчанию порт 8080)" }
                })
            }
            "host" => {
                let host = value.trim().to_string();
                if host.is_empty() {
                    *self.pending.lock().unwrap() = None;
                    return json!({ "message": "Адрес пустой — добавление отменено." });
                }
                if let Err(e) = api::base_url(&host) {
                    *self.pending.lock().unwrap() = None;
                    return json!({ "message": format!("Адрес не подошёл: {e}. Начните добавление заново.") });
                }
                let mut p = self.pending.lock().unwrap();
                let entry = p.get_or_insert_with(PendingAdd::default);
                entry.host = host.clone();
                json!({
                    "message": format!("Адрес {host} принят, шаг 2 из 3."),
                    "prompt": { "step": "name", "type": "text", "label": "Имя колонки (например, Мини 1)" }
                })
            }
            "name" => {
                let mut p = self.pending.lock().unwrap();
                let Some(entry) = p.as_mut() else {
                    return json!({ "message": "Начните добавление заново." });
                };
                let name = value.trim();
                entry.name = if name.is_empty() { entry.host.clone() } else { name.to_string() };
                let name = entry.name.clone();
                json!({
                    "message": format!("Имя «{name}» принято, шаг 3 из 3."),
                    "prompt": { "step": "pass", "type": "password", "label": "Пароль панели этой колонки" }
                })
            }
            "pass" => {
                let Some(pending) = self.pending.lock().unwrap().take() else {
                    return json!({ "message": "Начните добавление заново." });
                };
                if value.is_empty() {
                    return json!({ "message": "Пароль пустой — добавление отменено." });
                }
                if pending.host.is_empty() {
                    return json!({ "message": "Потерян адрес — начните добавление заново." });
                }
                let slave = Slave { name: pending.name.clone(), host: pending.host.clone(), password: value.to_string() };
                {
                    let mut slaves = self.slaves.write().unwrap();
                    if let Some(old) = slaves.iter_mut().find(|s| s.host == slave.host) {
                        *old = slave.clone();
                    } else {
                        slaves.push(slave.clone());
                    }
                }
                let count = self.slaves.read().unwrap().len();
                if let Err(e) = store::save_slaves(&self.dir, &self.slaves.read().unwrap()) {
                    return json!({ "message": format!("Не удалось сохранить список слейвов: {e}") });
                }
                let _ = self.client(&slave);
                log!("слейв добавлен: {} ({})", slave.name, slave.host);
                json!({ "message": format!("Слейв «{}» ({}) сохранён, всего слейвов: {count}. Синхронизация — кнопкой или в ближайший цикл.", slave.name, slave.host) })
            }
            _ => {
                *self.pending.lock().unwrap() = None;
                json!({ "message": "Неизвестный шаг — начните добавление заново." })
            }
        }
    }

    fn action_remove_slave(&self, step: &str, value: &str) -> Value {
        if step.is_empty() {
            let slaves = self.slaves.read().unwrap().clone();
            if slaves.is_empty() {
                return json!({ "message": "Слейвов нет." });
            }
            let options: Vec<Value> = slaves
                .iter()
                .map(|s| json!({ "value": s.host, "label": format!("{} ({})", s.name, s.host) }))
                .collect();
            return json!({
                "message": "Какой слейв убрать?",
                "prompt": { "step": "slave", "type": "select", "label": "Слейв", "options": options }
            });
        }
        if step == "slave" {
            let mut slaves = self.slaves.write().unwrap();
            let before = slaves.len();
            slaves.retain(|s| s.host != value);
            let after = slaves.len();
            drop(slaves);
            if after == before {
                return json!({ "message": "Такой слейв не найден." });
            }
            if let Err(e) = store::save_slaves(&self.dir, &self.slaves.read().unwrap()) {
                return json!({ "message": format!("Не удалось сохранить список: {e}") });
            }
            let prefix = format!("{value}\n");
            self.clients.lock().unwrap().retain(|k, _| !k.starts_with(&prefix));
            log!("слейв убран: {value}");
            return json!({ "message": format!("Слейв убран. Осталось слейвов: {after}.") });
        }
        json!({ "message": "Неизвестный шаг." })
    }
}

/// 0.11.9+: установка просит подтверждение (`consent.archive`) — повторяем с ним.
async fn upload_with_consent(c: &Client, zip: &[u8]) -> Result<Value, String> {
    let first = c.upload_plugin(zip, "").await?;
    if let Some(archive) = first.pointer("/consent/archive").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        let second = c.upload_plugin(zip, archive).await?;
        if second.get("consent").is_some() {
            return Err("нужно подтверждение в панели слейва".into());
        }
        return Ok(second);
    }
    Ok(first)
}

async fn catalog_with_consent(c: &Client, id: &str, repo: &str, update: bool) -> Result<Value, String> {
    let first = c.catalog_install(id, repo, update, "").await?;
    if let Some(archive) = first.pointer("/consent/archive").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        let second = c.catalog_install(id, repo, update, archive).await?;
        if second.get("consent").is_some() {
            return Err("нужно подтверждение в панели слейва".into());
        }
        return Ok(second);
    }
    Ok(first)
}

async fn run_limited(fut: impl Future<Output = String> + Send + 'static) -> String {
    let task = tokio::spawn(async move {
        let msg = fut.await;
        log!("итог: {}", msg);
        msg
    });
    match tokio::time::timeout(Duration::from_secs(18), task).await {
        Ok(Ok(msg)) => msg,
        Ok(Err(e)) => format!("Ошибка выполнения: {e}"),
        Err(_) => "Операция идёт дольше 18 секунд и продолжается в фоне; итог — в журнале колонки.".into(),
    }
}

struct SyncPlugin {
    rt: Arc<Runtime>,
}

impl Plugin for SyncPlugin {
    fn configure(&self, settings: Map<String, Value>) {
        *self.rt.cfg.write().unwrap() = Config::from_settings(&settings);
        log!("настройки обновлены: интервал {} мин", self.rt.cfg.read().unwrap().interval_min);
    }

    fn request(&self, method: &str, params: Value) -> Response<'_> {
        let method = method.to_owned();
        let rt = self.rt.clone();
        Box::pin(async move {
            match method.as_str() {
                "panel.action" => rt.handle_action(&params).await,
                "panel.page.render" => Ok(rt.page_render(&params)),
                _ => Ok(Value::Null),
            }
        })
    }

    fn stop(&self) {}
}

fn spawn_loop(rt: Arc<Runtime>) {
    tokio::spawn(async move {
        // даём колонке и сети встать после старта
        tokio::time::sleep(Duration::from_secs(45)).await;
        loop {
            let interval = rt.cfg.read().unwrap().interval_min.max(5);
            if !rt.slaves.read().unwrap().is_empty() {
                let msg = rt.sync_now().await;
                log!("автосинхронизация: {}", msg);
            }
            tokio::time::sleep(Duration::from_secs(interval * 60)).await;
        }
    });
}

#[cfg(test)]
mod message_tests {
    #[test]
    fn message_fits_core_limit_and_keeps_full_short_text() {
        let short = super::message("отчёт целиком");
        assert_eq!(short["message"], "отчёт целиком");
        let long = super::message(&"я".repeat(1000));
        assert_eq!(long["message"].as_str().unwrap().chars().count(), 500);
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    process::serve(|init| {
        let dir = std::env::current_dir().map_err(|e| format!("нет доступа к каталогу данных: {e}"))?;
        let rt = Arc::new(Runtime::new(dir, &init.settings));
        log!(
            "запущен: слейвов {}, каталог данных мастера {:?}",
            rt.slaves.read().unwrap().len(),
            rt.data_root
        );
        spawn_loop(rt.clone());
        Ok(Box::new(SyncPlugin { rt }))
    })
    .await
}
