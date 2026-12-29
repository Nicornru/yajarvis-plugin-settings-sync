#!/usr/bin/env python3
"""Проверяет ELF и упаковывает плагин под arm64, armv7 и android-arm64 (Станция 1).

Запуск из каталога settings-sync после сборки всех таргетов:
    cargo build --release --target aarch64-unknown-linux-musl
    cargo build --release --target armv7-unknown-linux-musleabihf
    cargo build --release --target aarch64-linux-android   # NDK clang, см. README
    python3 tools/package.py
"""

import hashlib
import json
import os
import struct
import zipfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ARCHES = [
    ("arm64", "aarch64-unknown-linux-musl", 183),
    ("armv7", "armv7-unknown-linux-musleabihf", 40),
    ("android-arm64", "aarch64-linux-android", 183),
]

with open(os.path.join(ROOT, "plugin.json"), encoding="utf-8") as f:
    manifest = json.load(f)
name = manifest["main"]

for arch, target, machine in ARCHES:
    bin_path = os.path.join(ROOT, "target", target, "release", name)
    out = os.path.join(ROOT, "dist", f"jarvis-plugin-{arch}.zip")
    with open(bin_path, "rb") as f:
        head = f.read(64)
    assert head[:4] == b"\x7fELF", f"{arch}: не ELF"
    got = struct.unpack_from("<H", head, 18)[0]
    assert got == machine, f"{arch}: ожидался e_machine {machine}, а тут {got}"

    m = dict(manifest)
    m["arch"] = arch
    os.makedirs(os.path.dirname(out), exist_ok=True)
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("plugin.json", json.dumps(m, ensure_ascii=False, indent=2) + "\n")
        z.write(bin_path, name)

    with zipfile.ZipFile(out) as z:
        print("zip:", out, os.path.getsize(out), "байт;", z.namelist())

sums = []
for arch, _, _ in ARCHES:
    path = os.path.join(ROOT, "dist", f"jarvis-plugin-{arch}.zip")
    with open(path, "rb") as f:
        digest = hashlib.sha256(f.read()).hexdigest()
    sums.append(f"{digest}  jarvis-plugin-{arch}.zip")
sums_path = os.path.join(ROOT, "dist", "SHA256SUMS")
with open(sums_path, "w", encoding="ascii", newline="\n") as f:
    f.write("\n".join(sums) + "\n")
print("sums:", sums_path)
