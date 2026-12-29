# settings-sync — плагин синхронизации колонок Jarvis

Rust-плагин (`kind: "rust"`, архивы `arm64` и `armv7`), который ставится **только на
колонку-мастер** и держит остальные колонки дома синхронными по ней:
общие настройки, характеры/промпты, плагины. Ядро YaJarvis не меняется — всё через
штатный HTTP API панелей.

## Что переносится автоматически (hot, без перезапуска слейвов)

- **Общие настройки** (`PUT /api/settings`, только изменённое): пробуждение и диалог,
  память, город/язык, источник музыки, ночной режим `enabled/from/to`, DND, пороги
  голоса, `bio_*`.
- **Сеть** (тумблер): DNS, локальный домен, `lan_only`, `home_via/home_use`,
  флаги `vpn`, `vpn_auto_switch`.
- **Характеры и промпты**: профили мастера (громкость и подсветка остаются у слейва,
  `volume`/`led`), активный, порядок; лишние профили и промпты слейва удаляются.
- **Плагины**: установка и обновление (Lua — копией с мастера; нативный — копией при
  той же архитектуре, иначе слейв ставит сам из каталога по id; на Android-форке
  нативные не трогаются), включённость и настройки (пароли — по совпадению маски хвоста).
  Удаление плагина на мастере не реплицируется.

## Что переносится только по кнопке «Перенести ключи»

Секреты ядра: API-ключи, `yandex_token`, `vless`, `proxy_yandex`, `vpn_subscriptions`,
`home_assistant` (токен + псевдонимы), `ha_bridge_token`, `ha_phrases`, `wake_profile`.
Как: `GET /api/backup` слейва → merge (слейв сохраняет `password_hash`, `session_key`,
всё железо, `speaker_room`, `ha_sound_target`, `update_repo` форка, `bt_*`, `train_*`) →
минимальный zip → `POST /api/backup/restore` (транзакционно). Возможен перезапуск jarvisd
на слейве. Во время разговора/музыки restore откажет — повторите позже.

## Что не синхронизируется никогда

`mic_gain_db`, `mic_boost_db`, `wake_sensitivity*`, громкости, `music_eq`, `room_eq`,
`alice_duck*`, `vol_scale`, `led.*`, `modes.clock/brightness/lock_buttons`,
`night.voice/bright/speaker`, `bt_*`, `double_tap_scene`, `alarm_stream_url`,
`standalone_no_alice`, `native_timers`, `profile.volume`, `profile.led`,
`speaker_room`, `ha_sound_target`, `update_*`, `train_*`, `password_hash`, `session_key`.

## Установка

Готовый архив — в [Releases](../../releases): `jarvis-plugin-arm64.zip` (Миди, Станция 3)
или `jarvis-plugin-armv7.zip` (Мини 1). Архивы собираются GitHub Actions при пуше тега `v*`.

1. На колонке-мастере: панель → Плагины → загрузить архив своей архитектуры.
2. Карточка плагина → «Добавить слейв» → IP (или IP:порт), имя, пароль панели слейва.
   Список слейвов и пароли хранятся в `data/slaves.json` (0600) в каталоге плагина.
3. «Проверить связь», затем «Синхронизировать сейчас» (дальше — само каждые `interval_min` минут).
4. «Перенести ключи» — когда на мастере добавили/сменили ключ и хотите отдать его слейвам.

Сборка из исходников (WSL/Linux, `jarvis-plugin-sdk` тянется из `newfpv/YaJarvis`):

```bash
rustup target add aarch64-unknown-linux-musl armv7-unknown-linux-musleabihf
cargo test
cargo build --release --target aarch64-unknown-linux-musl
cargo build --release --target armv7-unknown-linux-musleabihf
# Станция 1 (Android): NDK clang r25+
ndk=/opt/android-ndk-r25c; clang=$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android23-clang
CC_aarch64_linux_android=$clang AR_aarch64_linux_android=$(dirname $clang)/llvm-ar \
  CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$clang \
  cargo build --release --target aarch64-linux-android
python3 tools/package.py     # → dist/jarvis-plugin-{arm64,armv7,android-arm64}.zip + dist/SHA256SUMS
```

Автоустановка через API панели (пароль панели читается из файла):
`python3 tools/install.py --host http://<мастер>:8080 --zip dist/jarvis-plugin-arm64.zip --password-file <файл>`
(на 0.11.9+ скрипт сам проходит шаг согласия владельца).

Настройки плагина: интервал в минутах (5–1440, по умолчанию 15) и тумблеры
групп (общие / характеры / плагины / сеть).

Плагины, у которых на мастере указан GitHub-репозиторий (`source`), ставятся
на слейв **самим слейвом из релиза GitHub** (`POST /api/plugins/install` с repo;
на 0.11.9+ — с подтверждением consent), поэтому ядро проверяет SHA256SUMS и
помечает плагин «проверен SHA256SUMS». Копирование zip'ом (upload) остаётся
только для локальных плагинов без репозитория (`source: file`).

Добавление колонок-слейвов без ручного ввода адреса:

- **Найти колонки в сети** — mDNS-поиск (`YaJarvis*._http._tcp.local`, есть
  в ядре с 0.10.36): находит включённые колонки в той же сети, показывает
  модель, версию и адрес `IP:порт`, исключая саму эту колонку и уже добавленные.
  Выберите колонку из списка (если она одна — сразу) и введите пароль её панели.
- **Добавить слейв** — ручной ввод адреса и пароля (если mDNS не отвечает).

Исключения из синхронизации задаются одной кнопкой **Исключения**: она
показывает список «Добавить исключение…» и уже исключённые пункты (выбор
убирает пункт из списка). При добавлении — выпадающий список установленных
плагинов (с названиями) и настроек (с подписями и реальными сервисами
`vpn.*` / `home_use.*` текущей колонки).

Что можно исключить:

- **Плагин** (например `weather`): не ставим, не обновляем, не трогаем его
  включённость и настройки на слейвах.
- **Настройка** (например `city`, `follow_up_s`, `night.from`, `vpn.openai`,
  `radio`): пропускается и в автоцикле, и в «Перенести ключи» — остаётся как
  на слейве. Верхний ключ (`night`, `vpn`, `memory`) исключает всё вложенное.

Исключения хранятся в `data/exclude.json` рядом с остальными данными плагина
(при обновлении со старой версии строки из прежней таблицы настроек
подхватываются автоматически). Кнопки меняют список сразу — без перезапуска
плагина и без участия панели колонки.

## Разработка

- `src/api.rs` — HTTP-клиент панели (cookie сессии, `X-Jarvis: 1`).
- `src/fields.rs` — сборка patch настроек (только переносимое и изменённое).
- `src/profiles.rs` — характеры (поиск по id/имени, payload, сравнение).
- `src/plugins.rs` — матрица пушей плагинов, патч настроек с паролями, zip пакета.
- `src/backup.rs` — разбор бэкапа, merge ключей, минимальный backup-zip.
- `src/store.rs` — `slaves.json`, `exclude.json` (исключения), кеш `applied.json` (память).
- `src/discover.rs` — mDNS-поиск колонок Jarvis в локальной сети.
- `tools/smoke.py` — интеграционный смоук: бинарник + фейковая колонка по HTTP
  (добавление слейва, синк, идемпотентность, ключи). Запуск: `python3 tools/smoke.py`.

Проверено: 26 юнит-тестов, сборка под `aarch64-unknown-linux-musl`, смоук `SMOKE OK`.
