//! HTTP-клиент панели колонки-слейва: вход по паролю, cookie сессии, заголовок X-Jarvis.
use reqwest::header::{HeaderMap, COOKIE, SET_COOKIE};
use reqwest::Method;
use serde_json::{json, Value};
use std::sync::Mutex;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Slave {
    pub name: String,
    pub host: String,
    pub password: String,
}

pub fn base_url(host: &str) -> Result<String, String> {
    let h = host.trim().trim_end_matches('/');
    if h.is_empty() {
        return Err("пустой адрес".into());
    }
    let h = if let Some(rest) = h.strip_prefix("http://") {
        rest.trim_end_matches('/')
    } else if h.starts_with("https://") {
        return Err("только http:// — панель колонки в домашней сети без TLS".into());
    } else {
        h
    };
    if h.is_empty() {
        return Err("пустой адрес".into());
    }
    Ok(if h.contains(':') { format!("http://{h}") } else { format!("http://{h}:8080") })
}

pub enum Body {
    None,
    Json(Value),
    Bytes(Vec<u8>),
}

pub struct Client {
    pub slave: Slave,
    base: String,
    http: reqwest::Client,
    cookie: Mutex<Option<String>>,
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n).collect::<String>() + "…" }
}

fn error_text(text: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        if let Some(e) = v.get("error").and_then(Value::as_str) {
            return clip(e.trim(), 160);
        }
    }
    let t = text.trim();
    if t.is_empty() {
        "без описания".into()
    } else {
        clip(t, 120)
    }
}

/// Цепочка причин ошибки reqwest: верхний Display у него всегда общий («error sending request»).
fn err_chain(e: &(dyn std::error::Error + 'static)) -> String {
    let mut out = e.to_string();
    let mut src = e.source();
    while let Some(s) = src {
        out.push_str(": ");
        out.push_str(&s.to_string());
        src = s.source();
    }
    clip(&out, 300)
}

fn enc(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c.to_string() } else { format!("%{:02X}", c as u32) })
        .collect()
}

impl Client {
    pub fn new(slave: Slave) -> Result<Self, String> {
        let base = base_url(&slave.host)?;
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(25))
            .build()
            .map_err(|e| format!("HTTP-клиент: {e}"))?;
        Ok(Self { slave, base, http, cookie: Mutex::new(None) })
    }

    fn cookie(&self) -> Option<String> {
        self.cookie.lock().ok().and_then(|c| c.clone())
    }

    fn remember_cookie(&self, headers: &HeaderMap) {
        for v in headers.get_all(SET_COOKIE) {
            let Ok(s) = v.to_str() else { continue };
            if let Some(pair) = s.split(';').next() {
                let pair = pair.trim();
                if pair.starts_with("jarvis_session=") {
                    if let Ok(mut c) = self.cookie.lock() {
                        *c = Some(pair.to_string());
                    }
                }
            }
        }
    }

    async fn login(&self) -> Result<(), String> {
        let url = format!("{}/api/login", self.base);
        let resp = self
            .http
            .post(&url)
            .header("X-Jarvis", "1")
            .json(&json!({ "password": self.slave.password }))
            .send()
            .await
            .map_err(|e| format!("нет связи: {}", err_chain(&e)))?;
        self.remember_cookie(resp.headers());
        let status = resp.status();
        if status.is_success() {
            return if self.cookie().is_some() { Ok(()) } else { Err("панель не выдала сессию".into()) };
        }
        let text = resp.text().await.unwrap_or_default();
        Err(match status.as_u16() {
            401 => "неверный пароль панели".into(),
            428 => "на колонке не задан пароль панели".into(),
            429 => format!("панель временно блокирует вход: {}", error_text(&text)),
            code => format!("вход: HTTP {code} {}", error_text(&text)),
        })
    }

    async fn send(&self, method: Method, path: &str, body: &Body) -> Result<reqwest::Response, String> {
        for attempt in 0..2 {
            if self.cookie().is_none() {
                self.login().await?;
            }
            let mut req = self
                .http
                .request(method.clone(), format!("{}{}", self.base, path))
                .header("X-Jarvis", "1");
            if let Some(c) = self.cookie() {
                req = req.header(COOKIE, c);
            }
            let req = match body {
                Body::None => req,
                Body::Json(v) => req.json(v),
                Body::Bytes(b) => req.body(b.clone()),
            };
            let resp = req.send().await.map_err(|e| format!("нет связи: {}", err_chain(&e)))?;
            self.remember_cookie(resp.headers());
            if resp.status() == reqwest::StatusCode::UNAUTHORIZED && attempt == 0 {
                self.login().await?;
                continue;
            }
            return Ok(resp);
        }
        Err("не удалось войти в панель".into())
    }

    async fn call(&self, method: Method, path: &str, body: &Body) -> Result<Value, String> {
        let resp = self.send(method, path, body).await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if status.is_success() {
            if text.trim().is_empty() {
                return Ok(Value::Null);
            }
            return Ok(serde_json::from_str(&text).unwrap_or(Value::String(clip(&text, 300))));
        }
        Err(format!("HTTP {}: {}", status.as_u16(), error_text(&text)))
    }

    async fn download(&self, path: &str) -> Result<Vec<u8>, String> {
        let resp = self.send(Method::GET, path, &Body::None).await?;
        let status = resp.status();
        if status.is_success() {
            return resp.bytes().await.map(|b| b.to_vec()).map_err(|e| format!("чтение ответа: {e}"));
        }
        let text = resp.text().await.unwrap_or_default();
        Err(format!("HTTP {}: {}", status.as_u16(), error_text(&text)))
    }

    // --- Слейв API ---

    pub async fn state(&self) -> Result<Value, String> {
        self.call(Method::GET, "/api/state", &Body::None).await
    }

    pub async fn put_settings(&self, patch: &Value) -> Result<(), String> {
        self.call(Method::PUT, "/api/settings", &Body::Json(patch.clone())).await.map(|_| ())
    }

    /// Возвращает id профиля на слейве (при создании ядро выдаёт свой id).
    pub async fn put_profile(&self, profile: &Value) -> Result<String, String> {
        let r = self.call(Method::PUT, "/api/profile", &Body::Json(profile.clone())).await?;
        Ok(r.get("id").and_then(Value::as_str).unwrap_or("").to_string())
    }

    pub async fn delete_profile(&self, id: &str) -> Result<(), String> {
        self.call(Method::DELETE, &format!("/api/profile?id={}", enc(id)), &Body::None).await.map(|_| ())
    }

    pub async fn set_active(&self, id: &str) -> Result<(), String> {
        self.call(Method::POST, "/api/active", &Body::Json(json!({ "id": id }))).await.map(|_| ())
    }

    pub async fn set_order(&self, ids: &[String]) -> Result<(), String> {
        self.call(Method::POST, "/api/profiles/order", &Body::Json(json!({ "ids": ids }))).await.map(|_| ())
    }

    /// Возвращает id промпта на слейве (при создании ядро выдаёт свой id).
    pub async fn put_prompt(&self, prompt: &Value) -> Result<String, String> {
        let r = self.call(Method::PUT, "/api/prompt", &Body::Json(prompt.clone())).await?;
        Ok(r.get("id").and_then(Value::as_str).unwrap_or("").to_string())
    }

    pub async fn delete_prompt(&self, id: &str) -> Result<(), String> {
        self.call(Method::DELETE, &format!("/api/prompt?id={}", enc(id)), &Body::None).await.map(|_| ())
    }

    pub async fn plugins(&self) -> Result<Value, String> {
        self.call(Method::GET, "/api/plugins", &Body::None).await
    }

    pub async fn enable_plugin(&self, id: &str, on: bool) -> Result<(), String> {
        self.call(Method::POST, &format!("/api/plugins/{}/enable", enc(id)), &Body::Json(json!({ "on": on }))).await.map(|_| ())
    }

    pub async fn plugin_settings(&self, id: &str, values: &Value) -> Result<(), String> {
        self.call(Method::POST, &format!("/api/plugins/{}/settings", enc(id)), &Body::Json(values.clone())).await.map(|_| ())
    }

    /// `approved` — SHA-256 архива из ответа `consent`, пусто — первый запрос.
    pub async fn catalog_install(&self, id: &str, repo: &str, update: bool, approved: &str) -> Result<Value, String> {
        let mut body = json!({ "id": id, "repo": repo, "expected_version": "", "update": update });
        if !approved.is_empty() {
            body["approved"] = json!(approved);
        }
        self.call(Method::POST, "/api/plugins/install", &Body::Json(body)).await
    }

    pub async fn upload_plugin(&self, zip: &[u8], approved: &str) -> Result<Value, String> {
        let path = if approved.is_empty() {
            "/api/plugins/upload".to_string()
        } else {
            format!("/api/plugins/upload?approved={}", enc(approved))
        };
        self.call(Method::POST, &path, &Body::Bytes(zip.to_vec())).await
    }

    pub async fn backup(&self) -> Result<Vec<u8>, String> {
        self.download("/api/backup").await
    }

    pub async fn restore(&self, zip: Vec<u8>) -> Result<Value, String> {
        self.call(Method::POST, "/api/backup/restore", &Body::Bytes(zip)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_base_url_with_default_port() {
        assert_eq!(base_url("192.168.1.236").unwrap(), "http://192.168.1.236:8080");
        assert_eq!(base_url("192.168.1.236:8088/").unwrap(), "http://192.168.1.236:8088");
        assert_eq!(base_url("http://10.0.0.5:9000").unwrap(), "http://10.0.0.5:9000");
        assert!(base_url("").is_err());
        assert!(base_url("https://10.0.0.5").is_err());
    }

    #[test]
    fn encodes_query_values() {
        assert_eq!(enc("p1"), "p1");
        assert_eq!(enc("a b"), "a%20b");
    }
}
