//! Поиск колонок Jarvis в локальной сети по mDNS.
//! Колонки анонсируют `YaJarvis[-<метка>]._http._tcp.local` с A/SRV/TXT
//! (model, version, path=/). Запрос шлём с эфемерного порта — ядро отвечает
//! unicast'ом прямо на него (legacy-режим mDNS в mdns.rs ядра).
use std::collections::HashMap;
use std::net::{IpAddr, UdpSocket};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const MDNS_ADDR: &str = "224.0.0.251:5353";
const SERVICE: &str = "_http._tcp.local";
const TYPE_A: u16 = 1;
const TYPE_PTR: u16 = 12;
const TYPE_TXT: u16 = 16;
const TYPE_SRV: u16 = 33;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Discovered {
    pub ip: String,
    pub port: u16,
    pub label: String,
    pub model: String,
    pub version: String,
}

impl Discovered {
    pub fn host(&self) -> String {
        format!("{}:{}", self.ip, self.port)
    }

    pub fn title(&self) -> String {
        model_title(&self.model)
    }

    /// Короткое имя для сохранённого слейва.
    pub fn display_name(&self) -> String {
        format!("{} ({})", self.title(), self.ip)
    }

    /// Строка для выпадающего списка.
    pub fn option_label(&self) -> String {
        let version = if self.version.is_empty() { "версия ?" } else { &self.version };
        format!("{} · {} · {}", self.title(), version, self.host())
    }
}

pub fn model_title(id: &str) -> String {
    let title = match id {
        "mini1" => "Мини",
        "mini2" => "Мини 2",
        "mini3" => "Мини 3",
        "mini3pro" => "Мини 3 Про",
        "midi" => "Миди",
        "station1" => "Станция 1",
        "station2" => "Станция 2",
        "station3" => "Станция 3",
        "lite" => "Лайт",
        "lite2" => "Лайт 2",
        "max" => "Макс",
        "street" => "Стрит",
        "fiero" => "Fiero Hi",
        "hub" => "Хаб",
        "jbl" => "JBL Link",
        "" => "Колонка",
        other => return other.to_string(),
    };
    title.to_string()
}

/// Свой LAN-адрес (через исходящий маршрут, пакет не отправляется).
pub fn local_ipv4() -> Option<String> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(ip) => Some(ip.to_string()),
        IpAddr::V6(_) => None,
    }
}

fn encode_name(buf: &mut Vec<u8>, name: &str) {
    for part in name.trim_end_matches('.').split('.') {
        let bytes = part.as_bytes();
        let len = bytes.len().min(63);
        buf.push(len as u8);
        buf.extend_from_slice(&bytes[..len]);
    }
    buf.push(0);
}

fn build_query() -> Vec<u8> {
    let mut buf = Vec::with_capacity(40);
    buf.extend_from_slice(&0x4a59u16.to_be_bytes()); // id
    buf.extend_from_slice(&0u16.to_be_bytes()); // flags: обычный запрос
    buf.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
    buf.extend_from_slice(&[0u8; 6]); // AN/NS/AR = 0
    encode_name(&mut buf, SERVICE);
    buf.extend_from_slice(&TYPE_PTR.to_be_bytes());
    buf.extend_from_slice(&0x8001u16.to_be_bytes()); // IN + QU (unicast response)
    buf
}

fn read_name(packet: &[u8], mut off: usize) -> Option<(String, usize)> {
    let mut labels = Vec::new();
    let mut end = None;
    let mut jumps = 0;
    loop {
        let len = *packet.get(off)?;
        if len == 0 {
            off += 1;
            if end.is_none() {
                end = Some(off);
            }
            break;
        }
        if len & 0xC0 == 0xC0 {
            let low = *packet.get(off + 1)?;
            let ptr = ((usize::from(len & 0x3F)) << 8) | usize::from(low);
            if end.is_none() {
                end = Some(off + 2);
            }
            off = ptr;
            jumps += 1;
            if jumps > 32 {
                return None;
            }
        } else {
            let l = usize::from(len);
            if l > 63 || off + 1 + l > packet.len() {
                return None;
            }
            labels.push(String::from_utf8_lossy(&packet[off + 1..off + 1 + l]).to_string());
            off += 1 + l;
        }
    }
    Some((labels.join(".").to_ascii_lowercase(), end.unwrap_or(off)))
}

#[derive(Default)]
struct MdnsState {
    srv: HashMap<String, (u16, String)>,
    txt: HashMap<String, HashMap<String, String>>,
    a: HashMap<String, String>,
}

fn parse_txt(bytes: &[u8]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut i = 0;
    while i < bytes.len() {
        let len = usize::from(bytes[i]);
        if len == 0 || i + 1 + len > bytes.len() {
            break;
        }
        let entry = String::from_utf8_lossy(&bytes[i + 1..i + 1 + len]).to_string();
        if let Some((k, v)) = entry.split_once('=') {
            out.insert(k.to_ascii_lowercase(), v.to_string());
        }
        i += 1 + len;
    }
    out
}

fn parse_packet(packet: &[u8], state: &mut MdnsState) {
    if packet.len() < 12 || packet[2] & 0x80 == 0 {
        return; // не ответ
    }
    let u16_at = |i: usize| -> Option<u16> {
        Some(u16::from_be_bytes([*packet.get(i)?, *packet.get(i + 1)?]))
    };
    let Some(qd) = u16_at(4) else { return };
    let (Some(an), Some(ns), Some(ar)) = (u16_at(6), u16_at(8), u16_at(10)) else { return };
    let total = usize::from(an) + usize::from(ns) + usize::from(ar);
    if total > 128 {
        return;
    }
    let mut off = 12usize;
    for _ in 0..qd {
        let Some((_, next)) = read_name(packet, off) else { return };
        off = next + 4;
        if off > packet.len() {
            return;
        }
    }
    for _ in 0..total {
        let Some((owner, next)) = read_name(packet, off) else { return };
        off = next;
        let (Some(kind), Some(_class), Some(_ttl), Some(rdlen)) =
            (u16_at(off), u16_at(off + 2), u16_at(off + 4), u16_at(off + 8))
        else {
            return;
        };
        let start = off + 10;
        let end = start + usize::from(rdlen);
        if end > packet.len() {
            return;
        }
        let rdata = &packet[start..end];
        match kind {
            TYPE_A if rdata.len() == 4 => {
                state.a.insert(owner, format!("{}.{}.{}.{}", rdata[0], rdata[1], rdata[2], rdata[3]));
            }
            TYPE_SRV if rdata.len() >= 6 => {
                let port = u16::from_be_bytes([rdata[4], rdata[5]]);
                if let Some((target, _)) = read_name(packet, start + 6) {
                    state.srv.insert(owner, (port, target));
                }
            }
            TYPE_TXT => {
                state.txt.insert(owner, parse_txt(rdata));
            }
            _ => {}
        }
        off = end;
    }
}

fn is_yajarvis_instance(name: &str) -> bool {
    name == "yajarvis._http._tcp.local"
        || (name.starts_with("yajarvis-") && name.ends_with("._http._tcp.local"))
}

fn collect(state: &MdnsState) -> Vec<Discovered> {
    let mut out: Vec<Discovered> = Vec::new();
    for (owner, (port, target)) in &state.srv {
        if !is_yajarvis_instance(owner) {
            continue;
        }
        let Some(ip) = state.a.get(target) else { continue };
        let txt = state.txt.get(owner);
        let get = |k: &str| txt.and_then(|m| m.get(k)).cloned().unwrap_or_default();
        out.push(Discovered {
            ip: ip.clone(),
            port: *port,
            label: target.strip_suffix(".local").unwrap_or(target).to_string(),
            model: get("model"),
            version: get("version"),
        });
    }
    out.sort_by(|a, b| a.ip.cmp(&b.ip).then(a.port.cmp(&b.port)));
    out.dedup_by(|a, b| a.ip == b.ip && a.port == b.port);
    out
}

/// Синхронный поиск (вызывать в spawn_blocking): шлём PTR-запрос `_http._tcp.local`,
/// ~1.4 с собираем ответы, свой адрес исключаем.
pub fn discover() -> Vec<Discovered> {
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else { return Vec::new() };
    let query = build_query();
    let _ = sock.send_to(&query, MDNS_ADDR);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(120)));
    let start = Instant::now();
    let mut last_sent = Instant::now();
    let mut state = MdnsState::default();
    let mut buf = [0u8; 1500];
    while start.elapsed() < Duration::from_millis(1400) {
        if last_sent.elapsed() >= Duration::from_millis(450) {
            let _ = sock.send_to(&query, MDNS_ADDR);
            last_sent = Instant::now();
        }
        match sock.recv_from(&mut buf) {
            Ok((n, _peer)) => parse_packet(&buf[..n], &mut state),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => break,
        }
    }
    let mut list = collect(&state);
    let me = local_ipv4();
    list.retain(|d| Some(&d.ip) != me.as_ref());
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_rr(buf: &mut Vec<u8>, owner: &str, kind: u16, rdata: &[u8]) {
        encode_name(buf, owner);
        buf.extend_from_slice(&kind.to_be_bytes());
        buf.extend_from_slice(&1u16.to_be_bytes()); // IN
        buf.extend_from_slice(&120u32.to_be_bytes());
        buf.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
        buf.extend_from_slice(rdata);
    }

    fn name_bytes(name: &str) -> Vec<u8> {
        let mut v = Vec::new();
        encode_name(&mut v, name);
        v
    }

    fn sample_response() -> Vec<u8> {
        let inst = "yajarvis-kitchen._http._tcp.local";
        let host = "yajarvis-kitchen.local";
        let mut buf = Vec::new();
        buf.extend_from_slice(&0x1234u16.to_be_bytes());
        buf.extend_from_slice(&0x8400u16.to_be_bytes());
        buf.extend_from_slice(&1u16.to_be_bytes()); // QD
        buf.extend_from_slice(&4u16.to_be_bytes()); // AN
        buf.extend_from_slice(&[0u8; 4]);
        // question (legacy unicast reply echoes it)
        encode_name(&mut buf, SERVICE);
        buf.extend_from_slice(&TYPE_PTR.to_be_bytes());
        buf.extend_from_slice(&1u16.to_be_bytes());
        // PTR
        put_rr(&mut buf, SERVICE, TYPE_PTR, &name_bytes(inst));
        // SRV
        let mut srv = vec![0, 0, 0, 0];
        srv.extend_from_slice(&8080u16.to_be_bytes());
        srv.extend_from_slice(&name_bytes(host));
        put_rr(&mut buf, inst, TYPE_SRV, &srv);
        // TXT
        let mut txt = Vec::new();
        for e in ["path=/", "model=mini1", "version=0.11.6"] {
            txt.push(e.len() as u8);
            txt.extend_from_slice(e.as_bytes());
        }
        put_rr(&mut buf, inst, TYPE_TXT, &txt);
        // A
        put_rr(&mut buf, host, TYPE_A, &[192, 168, 1, 236]);
        buf
    }

    #[test]
    fn parses_yajarvis_mdns_response() {
        let mut st = MdnsState::default();
        parse_packet(&sample_response(), &mut st);
        let found = collect(&st);
        assert_eq!(found.len(), 1);
        let d = &found[0];
        assert_eq!(d.ip, "192.168.1.236");
        assert_eq!(d.port, 8080);
        assert_eq!(d.host(), "192.168.1.236:8080");
        assert_eq!(d.model, "mini1");
        assert_eq!(d.version, "0.11.6");
        assert_eq!(d.title(), "Мини");
        assert_eq!(d.display_name(), "Мини (192.168.1.236)");
        assert_eq!(d.option_label(), "Мини · 0.11.6 · 192.168.1.236:8080");
    }

    #[test]
    fn ignores_other_http_services_and_non_responses() {
        // чужой сервис _http._tcp.local (не YaJarvis)
        let mut buf = Vec::new();
        buf.extend_from_slice(&0u16.to_be_bytes());
        buf.extend_from_slice(&0x8400u16.to_be_bytes());
        buf.extend_from_slice(&0u16.to_be_bytes()); // QD = 0
        buf.extend_from_slice(&2u16.to_be_bytes()); // AN = 2
        buf.extend_from_slice(&[0u8; 4]); // NS/AR = 0
        put_rr(&mut buf, SERVICE, TYPE_PTR, &name_bytes("printer._http._tcp.local"));
        let mut srv = vec![0, 0, 0, 0];
        srv.extend_from_slice(&80u16.to_be_bytes());
        srv.extend_from_slice(&name_bytes("printer.local"));
        put_rr(&mut buf, "printer._http._tcp.local", TYPE_SRV, &srv);
        let mut st = MdnsState::default();
        parse_packet(&buf, &mut st);
        assert!(collect(&st).is_empty());

        // запрос (QR=0) не разбираем
        let mut st = MdnsState::default();
        parse_packet(&build_query(), &mut st);
        assert!(collect(&st).is_empty());
    }

    #[test]
    fn reads_compressed_names() {
        // SRV target как указатель на имя хоста из дополнительного RR
        let mut buf = Vec::new();
        buf.extend_from_slice(&0u16.to_be_bytes());
        buf.extend_from_slice(&0x8400u16.to_be_bytes());
        buf.extend_from_slice(&0u16.to_be_bytes()); // QD = 0
        buf.extend_from_slice(&2u16.to_be_bytes()); // AN = 2
        buf.extend_from_slice(&[0u8; 4]); // NS/AR = 0
        // A-запись с полным именем хоста; запоминаем смещение её имени
        let owner_off = buf.len();
        put_rr(&mut buf, "yajarvis.local", TYPE_A, &[10, 0, 0, 7]);
        // SRV с указателем на имя хоста
        let inst = "yajarvis._http._tcp.local";
        encode_name(&mut buf, inst);
        buf.extend_from_slice(&TYPE_SRV.to_be_bytes());
        buf.extend_from_slice(&1u16.to_be_bytes());
        buf.extend_from_slice(&120u32.to_be_bytes());
        let mut srv = vec![0, 0, 0, 0];
        srv.extend_from_slice(&8081u16.to_be_bytes());
        srv.push(0xC0);
        srv.push(owner_off as u8);
        buf.extend_from_slice(&(srv.len() as u16).to_be_bytes());
        buf.extend_from_slice(&srv);
        let mut st = MdnsState::default();
        parse_packet(&buf, &mut st);
        let found = collect(&st);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].ip, "10.0.0.7");
        assert_eq!(found[0].port, 8081);
    }
}
