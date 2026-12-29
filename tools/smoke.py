#!/usr/bin/env python3
"""Интеграционный смоук settings-sync: настоящий бинарник плагина + фейковая колонка (HTTP).

Запуск из каталога settings-sync после `cargo build` (host-цель, в WSL):
    python3 tools/smoke.py
Проверяет: добавление слейва через промпты, проверку связи, авто-синк (настройки,
характеры, промпты, плагины), идемпотентность повторного синка и перенос ключей.
"""

import hashlib
import io
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import threading
import zipfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(ROOT, "target", "debug", "settings-sync")
PORT = 18087
COOKIE = "jarvis_session=ok.sig"

MASTER = {
    "city": "Москва",
    "timezone": "Europe/Moscow",
    "language": "ru",
    "music_source": "navidrome",
    "wake_enabled": True,
    "wake_interrupt": True,
    "voice_barge_in": False,
    "end_chime": True,
    "wake_reply_enabled": True,
    "wake_reply_instant": False,
    "wake_reply_sound": "voice",
    "voice_error_alice": True,
    "wake_check": False,
    "follow_up_s": 5.0,
    "alarm_prep": {"minutes": 15, "devices": [], "summary": False},
    "bio_enabled": False,
    "counteractivation_enabled": False,
    "gemini_voice_likes": [],
    "radio_off": False,
    "memory": {"separate": True, "model": "x"},
    "bio_thresholds": {"p1": 80.0},
    "night": {
        "enabled": True,
        "from": "23:30",
        "to": "07:30",
        "voice": 20,
        "bright": 10,
        "speaker": 3,
    },
    "modes": {
        "clock": True,
        "brightness": 60,
        "dnd": True,
        "from": "22:00",
        "to": "08:00",
        "clock_in_dnd": True,
        "lock_buttons": False,
        "offline_speech": False,
        "alice_confirmations": True,
    },
    "dns_servers": "1.1.1.1",
    "dns_mode": "custom",
    "local_domain": "home",
    "lan_only": True,
    "home_via": "jarvis",
    "home_use": {"yandex": True},
    "vpn": {"openai": False},
    "vpn_auto_switch": True,
    "mic_gain_db": 10,
    "volume": 80,
    "wake_sensitivity": 3,
    "led": {"enabled": True, "brightness": 90},
    "profiles": [
        {
            "id": "p1",
            "name": "Джарвис",
            "color": 2,
            "mode": "classic",
            "engine": "classic",
            "voice": "valtz",
            "prompt": "c1",
            "llm_engine": "opencode-go",
            "llm_model": "hy4",
            "tts_engine": "station-voice",
            "tts_voice": "valtz",
            "stt_engine": "tinyasr-classic",
            "volume": 90,
            "idle_s": 8.0,
            "single_reply": False,
            "stt_silence_s": 0.7,
            "city": "Москва",
            "timezone": "Europe/Moscow",
            "wake_words": ["jarvis"],
            "fallback": "p2",
            "led": {"enabled": True, "brightness": 45},
        },
        {
            "id": "p2",
            "name": "Алиса",
            "color": 1,
            "mode": "classic",
            "engine": "classic",
            "voice": "alena",
            "prompt": "c2",
            "llm_engine": "alice",
            "tts_engine": "alice",
            "tts_voice": "alena",
            "stt_engine": "alice",
            "volume": 70,
            "idle_s": 5.0,
            "single_reply": True,
            "stt_silence_s": 0.5,
            "city": "Москва",
            "timezone": "Europe/Moscow",
            "wake_words": ["алиса"],
            "fallback": "",
        },
    ],
    "active": "p2",
    "prompts": [
        {"id": "c1", "name": "Джарвис по умолчанию", "text": "Ты Джарвис"},
        {"id": "c2", "name": "Алиса", "text": "Ты Алиса"},
    ],
    "password_hash": "master-hash",
    "session_key": "master-key",
    "openai_key": "sk-master-key",
    "yandex_token": "yandex-master",
    "vless": "vless://master",
    "home_assistant": {"url": "http://ha", "token": "ha-token"},
    "ha_bridge_token": "bridge-token",
    "ha_phrases": [{"id": "h1", "text": "привет"}],
    "speaker_room": "Спальня",
    "update_repo": "newfpv/YaJarvis",
    "train_mode": False,
    "bt_name": "Миди",
    "bt_mode": "sink",
    "maintenance": True,
    "watchdog": True,
    "onboarded": True,
    "plugins_warned": ["x"],
    "dev_mode": False,
}


def fresh_slave():
    return {
        "settings": {
            "wake_enabled": True,
            "wake_interrupt": True,
            "voice_barge_in": True,
            "end_chime": False,
            "wake_reply_enabled": True,
            "wake_reply_instant": False,
            "wake_reply_sound": "voice",
            "voice_error_alice": True,
            "wake_check": True,
            "follow_up_s": 5,
            "city": "Питер",
            "timezone": "Europe/Moscow",
            "language": "ru",
            "music_source": "alice",
            "alarm_prep": {"minutes": 15, "devices": [], "summary": False},
            "bio_enabled": False,
            "counteractivation_enabled": True,
            "radio": False,
            "bio_thresholds": {"p1": 81.5},
            "night": {
                "enabled": False,
                "from": "23:00",
                "to": "08:00",
                "voice": 35,
                "bright": 5,
                "speaker": 8,
            },
            "modes": {
                "clock": False,
                "brightness": 30,
                "dnd": False,
                "from": "23:00",
                "to": "07:00",
                "clock_in_dnd": False,
                "lock_buttons": True,
                "offline_speech": True,
                "alice_confirmations": False,
            },
            "dns_servers": "",
            "dns_mode": "auto",
            "local_domain": "",
            "lan_only": False,
            "home_via": "alice",
            "home_use": {"yandex": False},
            "mic_gain_db": 20,
            "volume": 30,
            "wake_sensitivity": 3,
            "led": {"enabled": False, "brightness": 15},
        },
        "profiles": [
            {
                "id": "px",
                "name": "Старый",
                "color": 1,
                "mode": "classic",
                "engine": "classic",
                "voice": "a",
                "prompt": "",
                "llm_engine": "alice",
                "tts_engine": "alice",
                "stt_engine": "alice",
                "volume": 60,
                "idle_s": 5.0,
                "single_reply": False,
                "stt_silence_s": 0.5,
                "city": "Питер",
                "timezone": "Europe/Moscow",
                "wake_words": ["старый"],
                "fallback": "",
            },
            {
                "id": "ps",
                "name": "Джарвис",
                "color": 2,
                "mode": "classic",
                "engine": "classic",
                "voice": "valtz",
                "prompt": "cold",
                "llm_engine": "opencode-go",
                "llm_model": "old",
                "tts_engine": "station-voice",
                "tts_voice": "valtz",
                "stt_engine": "tinyasr-classic",
                "volume": 50,
                "idle_s": 9.0,
                "single_reply": False,
                "stt_silence_s": 0.7,
                "city": "Питер",
                "timezone": "Europe/Moscow",
                "wake_words": ["джарвис"],
                "fallback": "",
            },
        ],
        "active": "px",
        "prompts": [{"id": "cold", "name": "Старый промпт", "text": "..."}],
        "vpn": {"openai": True},
        "vpn_auto_switch": False,
        "plugins": {},
        "uploads": [],
        "install_calls": [],
        "patches": [],
        "restored": None,
        "ids": {"p": 0, "c": 0},
    }


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def _json(self, code, obj, cookie=None):
        body = json.dumps(obj, ensure_ascii=False).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        if cookie:
            self.send_header("Set-Cookie", cookie)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _raw(self):
        return self.rfile.read(int(self.headers.get("Content-Length", 0)))

    def _auth(self):
        if self.command != "GET" and self.headers.get("X-Jarvis") != "1":
            self._json(403, {"error": "нужен X-Jarvis"})
            return False
        if self.path != "/api/login" and COOKIE not in (
            self.headers.get("Cookie") or ""
        ):
            self._json(401, {"error": "нет сессии"})
            return False
        return True

    def do_GET(self):
        if not self._auth():
            return
        s = STATE
        if self.path == "/api/state":
            return self._json(
                200,
                {
                    "version": "0.11.9",
                    "speaker": {"model": "midi", "model_id": "midi"},
                    "profiles": s["profiles"],
                    "active": s["active"],
                    "prompts": s["prompts"],
                    "settings": s["settings"],
                    "vpn": s["vpn"],
                    "vpn_auto_switch": s["vpn_auto_switch"],
                },
            )
        if self.path == "/api/plugins":
            installed = []
            for i, pd in s["plugins"].items():
                vals = dict(pd["values"])
                for k, t in pd.get("defs", {}).items():
                    if t == "password" and isinstance(vals.get(k), str):
                        pw = vals[k]
                        vals[k] = ("•••" + pw[-4:]) if len(pw) > 8 else "•••"
                installed.append(
                    {
                        "id": i,
                        "version": pd["version"],
                        "kind": pd["kind"],
                        "enabled": pd["enabled"],
                        "name": pd["name"],
                        "values": vals,
                    }
                )
            return self._json(200, {"installed": installed, "arch": "arm64"})
        if self.path == "/api/backup":
            return self._backup()
        self._json(404, {"error": "not found"})

    def do_POST(self):
        raw = self._raw()
        if self.path == "/api/login":
            if self.headers.get("X-Jarvis") != "1":
                return self._json(403, {"error": "нужен X-Jarvis"})
            if json.loads(raw or b"{}").get("password") != "slavepass":
                return self._json(401, {"error": "Неверный пароль"})
            return self._json(200, {"ok": True}, cookie=COOKIE + "; Path=/; HttpOnly")
        if not self._auth():
            return
        if self.path == "/api/plugins/upload":
            z = zipfile.ZipFile(io.BytesIO(raw))
            manifest = json.loads(z.read("plugin.json"))
            defaults = {}
            defs = {}
            for d in manifest.get("settings", []):
                defs[d["key"]] = d.get("type", "text")
                if "default" in d:
                    defaults[d["key"]] = d["default"]
            STATE["plugins"][manifest["id"]] = {
                "version": manifest["version"],
                "kind": manifest["kind"],
                "enabled": True,
                "name": manifest["name"],
                "values": defaults,
                "defs": defs,
            }
            STATE["uploads"].append(manifest["id"])
            return self._json(200, {"ok": True, "id": manifest["id"]})
        body = json.loads(raw) if raw[:1] == b"{" else {}
        if self.path == "/api/active":
            if not any(p["id"] == body.get("id") for p in STATE["profiles"]):
                return self._json(400, {"error": "нет профиля"})
            STATE["active"] = body["id"]
            return self._json(200, {"ok": True})
        if self.path == "/api/profiles/order":
            ids = body.get("ids", [])
            order = {pid: i for i, pid in enumerate(ids)}
            STATE["profiles"].sort(key=lambda p: order.get(p["id"], 999))
            return self._json(200, {"ok": True})
        m = re.match(r"^/api/plugins/([^/]+)/enable$", self.path)
        if m:
            p = STATE["plugins"].get(m.group(1))
            if not p:
                return self._json(404, {"error": "нет плагина"})
            p["enabled"] = bool(body.get("on"))
            return self._json(200, {"ok": True})
        m = re.match(r"^/api/plugins/([^/]+)/settings$", self.path)
        if m:
            p = STATE["plugins"].get(m.group(1))
            if not p:
                return self._json(404, {"error": "нет плагина"})
            for k, v in body.items():
                if p["defs"].get(k) == "password" and v == "":
                    continue
                if v is None:
                    p["values"].pop(k, None)
                else:
                    p["values"][k] = v
            return self._json(200, {"ok": True})
        if self.path == "/api/plugins/install":
            STATE["install_calls"].append(body)
            return self._json(404, {"error": "нет в каталоге"})
        if self.path == "/api/backup/restore":
            z = zipfile.ZipFile(io.BytesIO(raw))
            manifest = json.loads(z.read("backup.json"))
            assert (
                manifest["format"] == "yajarvis-backup"
                and manifest["schema_version"] == 1
            )
            assert manifest["plugins"] == []
            entry = manifest["files"][0]
            assert entry["path"] == "settings.json"
            data = z.read("data/settings.json")
            assert len(data) == entry["size"]
            assert hashlib.sha256(data).hexdigest() == entry["sha256"]
            STATE["restored"] = json.loads(data)
            STATE["restored_manifest"] = manifest
            return self._json(200, {"ok": True, "restarting": False, "files": 1})
        self._json(404, {"error": "not found"})

    def do_PUT(self):
        raw = self._raw()
        if not self._auth():
            return
        body = json.loads(raw) if raw[:1] in (b"{",) else {}
        if self.path == "/api/settings":
            STATE["patches"].append(body)
            for k, v in body.items():
                if k == "vpn":
                    STATE["vpn"].update(v)
                elif k == "vpn_auto_switch":
                    STATE["vpn_auto_switch"] = v
                else:
                    STATE["settings"][k] = v
            return self._json(200, {"ok": True})
        if self.path == "/api/profile":
            p = dict(body)
            existing = next(
                (x for x in STATE["profiles"] if x["id"] == p.get("id")), None
            )
            if existing is not None:
                STATE["profiles"][STATE["profiles"].index(existing)] = p
                pid = p["id"]
            else:
                STATE["ids"]["p"] += 1
                pid = "pnew%d" % STATE["ids"]["p"]
                p["id"] = pid
                STATE["profiles"].append(p)
            # как ядро: fallback на несуществующий профиль очищается
            cur = next(x for x in STATE["profiles"] if x["id"] == pid)
            if cur.get("fallback") and not any(
                x["id"] == cur["fallback"] for x in STATE["profiles"]
            ):
                cur["fallback"] = ""
            return self._json(200, {"ok": True, "id": pid})
        if self.path == "/api/prompt":
            p = dict(body)
            existing = next(
                (x for x in STATE["prompts"] if x["id"] == p.get("id") and p.get("id")),
                None,
            )
            if existing is not None:
                STATE["prompts"][STATE["prompts"].index(existing)] = p
                return self._json(200, {"ok": True, "id": p["id"]})
            STATE["ids"]["c"] += 1
            p["id"] = "cnew%d" % STATE["ids"]["c"]
            STATE["prompts"].append(p)
            return self._json(200, {"ok": True, "id": p["id"]})
        self._json(404, {"error": "not found"})

    def do_DELETE(self):
        if not self._auth():
            return
        q = "?" in self.path and self.path.split("?", 1)[1] or ""
        pid = (re.search(r"id=([^&]+)", q) or [None, ""])[1]
        if self.path.startswith("/api/profile"):
            if pid == STATE["active"]:
                return self._json(400, {"error": "нельзя удалить активный"})
            STATE["profiles"] = [p for p in STATE["profiles"] if p["id"] != pid]
            return self._json(200, {"ok": True})
        if self.path.startswith("/api/prompt"):
            if any(p.get("prompt") == pid for p in STATE["profiles"]):
                return self._json(400, {"error": "промпт используется"})
            STATE["prompts"] = [p for p in STATE["prompts"] if p["id"] != pid]
            return self._json(200, {"ok": True})
        self._json(404, {"error": "not found"})

    def _backup(self):
        settings = {
            "password_hash": "slave-hash",
            "session_key": "slave-key",
            "openai_key": "",
            "yandex_token": "",
            "vless": "",
            "mic_gain_db": 25,
            "volume": 35,
            "led": {"enabled": False, "brightness": 15},
            "speaker_room": "Кухня",
            "update_repo": "Nicornru/YaJarvis",
            "bt_name": "Станция 1",
            "onboarded": True,
            "plugins_warned": ["y"],
            "maintenance": False,
            "watchdog": False,
            "night": {
                "enabled": False,
                "from": "00:00",
                "to": "06:00",
                "voice": 55,
                "bright": 4,
                "speaker": 9,
            },
            "modes": {
                "clock": False,
                "brightness": 20,
                "dnd": False,
                "from": "01:00",
                "to": "05:00",
                "clock_in_dnd": False,
                "lock_buttons": True,
                "offline_speech": True,
                "alice_confirmations": False,
            },
            "profiles": [
                {
                    "id": "ps",
                    "name": "Джарвис",
                    "volume": 50,
                    "led": {"enabled": False, "brightness": 15},
                },
                {"id": "pold", "name": "Старый", "volume": 60},
            ],
            "active": "ps",
            "city": "Питер",
        }
        raw = json.dumps(settings, ensure_ascii=False, indent=2).encode()
        manifest = {
            "format": "yajarvis-backup",
            "schema_version": 1,
            "app_version": "0.11.9",
            "created_at": "2026-12-29T10:00:00Z",
            "model": "mini1",
            "arch": "armv7",
            "files": [
                {
                    "path": "settings.json",
                    "sha256": hashlib.sha256(raw).hexdigest(),
                    "size": len(raw),
                }
            ],
            "plugins": [],
        }
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as z:
            z.writestr("backup.json", json.dumps(manifest))
            z.writestr("data/settings.json", raw)
        body = buf.getvalue()
        self.send_response(200)
        self.send_header("Content-Type", "application/zip")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def frame(obj):
    data = json.dumps(obj, ensure_ascii=False).encode()
    return struct.pack("<I", len(data)) + data


def read_frame(p):
    hdr = p.stdout.read(4)
    assert len(hdr) == 4, "плагин закрылся"
    return json.loads(p.stdout.read(struct.unpack("<I", hdr)[0]).decode())


def call(p, method, params):
    p.stdin.write(frame({"method": method, "params": params}))
    p.stdin.flush()
    return read_frame(p)


def action(p, act, step="", value=""):
    r = call(p, "panel.action", {"action": act, "step": step, "value": value})
    assert "error" not in r, r
    return r["result"]


def main():
    global STATE
    STATE = fresh_slave()
    tmp = tempfile.mkdtemp(prefix="ss-smoke-")
    data = os.path.join(tmp, "data")
    pdir = os.path.join(data, "plugins", "navidrome")
    cwd = os.path.join(data, "plugins", "settings-sync", "data")
    os.makedirs(pdir)
    os.makedirs(cwd)
    with open(os.path.join(data, "settings.json"), "w") as f:
        json.dump(MASTER, f, ensure_ascii=False)
    with open(os.path.join(data, "plugins.json"), "w") as f:
        json.dump(
            {
                "navidrome": {
                    "enabled": True,
                    "settings": {"url": "http://nas", "password": "supersecret1234"},
                }
            },
            f,
        )
    with open(os.path.join(pdir, "plugin.json"), "w") as f:
        json.dump(
            {
                "id": "navidrome",
                "name": "Navidrome",
                "version": "1.2.0",
                "kind": "lua",
                "main": "main.lua",
                "api": 1,
                "settings": [
                    {"key": "url", "label": "URL", "type": "text"},
                    {
                        "key": "user",
                        "label": "User",
                        "type": "text",
                        "default": "admin",
                    },
                    {"key": "password", "label": "Password", "type": "password"},
                ],
            },
            f,
        )
    with open(os.path.join(pdir, "main.lua"), "w") as f:
        f.write("return {}\n")

    server = ThreadingHTTPServer(("127.0.0.1", PORT), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()

    logf = open(os.path.join(tmp, "plugin.log"), "wb")
    p = subprocess.Popen(
        [BIN], cwd=cwd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=logf
    )
    try:
        p.stdin.write(
            frame({"method": "init", "params": {"api": 1, "settings": {}, "info": {}}})
        )
        p.stdin.flush()
        init = read_frame(p)
        assert init["result"]["api"] == 1, init

        # 1. Добавление слейва через промпты
        r = action(p, "add-slave")
        assert r["prompt"]["step"] == "host", r
        r = action(p, "add-slave", "host", "127.0.0.1:%d" % PORT)
        assert r["prompt"]["step"] == "name", r
        r = action(p, "add-slave", "name", "Мини 1")
        assert r["prompt"]["step"] == "pass" and r["prompt"]["type"] == "password", r
        r = action(p, "add-slave", "pass", "slavepass")
        assert "сохранён" in r["message"] and "1" in r["message"], r
        print("1. add-slave:", r["message"])

        # 2. Проверка связи
        r = action(p, "check")
        assert "Мини 1: ок" in r["message"] and "0.11.9" in r["message"], r
        print("2. check:", r["message"])

        # 3. Синхронизация
        r = action(p, "sync")
        print("3. sync:", r["message"])
        assert "Мини 1: обновлено" in r["message"], r
        s = STATE
        st = s["settings"]
        assert (
            st["city"] == "Москва"
            and st["music_source"] == "navidrome"
            and st["radio"] is True
        )
        assert st["night"] == {
            "enabled": True,
            "from": "23:30",
            "to": "07:30",
            "voice": 35,
            "bright": 5,
            "speaker": 8,
        }, st["night"]
        assert (
            st["modes"]["dnd"] is True
            and st["modes"]["clock"] is False
            and st["modes"]["brightness"] == 30
        ), st["modes"]
        assert (
            st["bio_thresholds"] == {"p1": 80.0}
            and st["dns_servers"] == "1.1.1.1"
            and st["dns_mode"] == "custom"
        )
        assert (
            st["home_use"]["yandex"] is True
            and st["lan_only"] is True
            and st["memory"] == {"separate": True, "model": "x"}
        )
        assert (
            st["mic_gain_db"] == 20
            and st["volume"] == 30
            and st["wake_sensitivity"] == 3
        )
        assert "mic_gain_db" not in s["patches"][0] and "volume" not in s["patches"][0]

        # характеры и промпты
        names = [x["name"] for x in s["profiles"]]
        assert names == ["Джарвис", "Алиса"], names
        pj = next(x for x in s["profiles"] if x["name"] == "Джарвис")
        pa = next(x for x in s["profiles"] if x["name"] == "Алиса")
        assert pj["volume"] == 50 and "led" not in pj and pj["llm_model"] == "hy4", pj
        assert pj["fallback"] == pa["id"], (pj["fallback"], pa["id"])
        assert pj["wake_words"] == ["jarvis"] and pj["city"] == "Москва"
        pnames = sorted(x["name"] for x in s["prompts"])
        assert pnames == ["Алиса", "Джарвис по умолчанию"], pnames
        assert pj["prompt"] in [x["id"] for x in s["prompts"]]
        assert s["active"] == pa["id"], s["active"]

        # плагин: загружен, включён, настройки применены (включая пароль), без data/
        assert s["uploads"] == ["navidrome"], s["uploads"]
        nd = s["plugins"]["navidrome"]
        assert nd["enabled"] is True and nd["values"]["url"] == "http://nas", nd
        assert (
            nd["values"]["password"] == "supersecret1234"
            and nd["values"]["user"] == "admin"
        ), nd

        # 4. Идемпотентность: второй синк ничего не меняет
        before = (
            json.dumps(s["settings"], sort_keys=True),
            json.dumps(s["profiles"], sort_keys=True),
            json.dumps(s["prompts"], sort_keys=True),
            json.dumps(s["plugins"], sort_keys=True),
        )
        r = action(p, "sync")
        print("4. sync #2:", r["message"])
        after = (
            json.dumps(s["settings"], sort_keys=True),
            json.dumps(s["profiles"], sort_keys=True),
            json.dumps(s["prompts"], sort_keys=True),
            json.dumps(s["plugins"], sort_keys=True),
        )
        if not r["message"].endswith("без изменений"):
            print(
                "DEBUG patches:",
                json.dumps(s["patches"][1:], ensure_ascii=False)[:1500],
            )
            print(
                "DEBUG profiles:", json.dumps(s["profiles"], ensure_ascii=False)[:2500]
            )
            print("DEBUG prompts:", json.dumps(s["prompts"], ensure_ascii=False)[:800])
            print("DEBUG plugins:", json.dumps(s["plugins"], ensure_ascii=False)[:900])
        assert r["message"].endswith("без изменений"), r["message"]
        assert before == after, "второй синк изменил состояние"

        # 5. Ключи
        r = action(p, "keys")
        print("5. keys:", r["message"])
        assert "ключи перенесены" in r["message"], r
        rest = s["restored"]
        assert (
            rest["openai_key"] == "sk-master-key"
            and rest["yandex_token"] == "yandex-master"
        )
        assert (
            rest["home_assistant"] == {"url": "http://ha", "token": "ha-token"}
            and rest["ha_bridge_token"] == "bridge-token"
        )
        assert (
            rest["password_hash"] == "slave-hash" and rest["session_key"] == "slave-key"
        )
        assert (
            rest["mic_gain_db"] == 25
            and rest["volume"] == 35
            and rest["update_repo"] == "Nicornru/YaJarvis"
        )
        assert rest["speaker_room"] == "Кухня" and rest["bt_name"] == "Станция 1"
        assert rest["night"]["voice"] == 55 and rest["night"]["enabled"] is True
        assert rest["modes"]["clock"] is False and rest["modes"]["dnd"] is True
        assert [x["name"] for x in rest["profiles"]] == ["Джарвис", "Алиса"]
        assert (
            rest["profiles"][0]["volume"] == 50 and rest["profiles"][1]["volume"] == 70
        )
        assert rest["active"] == "p2" and s["restored_manifest"]["arch"] == "armv7"

        p.stdin.write(frame({"method": "shutdown", "params": {}}))
        p.stdin.flush()
        print("SMOKE OK")
    except Exception:
        sys.stderr.write(
            open(os.path.join(tmp, "plugin.log"), errors="replace").read()[-3000:]
        )
        raise
    finally:
        p.kill()
        server.shutdown()
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
