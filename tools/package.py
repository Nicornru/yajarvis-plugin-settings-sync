#!/usr/bin/env python3
"""Проверяет ELF и упаковывает плагин settings-sync в zip для загрузки в панель Миди.

Запуск из каталога settings-sync после `cargo build --release --target aarch64-unknown-linux-musl`:
    python3 tools/package.py
"""

import os
import struct
import zipfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(
    ROOT, "target", "aarch64-unknown-linux-musl", "release", "settings-sync"
)
OUT = os.path.join(ROOT, "dist", "settings-sync-arm64.zip")

with open(BIN, "rb") as f:
    head = f.read(64)
assert head[:4] == b"\x7fELF", "не ELF"
machine = struct.unpack_from("<H", head, 18)[0]
assert machine == 183, f"ожидался AArch64 (183), а тут {machine}"

os.makedirs(os.path.dirname(OUT), exist_ok=True)
with zipfile.ZipFile(OUT, "w", zipfile.ZIP_DEFLATED) as z:
    z.write(os.path.join(ROOT, "plugin.json"), "plugin.json")
    z.write(BIN, "settings-sync")

with zipfile.ZipFile(OUT) as z:
    print("zip:", OUT, os.path.getsize(OUT), "байт;", z.namelist())
