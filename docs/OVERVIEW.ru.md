# Reims Studio — обзор продукта

Портативный лаунчер для GPU-ускоренных macOS Tahoe VM на Windows и Linux.
Собран на Rust + iced (собственный UI без GPU), сам гость работает на QEMU +
reims-vgpu + metal2vulkan. Детали: [ARCHITECTURE.md](ARCHITECTURE.md),
[BRIDGE.md](BRIDGE.md), [ENGINE.md](ENGINE.md), [MCP.md](MCP.md),
[I18N.md](I18N.md).

## Основные фичи

### 1. Портативность и лёгкость
- Один каталог: без установщика, реестра и фоновых сервисов; работает и с флешки.
- UI рендерится на CPU (`vello-cpu`): GPU не нужен, ~17 МБ бинарь, ~33 МБ памяти в покое без ВМ (~64 МБ с запущенной ВМ).
- Перенос папки чинится сам: авторемонт путей при загрузке или `data migrate` (копирование с проверкой и перезаписью путей).
- 7 языков интерфейса, включая арабский (RTL); светлая/тёмная тема.
- _код: `crates/app/src/boot/`, `datamigrate/`, `ui/`, `i18n/`_

### 2. Мастер первого запуска
- Последовательный флоу: приветствие → проверка хоста (Doctor) → выбор движка → версия macOS → настройка VM → установка → итог.
- Подсказки по размерам (RAM/vCPU/диск) на основе реальных данных хоста.
- Recovery-чеклист перед стартом установки macOS.
- _код: `crates/app/src/ui/screens/setup/`, `state/setup.rs`_

### 3. Doctor: проверка хоста и исправления
- Проверяет виртуализацию (WHPX/KVM), память, GPU/Vulkan 1.3, диск, сетевые драйверы; на Linux называет отсутствующие пакеты (например `libxkbcommon-x11`).
- Одноклик-фиксы того, что можно починить: Hyper-V/WHPX, тихая установка TAP-Windows, `udmabuf`, группа `kvm`, `vm.max_map_count`, MGLRU, `kvm.ignore_msrs`, udev-правила, мост `reimsbr0`, raw-диски.
- Работает в фоне при каждом запуске; отчёт и вердикт доступны в Settings.
- _код: `crates/app/src/diagnose/`, `host_facts/`, `host_setup/`, `crates/platform/src/preflight.rs`_

### 4. Движки (engine bundles)
- Готовые CI-сборки с GitHub Releases: каналы `master` / `development` / `patched`, отдельный ARM-канал (`engines-arm-*`) для ARM64 beta.
- Загрузка с докачкой, проверка SHA-256, распаковка `.tar.zst`, установка и обновление.
- `manifest.json` как контракт: ABI, возможности (`host-drop` — живой нативный drag-in с собственным drop target окна движка (OLE на Windows, XDND на Linux X11, `wl_data_device` на Linux Wayland), `vm-suspend`, `win32-native-aio`), поддерживаемый диапазон macOS; отсутствующие флаги QEMU определяются пробой `--help`.
- _код: `crates/engine-mgr/`, `crates/app/src/catalog.rs`, `installer.rs`_

### 5. Виртуальные машины
- Страница Machines: все VM в `vms/`, статус, характеристики, предупреждения, действия.
- Создание, импорт существующего диска, клонирование через copy-on-write overlay, удаление.
- Папка хранения для каждой ВМ на шаге Configure (`storage_dir` в `vm.toml`, `--storage-dir` в CLI): системный диск, образ установщика и загрузки установщика можно вынести за пределы портативной папки; клон и удаление следуют этой папке, а миграция папки данных переносит внутреннюю и оставляет внешнюю как есть.
- Перенос файлов существующей ВМ: «Machines → Ещё действия → Перенести файлы…» (или «Сменить папку хранения…» в настройках активной ВМ) копирует `disk.qcow2` и `installer.img` с прогрессом и отменой, проверяет копии, переписывает `vm.toml` и регистрацию `reims-ctl` и удаляет старые копии после фиксации; работает только для выключенной ВМ, не для suspended, raw-passthrough и родителя клонов.
- Старт/стоп/жёсткий стоп/рестарт через `reims-ctl` (он владеет командной строкой QEMU); после перезапуска лаунчера VM «усыновляется» по `runtime.json`.
- Suspend/resume через QMP-миграцию: `suspend.vmstate` + запечатанные метаданные с отпечатком железа.
- Снапшоты диска (qcow2), компакция, изменение размера, raw-disk passthrough, USB passthrough.
- Настройка диск-контроллера и кэша, MAC сохраняется между регистрациями.
- _код: `crates/app/src/vm/`, `actions/ctl/`, `vm_inventory.rs`, `snapshot.rs`, `suspend/`_

### 6. Установка macOS
- Инсталлятор macOS качается напрямую с серверов Apple (`reims-util online-installer`), выбор версии по имени/номеру.
- OpenCore + OVMF, подготовка `installer.img` для QEMU.
- Автоустановка (unattended) в Recovery: стирание диска, `startosinstall`, пауза на Setup Assistant; управление из панели и CLI.
- Оффлайн-провижининг первого запуска (образ REIMSPROV): имя, аккаунт, пароль, без сети.
- _код: `crates/app/src/installer.rs`, `autoinstall/`, `provision/`, `crates/engine-mgr/src/opencore.rs`_

### 7. Графика и GPU
- Ускорение гостя через reims-vgpu: Metal → Vulkan на реальном GPU; fallback `VMware SVGA`, Safe Mode и `lavapipe` для изоляции проблем драйвера.
- Выбор GPU `VID:DID` (включая Vulkan-layer для одинаковых плат).
- Разрешение экрана, авто-разрешение под монитор, фиксация пропорций, borderless, полноэкранный хоткей.
- IME-мост (Windows), кеймапы и переназначение модификаторов.
- _код: `crates/app/src/gpu_probe.rs`, `crates/platform/src/vulkan.rs`, `guest_window/`, `monitors.rs`, `crates/vk-gpu-select/`_

### 8. Сеть
- Три режима на VM: NAT, bridge (мост к проводному uplink) и off.
- Bridge: Windows — общий capture hub через Npcap или TAP-Windows; Linux — kernel TAP + `reimsbr0` (подготовка через `pkexec` при старте). Wi-Fi uplink сознательно отклоняется.
- Проброс портов (hostfwd) с пресетами SSH/SMB/Screen Sharing.
- Управляющий линк в bridge/off для гостевого моста.
- DNS-контроль: системный резолвер или DoH; гостевой DNS-прокси включается/выключается одной командой.
- _код: `crates/packetbridge/`, `crates/app/src/vm/network.rs`, `bridge/dns.rs`_

### 9. Гость: общий буфер и файлы
- Guest bridge — HTTP-портал с токеном: буфер обмена (текст/файлы/PNG, политики на VM, эхо-защита), файловый портал, WebDAV-шара `~/ReimsShare` (+ доп. папки `/davf/<id>`).
- Guest agent (Rust, встраивается в лаунчер): синхронизация pasteboard через AppKit, watchdog монтирования, панель `overlayd` с журналом переносов и настоящим `NSDraggingSession` для drag-in, отчёт об активном окне, ввод текста, DNS-прокси.
- Drag & drop: файлы, перетащенные на окно VM, принимаются живым drop target движка (OLE на Windows, XDND на Linux X11, `wl_data_device` на Linux Wayland) и открываются нативным drag-сеансом в госте; обратный drag из гостя уходит через собственную drag-часть движка (OLE / XDND / `wl_data_source`) из папки `<portable>/drag-out/<vm>` (`REIMS_VGPU_WINDOW_DRAG_OUT_DIR`). Живые drag-части окна движка есть на Windows и Linux (X11 и Wayland); macOS-хост пока без них, координатор, мост и агент от ОС хоста не зависят.
- _код: `crates/guest-bridge/`, `crates/guest-agent/`, `crates/app/src/bridge/`, `guest-agent/*.swift`_

### 10. Обновления
- Автообновление лаунчера с GitHub Releases: проверка, скачивание с проверкой SHA-256, detached-установщик, kill-switch и выбор канала.
- Предложения обновления движка по подписке на каналы, применение после остановки VM.
- _код: `crates/app/src/update_check/`, `actions/update/autoupdate.rs`, `actions/update/engine_update.rs`_

### 11. Диагностика
- Логи в памяти + панель просмотра с фильтрацией.
- Экспорт redacted-архива (zip): summary, Doctor-находки, сигнатуры известных падений, конфиг, хвосты логов.
- Словарь сигнатур крашей (`signatures.json`), отладочная QMP-панель.
- _код: `crates/app/src/diagnostics/`, `log_view.rs`, `crates/core/src/contracts/signatures.rs`_

### 12. Автоматизация: CLI и MCP
- Всё, что делает GUI, доступно headless из того же бинаря: `--cli` (+ `--json`), команды `doctor`, `vm ...`, `snapshot`, `shot`, `key-down`, `diagnostics export` и др.
- Если запущен GUI, команда идёт через single-instance pipe к живому инстансу, иначе выполняется в процессе.
- MCP-сервер (`--mcp`, stdio): 27 инструментов для агентов — скриншоты, ввод, жизненный цикл VM, снапшоты, session-clone, raw QMP.
- `--check` / `--e2e`: проверка портативной папки и отрендеренной команды QEMU без дисплея.
- _код: `crates/app/src/cli_cmd.rs`, `cli_cmd/`, `mcp/`, `pipe_server.rs`, `pipe_proto.rs`, `boot/mod.rs`_

### 13. Для разработчиков
- Cargo-workspace из 11 крейтов, edition 2024, строгие clippy-lints.
- `xtask`: генератор release/nightly build-report (`BUILD_REPORT.json/.md`, JUnit-сводка).
- `testkit`: фикстуры контрактов, temp-root, скан platform-parity (`#[cfg]` по всем целевым ОС/арх).
- Архитектурные ratchet-тесты (`crates/app/tests/architecture.rs`): границы FFI, спавна процессов, размера файлов.

## Крейты

| Крейт | Роль |
|---|---|
| `crates/app` | Весь лаунчер: GUI (iced), состояние, действия, CLI, MCP, установщик, мост, жизненный цикл VM |
| `crates/platform` | Хостовые адаптеры: QEMU-команда, буфер обмена, окна гостя, хоткеи, IME, мониторы, метрики, preflight, DNS, raw-диски, TAP |
| `crates/core` | Контракты на диске (`manifest`, `index`, `settings`, `vm.toml`, сигнатуры), ошибки, лог-буфер, утилиты |
| `crates/engine-mgr` | Выбор релиза движка, SHA-256, распаковка `.tar.zst`, пути портативной сборки, OVMF |
| `crates/guest-bridge` | HTTP-портал гостя: буфер обмена, WebDAV-шара, DNS, host-drag/drag-in relay, файлы |
| `crates/guest-agent` | Агент внутри macOS: pasteboard, синхронизация, staged paste, монтирование шары, overlayd, DNS-прокси |
| `crates/packetbridge` | User-space Ethernet-мост между QEMU и физическим uplink (Npcap/TAP на Windows, TAP на Linux) |
| `crates/clip-tool` | X11/Wayland-помощник буфера обмена для Linux |
| `crates/vk-gpu-select` | Vulkan-layer: выбранный GPU ставится первым |
| `crates/testkit` | Тестовые фикстуры и скан соответствия платформ |
| `crates/xtask` | Генератор build-отчётов для релиза/nightly |

Вне крейтов: `docs/` (архитектура и контракты), `scripts/` (релизные
Python-хелперы: index/manifest/changelog, e2e-харнесс, ADR), `guest-agent/`
(Swift-панели `overlayd`/`wingeom`), `engines/`, `reims-ctl/`, `vms/`,
`cache/` — рабочие данные, не исходники.

## С чего читать код

1. `crates/app/src/main.rs` → `boot::run` (`boot/mod.rs`): выбор режима GUI/CLI/MCP/headless.
2. `boot/state.rs` → `ui::view`: всё состояние в `Studio` (`state/`), экран — чистая функция.
3. `actions/update.rs`: таблица маршрутизации сообщений → обработчики по доменам.
4. `vm/lifecycle.rs` → `actions/ctl/`: регистрация в `reims-ctl` и старт QEMU.
5. `bridge/` + `crates/guest-bridge` + `crates/guest-agent`: обмен с гостем.
6. `crates/platform/src/adapter.rs`: сборка командной строки QEMU.

## Платформы

- Windows 10/11 x64 (WHPX), Linux x86-64 (KVM, glibc 2.35+).
- ARM64-сборки лаунчера: beta; VM на ARM Linux через ARM-движок и `reims-ctl` (Windows ARM64 — без движка).
- Минимум: 2 ГБ RAM, аппаратная виртуализация; GPU с Vulkan 1.3 нужен только для ускорения гостя.
