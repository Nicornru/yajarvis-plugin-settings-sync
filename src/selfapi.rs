//! Запись настроек плагина через собственную панель колонки.
//! Кнопки-списки в карточке не могут менять settings через ядро напрямую,
//! поэтому подписываем cookie из session_key (как auth.rs ядра) и делаем
//! POST /api/plugins/{id}/settings на 127.0.0.1.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn hmac_sha256(key: &[u8], msg: &[u8]) -> String {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    let mut outer = Sha256::new();
    for b in k {
        inner.update([b ^ 0x36]);
        outer.update([b ^ 0x5c]);
    }
    inner.update(msg);
    outer.update(inner.finalize());
    format!("{:x}", outer.finalize())
}

fn candidate_ports(data_root: &Path) -> Vec<u16> {
    let mut ports = Vec::new();
    if let Ok(listen) = std::fs::read_to_string(data_root.join("listen")) {
        let tail = listen.trim().rsplit(':').next().unwrap_or("");
        if let Ok(p) = tail.trim().parse::<u16>() {
            if p > 0 {
                ports.push(p);
            }
        }
    }
    for p in [8080, 8088, 8081, 8090] {
        if !ports.contains(&p) {
            ports.push(p);
        }
    }
    ports
}

fn sign_cookie(session_key: &str) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let exp = now + 30 * 86_400;
    format!("jarvis_session={exp}.{}", hmac_sha256(session_key.as_bytes(), exp.to_string().as_bytes()))
}

pub async fn save_settings(data_root: &Path, plugin_id: &str, payload: &Value) -> Result<(), String> {
    let bytes = std::fs::read(data_root.join("settings.json")).map_err(|e| format!("settings.json мастера: {e}"))?;
    let settings: Value = serde_json::from_slice(&bytes).map_err(|e| format!("settings.json мастера: {e}"))?;
    let session_key = settings
        .get("session_key")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("в настройках колонки нет session_key")?;
    let cookie = sign_cookie(session_key);
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .build()
        .map_err(|e| e.to_string())?;

    let mut base = None;
    for port in candidate_ports(data_root) {
        let url = format!("http://127.0.0.1:{port}/api/state");
        if let Ok(resp) = http.get(&url).header("Cookie", &cookie).send().await {
            if resp.status().is_success() {
                if let Ok(v) = resp.json::<Value>().await {
                    if v.get("version").is_some() {
                        base = Some(port);
                        break;
                    }
                }
            }
        }
    }
    let port = base.ok_or("не удалось подключиться к собственной панели")?;
    let resp = http
        .post(format!("http://127.0.0.1:{port}/api/plugins/{plugin_id}/settings"))
        .header("Cookie", &cookie)
        .header("X-Jarvis", "1")
        .json(payload)
        .send()
        .await
        .map_err(|e| format!("панель недоступна: {e}"))?;
    if !resp.status().is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("панель отклонила сохранение: {}", body.chars().take(120).collect::<String>()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_rfc4231() {
        // RFC 4231, тест 2: key="Jefe", data="what do ya want for nothing?"
        let got = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(got, "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    }

    #[tokio::test]
    async fn saves_through_signed_self_api() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let dir = std::env::temp_dir().join(format!("settings-sync-selfapi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("listen"), format!(":{port}")).unwrap();
        std::fs::write(dir.join("settings.json"), r#"{"session_key":"test-key"}"#).unwrap();

        let seen_body = Arc::new(Mutex::new(String::new()));
        let seen_body_srv = seen_body.clone();
        std::thread::spawn(move || {
            for _ in 0..2 {
                let Ok((mut stream, _)) = listener.accept() else { return };
                let mut raw = Vec::new();
                let mut buf = [0u8; 1024];
                let header_end = loop {
                    let Ok(n) = stream.read(&mut buf) else { return };
                    if n == 0 {
                        return;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
                let len = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok()).flatten()
                    })
                    .unwrap_or(0);
                while raw.len() < header_end + len {
                    let Ok(n) = stream.read(&mut buf) else { return };
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                }
                let body = String::from_utf8_lossy(&raw[header_end..]).to_string();
                let reply = if head.starts_with("GET /api/state") {
                    r#"{"version":"0.11.9"}"#
                } else {
                    assert!(head.starts_with("POST /api/plugins/settings-sync/settings"));
                    let lower = head.to_lowercase();
                    assert!(lower.contains("cookie: jarvis_session="));
                    assert!(lower.contains("x-jarvis: 1"));
                    *seen_body_srv.lock().unwrap() = body;
                    r#"{"ok":true}"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    reply.len(),
                    reply
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let payload = serde_json::json!({"exclude": [{"kind": "Плагин", "value": "weather"}]});
        save_settings(&dir, "settings-sync", &payload).await.unwrap();
        assert!(seen_body.lock().unwrap().contains("\"weather\""));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
