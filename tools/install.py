#!/usr/bin/env python3
"""Установить плагин settings-sync на колонку через API её панели.

    python3 tools/install.py --host http://192.168.1.189:8080 \
        --zip dist/settings-sync-arm64.zip --password-file /path/to/pw

Пароль читается из файла (или переменной окружения JARVIS_PANEL_PASSWORD),
никогда не печатается.
"""

import argparse
import json
import os
import sys
import urllib.error
import urllib.request


def request(base, method, path, body=None, headers=None):
    req = urllib.request.Request(base + path, data=body, method=method)
    req.add_header("X-Jarvis", "1")
    for k, v in (headers or {}).items():
        req.add_header(k, v)
    try:
        with urllib.request.urlopen(req, timeout=60) as resp:
            return resp.status, resp.headers, resp.read()
    except urllib.error.HTTPError as e:
        return e.code, e.headers, e.read()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--host", required=True)
    ap.add_argument("--zip", required=True)
    ap.add_argument("--password-file")
    args = ap.parse_args()

    pw = os.environ.get("JARVIS_PANEL_PASSWORD", "")
    if args.password_file:
        with open(args.password_file, encoding="utf-8") as f:
            pw = f.read().strip()
    if not pw:
        sys.exit("нет пароля: --password-file или JARVIS_PANEL_PASSWORD")
    base = args.host.rstrip("/")

    st, hdr, body = request(
        base,
        "POST",
        "/api/login",
        json.dumps({"password": pw}).encode(),
        {"Content-Type": "application/json"},
    )
    if st != 200:
        sys.exit(f"login: HTTP {st}: {body[:200]!r}")
    cookie = "; ".join(
        v.split(";", 1)[0] for k, v in hdr.items() if k.lower() == "set-cookie"
    )
    if not cookie:
        sys.exit("login: нет Set-Cookie")

    st, _, body = request(base, "GET", "/api/state", headers={"Cookie": cookie})
    if st == 200:
        state = json.loads(body)
        sp = state.get("speaker") or {}
        print(
            f"колонка: {state.get('version')} / {sp.get('model_id') or sp.get('model')}"
        )
    else:
        print(f"state: HTTP {st}")

    with open(args.zip, "rb") as f:
        blob = f.read()
    path = "/api/plugins/upload"
    for _ in range(2):
        st, _, body = request(
            base,
            "POST",
            path,
            blob,
            {"Cookie": cookie, "Content-Type": "application/zip"},
        )
        if st != 200:
            sys.exit(f"upload: HTTP {st}: {body[:300]!r}")
        res = json.loads(body)
        consent = res.get("consent")
        if not consent:
            print(
                f"upload: установлено {res.get('plugin', {}).get('id')} "
                f"{res.get('plugin', {}).get('version')}"
            )
            break
        # 0.11.9+: сначала согласие владельца, затем тот же архив с approved=<sha256 архива>
        access = ", ".join(
            f"{i.get('id')}:{','.join(i.get('values') or [])}"
            for i in consent.get("report", {}).get("access", [])
        )
        print(
            f"согласие: {consent.get('plugin', {}).get('id')} "
            f"{consent.get('plugin', {}).get('version')}, доступ: {access or 'нет'}"
        )
        path = "/api/plugins/upload?approved=" + consent["archive"]
    else:
        sys.exit("upload: согласие не принято")

    st, _, body = request(base, "GET", "/api/plugins", headers={"Cookie": cookie})
    installed = {}
    if st == 200:
        for p in json.loads(body).get("installed", []):
            installed[p.get("id")] = p
    p = installed.get("settings-sync")
    if not p:
        sys.exit("после upload плагин не найден в списке")
    print(
        f"установлен: {p.get('name')} {p.get('version')} enabled={p.get('enabled')} "
        f"running={p.get('running')} error={p.get('error')!r}"
    )
    if not p.get("enabled"):
        st, _, body = request(
            base,
            "POST",
            "/api/plugins/settings-sync/enable",
            json.dumps({"on": True}).encode(),
            {"Cookie": cookie, "Content-Type": "application/json"},
        )
        print(f"enable: HTTP {st}: {body.decode('utf-8', 'replace')[:200]}")


if __name__ == "__main__":
    main()
