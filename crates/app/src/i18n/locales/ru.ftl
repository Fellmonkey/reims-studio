# Reims Studio strings — Russian locale.
# Every key here must exist in en.ftl and vice versa (enforced by tests).
# See docs/I18N.md for how to add a language.

# --- App chrome ---

nav-exit = Выход
nav-exit-tooltip = Закрыть Reims Studio
page-setup = Настройка
page-dashboard = Виртуальная машина
page-engine = Движок
page-settings = Настройки
page-about = О программе
page-vms = Машины
vms-summary = { $count } ВМ · работает: { $running } · на диске: { $disk }
vms-summary-empty = ВМ ещё не сканировались
vms-loading = Загрузка…
vms-refresh = Обновить
vms-new-vm = Новая ВМ
vms-empty-title = ВМ пока нет
vms-empty-hint = Создайте первую ВМ, чтобы начать.
vms-create-first = Создать ВМ
vms-only-active-hint = Это пока ваша единственная ВМ. Новые машины появляются здесь после создания в мастере настройки.
vms-scan-failed-title = Не удалось сканировать папку ВМ
vms-scan-failed = Не удалось сканировать папку ВМ: { $error }
vms-active = Активная
vms-state-broken = Сломана
vms-state-missing-config = Нет конфигурации
vms-running-elsewhere = Запущена в другом месте
vms-uptime = Работает { $time }
vms-disk-line = Диск: занято { $actual }
vms-disk-line-full = Диск: занято { $actual } из { $virtual } · снимков: { $count }
vms-warning-mac = Тот же MAC-адрес, что у другой ВМ
vms-warning-port = Порт хоста { $port } также пробрасывает другая ВМ
vms-warning-installer = Установщик подключён, но installer.img отсутствует
vms-warning-name-mismatch = Имя в конфигурации не совпадает с папкой
vms-warning-engine-missing = Пакет движка не установлен
vms-warning-engine-garbage = Записанный id движка недействителен
vms-engine-catalog-hint = Движок есть в каталоге — установите его на странице «Движок»
vms-suspended-hint = Эта ВМ приостановлена. Возобновите её с панели после переключения на неё (переключение появится в следующей фазе).
vms-images = Образы
vms-settings = Настройки ВМ
vms-more = Ещё действия
vms-open-folder = Открыть папку
vms-create-snapshot = Создать снимок…
vms-active-delete-note = Активная ВМ удаляется с панели, а не здесь.
vms-active-manage = Управляйте активной ВМ с панели.
vms-img-system = Системный диск
vms-img-installer = Установщик
vms-img-boot = Загрузка (OpenCore)
vms-img-firmware = Прошивка (OVMF)
vms-img-missing = Отсутствует
vms-img-overlay = оверлей
vms-img-meta-only = Подробности недоступны — показаны только размеры файлов
vms-snapshots = Снимки
vms-prepare-installer = Подготовить установщик…
vms-delete-desc = ВМ { $name }, её диск и сохранённое состояние будут удалены безвозвратно. Это нельзя отменить.
vms-clone = Клонировать…
vms-clone-title = Клонировать { $name }
vms-clone-desc = Будет создана копия { $name } в виде оверлея на её диске. Диск исходной ВМ становится доступным только для чтения, пока существует клон, поэтому исходную ВМ следует держать выключенной. Клон получит новый MAC-адрес и порты; возможно, гостю потребуется заново войти в сервисы.
vms-clone-action = Клонировать
vms-clone-name-label = Имя новой ВМ
vms-clone-installer = Отсоедините установщик перед клонированием: ВМ с подключённым установщиком клонировать нельзя.
vms-cloned = ВМ { $name } клонирована из { $source }.
vms-storage-move-action = Перенести файлы…
vms-storage-move-title = Перенос файлов { $name }
vms-storage-move-desc = Скопирует системный диск и образ установщика ВМ в другую папку, проверит копии, переключит ВМ на новую папку и удалит старые файлы. На время переноса ВМ должна быть выключена.
vms-storage-move-current = Текущая папка: { $path }
vms-storage-move-use-default = По умолчанию
vms-storage-move-target = Файлы будут скопированы в { $path }
vms-storage-move-note = Переносятся только disk.qcow2 и installer.img. vm.toml, OpenCore, прошивка, токены и образ провижининга остаются в папке ВМ; будущие загрузки установщика пойдут в кэш installers новой папки.
vms-storage-move-start = Перенести файлы
vms-storage-move-running = Копирование файлов: { $done } из { $total }
vms-storage-move-cancel = Отменить перенос
vms-storage-move-cancelling = Отмена переноса…
vms-storage-move-cancelled = Перенос отменён; ВМ осталась в старой папке.
vms-storage-move-done = Файлы { $name } перенесены ({ $bytes }) в { $path }.
vms-storage-move-failed = Не удалось перенести файлы: { $error }
vms-storage-move-blocked-run = Выключите ВМ перед переносом файлов.
vms-storage-move-blocked-suspend = Возобновите или сбросьте сохранённое состояние перед переносом файлов.
vms-storage-move-blocked-raw = У ВМ с raw-passthrough нет дискового образа лаунчера для переноса.
settings-vm-storage-change = Сменить папку хранения…
settings-vm-storage-note = Переносит disk.qcow2 и installer.img в другую папку; конфигурация и прошивка остаются в папке ВМ.
vms-started = ВМ { $name } запущена.
vms-stopped = ВМ { $name } остановлена.
vms-deleted = ВМ { $name } удалена.
vms-installer-prepared = Установщик подготовлен для { $name }.
vms-not-found = ВМ { $name } не найдена — обновите список.
vms-already-running = ВМ { $name } уже работает.
vms-conflict = ВМ { $name } делит процесс с активной ВМ; действия запрещены.
vms-not-running = ВМ { $name } не запущена.
vms-start-broken = Не удаётся запустить { $name }: { $reason }
vms-start-needs-engine = Не удаётся запустить { $name }: пакет её движка не установлен.
vms-start-missing-files = Не удаётся запустить { $name }: отсутствует системный диск или загрузочный образ.
vms-start-blocked-installer = Не удаётся запустить { $name }: установщик подключён, но installer.img отсутствует. Используйте «Подготовить установщик…» в разделе «Образы».
action-kind-doctor = Проверка ПК
action-kind-catalog = Обновление каталога
action-kind-install = Установка движка
action-kind-vm = Создание ВМ
action-kind-launch = Запуск ВМ
action-kind-restart = Перезапуск ВМ

# --- Setup wizard frame ---

setup-title = Настройка Reims Studio
setup-subtitle = Портативная ВМ с macOS
setup-step-of = Шаг { $current } из { $total }
step-welcome = Добро пожаловать
step-doctor = Проверка ПК
step-engine = Выбор движка
step-configure = Настройка гостя
step-install = Установка macOS
rail-done = Готово
rail-in-progress = В процессе
rail-pending = Ожидает
action-back = Назад
action-run-checks = Запустить проверку
action-continue = Продолжить
action-create-vm = Создать ВМ и продолжить
action-continue-installer = Продолжить к установщику macOS
action-open-dashboard = Открыть панель
action-skip-setup = Пропустить настройку

continue-doctor-running = Проверка ПК ещё выполняется.
continue-doctor-first = Сначала запустите проверку ПК.
continue-doctor-blockers = Сначала устраните блокирующие проблемы.
continue-doctor-ack = Подтвердите предупреждения, чтобы продолжить.
continue-engine-first = Сначала загрузите и установите выбранный движок.
continue-vm-creating = Создание ВМ…
continue-guest-settings = Завершите настройки гостя, чтобы продолжить.
continue-macos-unsupported = macOS { $version } нельзя установить встроенным установщиком; новое поддерживаемое семейство — { $newest }.
continue-macos-too-new = macOS { $version } работает только на Mac с Apple Silicon и не может работать в этой Intel VM; новейшее поддерживаемое семейство — { $newest }.
continue-macos-build-online = Сборку { $version } можно установить только из автономного образа установщика; новое поддерживаемое семейство — { $newest }.
continue-installer-preparing = Подготовка установщика macOS…
continue-vm-starting = Запуск ВМ…
continue-installer-failed = Не удалось подготовить установщик. Нажмите «Повторить установщик», чтобы попробовать снова.
continue-qemu-waiting = Ожидание запуска QEMU…
continue-vm-failed = ВМ не запустилась. Нажмите «Запустить ВМ», чтобы попробовать снова.

# --- Welcome step and the language picker ---

welcome-title = Добро пожаловать в Reims Studio
welcome-greeting = Привет!
welcome-body-lead = Запускайте macOS Tahoe на Windows и Linux — без сборки чего-либо.
welcome-body-detail = Программа проверит ваш ПК, загрузит проверенный движок, подключит установщик macOS и запустит ВМ. Единственная загрузка, которая останется за вами, — сама macOS.
welcome-body-note = Ничего не загружается, пока вы не выберете движок.
language-title = Язык
language-subtitle = Выберите язык. Позже его можно изменить в настройках.
language-search-placeholder = Поиск языков…
language-system = Системный
language-follow-system = Системный язык
language-system-unsupported = Системный язык ({ $tag }) пока недоступен.
language-no-match = Языки не найдены: «{ $query }».
language-saved = Язык обновлён.
language-not-saved = Язык не сохранён: { $error }
appearance-not-saved = Внешний вид не сохранён: { $error }

# --- Floating update card ---

update-available = Доступно обновление
update-pill = Обновление v{ $version }
update-available-body = Версия { $version } уже доступна. У вас v{ $current }.
update-download = Загрузить
update-downloading = Загрузка v{ $version }
update-progress = { $done } / { $total } · { $rate }/s
update-progress-done = Загружено { $done } · { $rate }/s
update-ready = Обновление готово
update-ready-body = Версия { $version } загружена и проверена.
update-restart-install = Перезапустить для установки
update-failed = Обновление не удалось
update-retry = Повторить
update-cancel = Отмена
update-collapse = Свернуть карточку обновления
update-dismiss = Закрыть уведомление об обновлении
github-star = Поставить звезду на GitHub
github-starred = Звезда поставлена ✓
github-star-title = Нравится Reims Studio?
github-star-body = Поставьте звезду проекту на GitHub — это поможет другим его найти.
github-star-later = Позже
github-star-dismiss = Закрыть
engine-update-available = Доступно обновление движка
engine-update-available-body = Доступна более новая сборка движка { $channel } { $new }. Эта ВМ использует { $current }.
engine-update-ready-body = Сборка движка { $channel } { $new } скачана и готова к применению.
engine-update-install = Обновить движок
engine-update-apply = Применить обновление
engine-update-view = Посмотреть сборку
engine-update-dismiss = Отклонить обновление движка
engine-update-collapse = Свернуть баннер обновления движка
engine-update-expand = Развернуть баннер обновления движка
engine-update-meta = Собрана { $date } · { $size }
engine-update-running-note = ВМ запущена: сначала завершится скачивание, применение — после остановки.
engine-update-suspended-note = У этой ВМ есть сохранённое состояние: возобновите или отбросьте его перед применением нового движка.

# --- Doctor fix help modal ---

help-steps = Шаги
help-docs = Официальная документация
help-close = Закрыть

# --- Settings: appearance ---

settings-appearance-eyebrow = Предпочтения
settings-appearance-title = Внешний вид
appearance-note = Тёмная и светлая темы используют одни токены shadcn, поэтому вёрстка не «прыгает».
appearance-light = Светлая тема
appearance-dark = Тёмная тема
appearance-system = Системная тема
appearance-following = Следует за системой ({ $mode }).
appearance-current = Сейчас: { $mode }.
appearance-mode-light = Светлая
appearance-mode-dark = Тёмная
appearance-base-color = Базовый цвет
appearance-accent = Акцент: { $accent }
appearance-accent-label = Акцент
appearance-accent-none = нет
appearance-radius = Скругление углов
appearance-autoupdate = Проверять обновления автоматически
appearance-autoupdate-note = С GitHub Releases; установка перезапустит программу.
appearance-update-channel = Канал обновлений лаунчера
appearance-update-channel-note = Stable следит за опубликованными релизами; Alpha и Dev — за пререлизами на GitHub.
app-update-channel-stable = Stable
app-update-channel-alpha = Alpha
app-update-channel-dev = Dev
engine-updates-title = Обновления движка
engine-updates-note = Предлагать более новые сборки движка из выбранных каналов. Сегодня публикуется только Master; другие каналы начнут действовать, когда появятся публикации. Сняв все каналы, вы отключите предложения обновлений движка.
engine-channel-master = Master
engine-channel-development = Development
engine-channel-patched = Patched
appearance-tray = Скрывать в область уведомлений при закрытии окна
appearance-tray-note = Закрытие окна скроет его в область уведомлений (где настоящее скрытие недоступно — свернёт в панель задач); программа продолжит работать.
cfg-shell-eyebrow = Интерфейс
cfg-shell-title = Трей и автозапуск
cfg-autostart-app = Запускать при входе (скрыто)
cfg-autostart-app-note = Создаёт ярлык в Автозагрузке (Windows) или запись автозапуска (Linux), запускающую Reims Studio с --background, скрыто в трее.
cfg-autostart-app-note-no-tray = Без значка в трее или там, где недоступно настоящее скрытие, окно останется видимым вместо того, чтобы скрыться в трей.
cfg-autostart-vm = Запускать ВМ при запуске приложения
cfg-autostart-vm-note = Один раз при запуске на панели: запускает ВМ или возобновляет приостановленную.
appearance-on = Вкл
appearance-off = Выкл
appearance-saved = Внешний вид сохранён.

# --- Setup: Doctor step ---

doctor-eyebrow = Диагностика
doctor-title = Проверка ПК
doctor-meta = Реальные проверки системы
doctor-badge-complete = Проверка завершена
doctor-badge-not-run = Проверка не запущена
doctor-checking = Проверка этого ПК…
doctor-probes-hint = Проверки системы могут занять несколько секунд.
doctor-not-run-title = Проверка ещё не запускалась.
doctor-not-run-hint = Нажмите «Запустить проверку» на предыдущем шаге.
doctor-blockers =
    { $count ->
        [one] { $count } блокер
        [few] { $count } блока
        [many] { $count } блокеров
       *[other] { $count } блока
    }
doctor-warnings =
    { $count ->
        [one] { $count } предупреждение
        [few] { $count } предупреждения
        [many] { $count } предупреждений
       *[other] { $count } предупреждения
    }
doctor-passed = Пройдено: { $count }
doctor-apply-fix = Применить исправление: { $title }
doctor-how-to-fix = Как исправить
doctor-restart = Перезагрузить ПК
doctor-restart-confirm = Нажмите ещё раз для подтверждения
doctor-ack-body = Предупреждения требуют вашего подтверждения, чтобы продолжить.
doctor-ack-label = Я понимаю предупреждения
doctor-best-effort = Некоторые факты о системе получены приблизительно; блокирующие проблемы учитываются всегда.
doctor-rerun = Повторить проверку

# --- Setup: Engine step ---

engine-empty-title = Сборок движка пока нет
engine-empty-hint = Загрузите опубликованный индекс с GitHub, затем выберите сборку для этого ПК.
engine-empty-action = Загрузить с GitHub
engine-none-channel = Для этого канала сборок пока нет. Обновите список с GitHub или выберите другой канал.
engine-cancel-download = Отменить загрузку
engine-download-failed = Загрузка не удалась
engine-retry-install = Повторить установку
engine-installed = Установлен
engine-download-install = Загрузить и установить
engine-ai-summary = Краткий обзор (ИИ)
engine-no-changelog = Журнал изменений пока не опубликован.
engine-meta-line = ABI { $abi } · macOS { $range } · { $size }
kv-channel = Канал
kv-host = Хост
kv-built = Собран
kv-source-commit = Коммит исходного кода
kv-qemu-commit = Коммит QEMU
engine-history = История коммитов
engine-copy-url = Копировать URL загрузки
engine-open-release = Открыть страницу релиза
engine-select-hint = Выберите сборку, чтобы увидеть подробности.
engine-eyebrow = Выбор движка
engine-title = Выберите движок
engine-meta = Релиз на GitHub
engine-refresh = Обновить с GitHub
engine-source-remote = Источник: релиз на GitHub
engine-source-cached = Источник: локальный кэш
engine-source-none = Источник: отсутствует
action-copy = Копировать
channel-help-master = Зафиксированная ревизия вышестоящего проекта — консервативный канал по умолчанию.
channel-help-development = Новейшие ревизии вышестоящего проекта с последними исправлениями WHPX и iGPU (по запросу).
channel-help-patched = Зафиксированный вышестоящий проект плюс исправления сопровождающего из `patches/*.patch` (по запросу).

# --- Setup: Configure step ---

cfg-eyebrow = Гость
cfg-title = Настройка виртуальной машины
cfg-meta = Значения по умолчанию подойдут
cfg-system-title = Система
cfg-hardware-title = Оборудование
cfg-guest-title = Инструменты гостя и автоматизация
cfg-name = Имя
cfg-name-placeholder = имя ВМ
cfg-version-question = Какую версию macOS вы будете устанавливать?
cfg-installer-source = Источник установщика
cfg-kind-online = Через сеть
cfg-kind-offline = Без сети
cfg-kind-custom = Своё изображение
cfg-kind-existing = Существующий диск
cfg-online-note = Загружает восстановительный образ Apple (~1 ГБ). Новейшая версия macOS скачивается уже во время установки.
cfg-offline-note = Загружает ПОЛНЫЙ установщик macOS { $version } (13–20 ГБ), чтобы ВМ устанавливалась без сети. Образ остаётся в портативной папке.
cfg-custom-note = Использует уже имеющееся у вас изображение. Ничего не загружается: укажите ниже путь к DMG или необработанному образу.
cfg-existing-note = Использует образ диска, который у вас уже есть (qcow2, raw или VMDK). Он преобразуется в qcow2 в папке ВМ; ваш исходный файл не изменяется, ничего не скачивается.
cfg-existing-path = Путь к существующему диску
cfg-existing-path-placeholder = <path>/disk.qcow2
cfg-image-path = Путь к образу
cfg-image-path-placeholder = <path>/installer.dmg
cfg-storage-label = Папка хранения
cfg-storage-placeholder = По умолчанию (внутри папки данных)
cfg-storage-browse = Выбрать папку…
cfg-storage-browse-failed = Выбор папки здесь недоступен; введите путь к папке в поле вручную.
cfg-storage-note = Крупные файлы ВМ (системный диск, образ установщика и загрузки установщика) сохраняются в { $path }. Оставьте поле пустым, чтобы хранить их в папке данных.
cfg-created-title = ВМ создана. Что делать в macOS Recovery:
recovery-steps = В macOS Recovery: откройте «Дисковую утилиту», сотрите самый большой QEMU HARDDISK Media (~137 ГБ), выбрав формат APFS, закройте «Дисковую утилиту», затем выберите «Переустановить macOS» и новый Macintosh HD.
recovery-note = Заблокированная macOS Base System на 2,5 ГБ — это сам установщик, а не цель установки; диск на ~134 МБ — это OpenCore. Программа не может отформатировать диск гостя: macOS ещё не запущена.
cfg-network-title = Доступно с этого ПК и вашей сети
cfg-fwd-ssh = SSH только с этого ПК (127.0.0.1:2222)
cfg-fwd-smb = Общий доступ к файлам в вашей сети (порт 1445)
cfg-fwd-screen = Общий экран в вашей сети (порт 5900)
cfg-keymap-title = Комбинации клавиш для команды CLI key
cfg-keymap-raw = Как есть
cfg-keymap-mac = Сочетания macOS
cfg-keymap-note = «Сочетания macOS» отправляют Ctrl как Cmd в гостевую систему, поэтому key ctrl+c копирует. Сопоставление по каждому модификатору — в настройках.
cfg-network-note = Перенаправления сети применяются со следующего запуска. Служба, открытая в вашу сеть, доступна любому устройству в ней.
cfg-version-placeholder = Выберите версию macOS
cfg-version-label = Версия
cfg-version-hint = Укажите любую версию, которую может установить встроенный установщик: номер версии (26.4), маркетинговое имя (tahoe), latest или сборку для установки без сети.
cfg-version-recommend = 26.4+ рекомендуется для всех приложений Apple
cfg-version-empty = Подходящих подсказок нет — введённое значение сохраняется.
cfg-version-latest = Последняя версия
cfg-ram = ОЗУ
cfg-gib = { $n } ГиБ
cfg-ram-hint = Свободная память хоста ≈ { $free } ГиБ · рекомендуется { $rec } ГиБ
cfg-disk = Системный диск
cfg-disk-hint = Свободное место на портативном томе ≈ { $free } ГиБ · рекомендуется { $rec } ГиБ
cfg-disk-low-space = Размер больше показанного свободного места: тонкий диск растёт по мере заполнения macOS, поэтому следите за свободным местом.
cfg-vcpus = vCPU
cfg-vcpus-hint = Хост: { $logical } логических / { $physical } физических · рекомендуется { $rec }
cfg-resolution-placeholder = Выберите разрешение
cfg-resolution-label = Разрешение
cfg-resolution-recommended = { $res } (рекомендуется)
cfg-custom = Своё
cfg-native-hint = Ваш экран: { $res }; он отмечен как рекомендуемый.
cfg-default-hint = 1920x1080 — рекомендуемое значение по умолчанию.
cfg-recommended-badge = Рекомендуется

# --- Setup: Install step ---

install-eyebrow = Настройка гостя
install-title = Установка macOS
install-meta = Контрольный список
install-host-applied = Настройки хоста применены автоматически
install-host-pending = Настройки хоста ещё не применены
install-auto-body = Всё ниже выполнено автоматически:
install-badge-vm = ВМ создана
install-badge-firmware = Прошивка и диск подготовлены
install-badge-idle = Установщик не запущен
install-badge-preparing = Подготовка установщика
install-badge-attached = Установщик подключён
install-badge-failed = Установщик не удалось подготовить
install-error = Ошибка установщика: { $error }
install-kind-online = Восстановительный образ Apple подключён как installer.img.
install-kind-offline = Загруженный полный установщик подключён как installer.img.
install-kind-custom = Ваше изображение подключено как installer.img.
install-kind-existing = Ваш существующий диск импортирован как disk.qcow2.
install-qemu-running = QEMU запущен
install-qemu-failed = QEMU не запустился
install-vm-not-started = ВМ ещё не запущена
install-launch-error = Ошибка запуска: { $error }
install-running-note = Установщик macOS работает в окне виртуальной машины.
install-auto-start-note = ВМ запустится автоматически, когда установщик будет готов.
install-retry = Повторить установщик
install-start-vm = Запустить ВМ
install-offline-note = Установка без сети стартует с отключённой сетью ВМ; она восстановится после извлечения установщика.
install-clipboard-note = Чтобы включить синхронизацию буфера обмена, после загрузки macOS выполните в Terminal:
install-import-running = Импорт существующего диска
install-import-ready = Диск импортирован
install-import-progress = Импорт диска… { $pct }%
install-import-cancel = Отменить импорт
install-import-retry = Повторить импорт

# --- Doctor findings (re-rendered from code/variant/params) ---

finding-filesystem-fat = FAT32 не может вместить диск ВМ; используйте NTFS, exFAT, ext4 или APFS.
finding-filesystem-exfat = exFAT требует периодического уплотнения QCOW2 для освобождения места.
finding-filesystem-unknown = Неизвестная файловая система { $fs }; переносимость не проверена.
finding-memory-warning = Доступно только { $mib } МиБ; ниже 4096 МиБ гостю может не хватить памяти.
finding-virtualization-blocker = Включите VT-x или SVM в BIOS или UEFI.
finding-virtualization-warning = Не удалось подтвердить виртуализацию в прошивке; проверьте VT-x или SVM в BIOS или UEFI.
finding-whpx-pending-reboot = Перезагрузите ПК, чтобы активировать WHPX, прежде чем запускать ВМ.
finding-whpx-disabled = Включите Windows Hypervisor Platform в компонентах Windows, затем перезагрузите ПК.
finding-whpx-no-hypervisor = WHPX включён, но гипервизор не работает: включите VT-x или AMD-V в прошивке ПК.
finding-hyperv-hypervisor-blocker = Включите компонент Microsoft Hyper-V Hypervisor и перезагрузите ПК (dism /online /enable-feature /featurename:Microsoft-Hyper-V-Hypervisor /all).
finding-whpx-reset-warning = Эта сборка Windows не поддерживает WHvResetPartition: перезагрузка macOS перезапустит всю ВМ (холодная перезагрузка).
finding-color-depth-warning = wgpu отключён при глубине цвета ниже 24 бит.
finding-wgpu-warning = Интерфейс остаётся на tiny-skia при глубине цвета 16 бит.
finding-kernel-too-old = Linux { $version } слишком стар: до 7.2 udmabuf на больших страницах повреждён, и AMD GPU привязывается к неверным страницам гостя. Установите новое ядро.
finding-kernel-unparseable = Не удаётся разобрать версию ядра.
finding-kernel-unknown = Версия ядра неизвестна.
finding-kvm-blocker = Добавьте пользователя в группу kvm и проверьте /dev/kvm.
finding-kvm-ignore-msrs-ok = kvm.ignore_msrs=Y: неподдерживаемые обращения к MSR игнорируются, как рекомендует USB-passthrough.
finding-kvm-ignore-msrs-off = kvm.ignore_msrs = N: USB-passthrough может не сработать, когда ядро встретит MSR, который оно не обрабатывает. Включите параметр модуля kvm (запишите Y в /sys/module/kvm/parameters/ignore_msrs или закрепите options kvm ignore_msrs=Y), чтобы их игнорировать.
finding-kvm-ignore-msrs-unknown = kvm.ignore_msrs не удалось прочитать, поэтому поддержка USB-passthrough не проверена.
finding-xkbcommon-x11-ok = libxkbcommon-x11 присутствует: графический интерфейс может запуститься.
finding-xkbcommon-x11-blocker = Отсутствует libxkbcommon-x11.so.0: графический интерфейс падает при запуске до открытия окон. Установите libxkbcommon-x11-0 (в Debian/Ubuntu: sudo apt install libxkbcommon-x11-0).
finding-udmabuf-blocker = Дайте доступ на чтение и запись к /dev/udmabuf для гостей с AMD.
finding-udmabuf-group = Дайте доступ на чтение и запись к /dev/udmabuf для гостей с AMD. Он принадлежит группе { $group }.
finding-vulkan-no-loader = Загрузчик Vulkan не найден; установите среду выполнения Vulkan для драйвера вашей видеокарты.
finding-vulkan-no-vulkaninfo = vulkaninfo не установлен: список GPU проверить не удалось.
finding-vulkan-no-gpu = Vulkan GPU не найден; гостю не на чем отображать графику.
finding-vulkan-ge-13-below-13 = GPU поддерживает Vulkan { $version } — ниже 1.3, требуемого reims-vgpu; ВМ откатится на VMware SVGA. Обновите драйвер GPU (например, Intel Graphics DCH), если оборудование это поддерживает.
finding-vulkan-ge-13-unknown-version = Не удалось прочитать версию Vulkan у GPU; reims-vgpu может оказаться непригодным.
finding-vm-max-map-count-unreadable = Не удаётся прочитать /proc/sys/vm/max_map_count.
finding-vm-max-map-count-low = { $count }: на NVIDIA GPU после примерно { $uncopied } МиБ новой ВМ объёмом { $gib } ГиБ её буферы копируются — это медленнее. Поднимите до { $raise } в настройках хоста.
finding-lru-gen-min-ttl-ms-guard-on = { $value }: если ядро не может удержать в памяти страницы последних { $value } мс, оно убивает процесс — это может быть QEMU даже при свободной ОЗУ. 0 отключает этот механизм; настройка хоста применяет его.
finding-usb-warning = USB-устройствам, кроме концентраторов, нужны udev-правило вышестоящего проекта и группа kvm; настройка хоста применяет их.
finding-bridge-linux-missing = { $count } ВМ в режиме моста, но на Linux не хватает предусловий для TAP-моста: { $missing }. Режимы NAT и «выкл.» работают; примените исправление bridge-prepare или установите недостающее.
finding-audio-disabled = Аудио отключено; Safari и YouTube могут сообщать об ошибке.
finding-audio-no-output = Нет устройства вывода: ВМ работают без звука.
finding-audio-no-input = Нет устройства записи (микрофона): ВМ записывают тишину.
finding-desktop-windowed =
    { $count ->
        [one] { $count } ВМ открывает окно, но это не сессия рабочего стола: запустите её из такой сессии или сделайте безоконной.
        [few] { $count } ВМ открывают окна, но это не сессия рабочего стола: запустите их из такой сессии или сделайте безоконными.
        [many] { $count } ВМ открывают окна, но это не сессия рабочего стола: запустите их из такой сессии или сделайте безоконными.
       *[other] { $count } ВМ открывают окна, но это не сессия рабочего стола: запустите их из такой сессии или сделайте безоконными.
    }
finding-desktop-warning = Нет сессии рабочего стола; безоконные ВМ всё равно работают.
finding-gpu-fallback-layer = Одинаковые ID GPU или старый загрузчик требуют vk-gpu-select через VK_ADD_LAYER_PATH.
finding-gpu-blocked-elevation = Запускайте программу без повышения прав: загрузчик игнорирует слои под UAC.
finding-gpu-icd-none = Проверка ICD не нашла физического GPU.
finding-engine-not-ready = Пакет движка ещё не готов: { $error }
finding-guest-agent-ok = Гостевой агент сообщает актуальную версию ({ $version }).
finding-guest-agent-outdated = Гостевой агент устарел: гость сообщает { $reported }, лаунчер содержит { $expected }. Переустановите его из «Гостевых инструментов» на панели.
finding-guest-agent-legacy = Гостевой агент — устаревшая shell-сборка, а не актуальный Rust-агент этого лаунчера ({ $expected }). Переустановите его из «Гостевых инструментов» на панели.
finding-reims-util-no-answer = В комплекте, но --version не ответил.
finding-reims-util-missing = Отсутствует: установщик macOS нельзя подготовить.
finding-ambrosia-warning = Прошивка arm64 не закэширована; первый запуск arm64 ВМ скачает её.
finding-vm-suspend-ok = Пауза готова: capture-replay проверяется практическим тестом при старте ВМ и включается только там, где копирование точно.
finding-vm-suspend-engine = Этот движок не поддерживает vm-suspend; пауза с сохранением состояния на диск недоступна.
finding-vm-suspend-opted-out = Пауза отключена переменной окружения METAL2VULKAN_CAPTURE_REPLAY=0.
finding-vm-suspend-forced = METAL2VULKAN_CAPTURE_REPLAY=1 принудительно включает capture-replay без проверки; драйвер, который копирует с ошибками, может исказить текстуры.
finding-vm-suspend-gpu-unknown = GPU ещё не проверен: точность паузы решает практическая проверка движка при старте ВМ.
finding-vm-memory-warning = Память ВМ «{ $ram }» — не число; советы исходят из { $default } МиБ.
finding-clip-tool-missing-warning = Встроенный помощник буфера обмена reims-clip-tool не найден рядом с программой (и пригодный REIMS_CLIP_TOOL не задан): синхронизация буфера тогда деградирует до папки временного хранения и может не доходить до рабочего стола гостя, пока помощник не появится. Переустановите бандл, чтобы вернуть помощника.
finding-usbdk-unverified-warning = ВМ настроена на проброс USB, но проверить, установлен ли WinUSB/UsbDk, не удалось. Если устройство не подключается, установите или обновите UsbDk (или драйвер WinUSB) и повторите.
finding-monitors-unknown-warning = Обнаружена нативная сессия Wayland (WAYLAND_DISPLAY задан, а DISPLAY нет): перечисление мониторов — приближение по sysfs, поэтому размещение окна и выбор целевого монитора могут быть неточными.

# --- Doctor panel chrome ---

doctor-area-host = Хост и система
doctor-area-windows = Windows / WHPX
doctor-area-graphics = Графика
doctor-area-linux = Ядро Linux и устройства
doctor-area-audio = Аудио
doctor-area-other = Прочие проверки
doctor-panel-total = Проверок: { $total }; сгруппированы по областям — откройте раздел для подробностей.
doctor-area-all-passed =
    { $count ->
        [one] Пройдена 1 проверка.
        [few] Пройдены { $count } проверки.
        [many] Пройдены { $count } проверок.
       *[other] Пройдены { $count } проверки.
    }
doctor-area-more-passed =
    { $count ->
        [one] Пройдена ещё 1 проверка.
        [few] Пройдено ещё { $count } проверки.
        [many] Пройдено ещё { $count } проверок.
       *[other] Пройдено ещё { $count } проверки.
    }

# --- Verdict / installer badges (ui/format) ---

verdict-not-run = проверка не запускалась
verdict-ready = хост готов
verdict-blockers =
    { $count ->
        [one] у хоста 1 блокер
        [few] у хоста { $count } блокера
        [many] у хоста { $count } блокеров
       *[other] у хоста { $count } блокера
    }
verdict-ready-warnings =
    { $count ->
        [one] хост готов с 1 предупреждением
        [few] хост готов с { $count } предупреждениями
        [many] хост готов с { $count } предупреждениями
       *[other] хост готов с { $count } предупреждениями
    }
installer-badge-idle = Установщик не подготовлен
installer-badge-failed = Установщик: { $error }

# --- Telemetry meters ---

tel-meter-memory = Память
tel-meter-processor = Процессор
tel-meter-storage = Хранилище
tel-measuring = Измерение хоста…
tel-ram-rss = RSS гостя { $rss } · зарезервировано { $res } · доступно { $avail }
tel-ram-running = Зарезервировано гостю { $guest } · доступно хосту { $avail }
tel-ram-planned = Доступно { $avail } из { $total } · гостю запланировано { $res }
tel-cpu-guest = Гость: { $pct }% ядра · загрузка хоста { $load }% на { $n } логических CPU
tel-cpu-running = { $vcpus } vCPU гостя · загрузка { $load }% на { $n } логических CPU
tel-cpu-planned = { $n } логических CPU · гостю запланировано { $vcpus } vCPU
tel-storage-caption = Диск гостя { $guest } · свободно { $free } на { $mount }
seg-vm-rss = RSS ВМ
seg-guest = Гость
seg-system = Система
seg-free = Свободно
seg-vm = ВМ
seg-busy = Занято
seg-idle = Простаивает
seg-vm-disk = Диск ВМ
seg-other = Прочее
tel-eyebrow = Ресурсы
tel-title = Хост и гость
tel-meta = Текущие значения

# --- Dashboard ---

dash-state-failed = ошибка: { $error }
dash-state-running = работает
dash-state-suspended = приостановлена
dash-state-stopped = остановлена
dash-uptime-line = Работает уже { $time }
dash-uptime-s = { $s } с
dash-uptime-m = { $m } мин { $s } с
dash-uptime-h = { $h } ч { $m } мин
dash-unknown = неизвестно
snap-age-just-now = только что
snap-age-min =
    { $n ->
        [one] { $n } минуту назад
        [few] { $n } минуты назад
        [many] { $n } минут назад
       *[other] { $n } минуты назад
    }
snap-age-hours = { $n } ч назад
snap-age-yesterday = вчера
snap-age-days = { $n } дн назад
snap-age-months = { $n } мес назад
snap-age-years = { $n } г назад
dash-engine-recorded = { $id } (записан для этой ВМ)
dash-engine-none = Движок не выбран — откройте страницу движков.
dash-engine-channel = { $id }
kv-engine = Движок
dash-kv-display = Дисплей
dash-kv-suspend = Пауза / возобновление
dash-suspend-supported = поддерживается
dash-suspend-needs = нужен движок с vm-suspend
dash-suspend-supported-engine = поддерживается этой сборкой движка
dash-suspend-needs-engine = нужен движок с поддержкой vm-suspend (страница движков)
dash-machine-eyebrow = Машина
dash-machine-title = Гость macOS
dash-installer-callout-title = Подключён установщик macOS
dash-installer-callout-body = Эта ВМ загрузит установщик macOS (Recovery), а не установленную систему. Извлеките установщик, чтобы запустить ваш Mac.
dash-eject-installer = Извлечь установщик
dash-suspended-title = ВМ приостановлена
dash-suspended-body = Сохранено { $when } · { $size } · { $ram } МиБ ОЗУ · { $vcpus } vCPU · { $res }. Возобновите, чтобы продолжить, или отбросьте сохранённое состояние.
dash-saved-line = Сохранено { $when } · { $size } · возобновите, чтобы продолжить с этого места
dash-start-hint = Запустите ВМ, чтобы увидеть её живой экран.
dash-bridge-healthy = Мост исправен
dash-bridge-unreachable = Мост недоступен
act-start-vm = Запустить ВМ
act-stop-vm = Остановить ВМ
act-suspend-vm = Приостановить ВМ
act-resume-vm = Возобновить ВМ
act-restart-vm = Перезапустить ВМ
act-fullscreen-vm = ВМ во весь экран
act-fullscreen-hotkey-unavailable = Не удалось зарегистрировать горячую клавишу полноэкранного режима (она может быть уже занята).
act-force-stop-vm = Принудительно остановить ВМ
act-delete-vm = Удалить ВМ
dash-stop = Остановить
dash-tip-snapshot = Снимок (ВМ должна быть остановлена)
dash-suspend = Приостановить
dash-tip-discard = Отбросить состояние паузы
dash-tip-qmp = Обновить статус QMP
dash-tip-restart = Перезапустить ВМ
dash-tip-force-stop = Принудительно остановить ВМ (питание выключится сразу)
dash-tip-prepare-installer = Подготовить установщик macOS
dash-boot-installer-title = Загрузить установщик вместо вашего Mac?
dash-boot-installer-desc = Установщик всё ещё подключён, а диск уже занимает { $usage }. Запуск сейчас загрузит установщик macOS (Recovery), а не установленную систему.
dash-not-now = Не сейчас
dash-boot-installer-action = Загрузить установщик
dash-already-in-use = уже занято
dash-restore-title = Восстановить снимок { $name }?
dash-restore-desc = Текущее состояние диска будет заменено этим снимком. Изменения с момента его создания будут потеряны. Отменить нельзя.
dash-restore-action = Восстановить диск
dash-delete-title = Удалить снимок { $name }?
dash-delete-desc = Эта точка восстановления будет удалена навсегда. Живой диск не изменится.
dash-delete-action = Удалить снимок
dash-create-title = Сделать снимок { $name }?
dash-create-desc = Текущее состояние диска сохраняется как точка восстановления. Рабочий диск не изменится.
dash-create-action = Сделать снимок
dash-delete-vm = Удалить ВМ…
dash-keep-files = Сохранить файлы диска
dash-delete-vm-title = Удалить эту ВМ?
dash-delete-vm-desc = ВМ, её диск и сохранённое состояние будут удалены безвозвратно. Это нельзя отменить.
dash-delete-vm-desc-keep = Регистрация ВМ и сохранённое состояние будут удалены, но файлы диска останутся на месте. Это нельзя отменить.
dash-delete-vm-action = Удалить ВМ
dash-force-stop-title = Принудительно остановить эту ВМ?
dash-force-stop-desc = ВМ выключится немедленно, без корректного завершения. Несохранённая работа гостя будет потеряна.
dash-force-stop-action = Принудительно остановить
dash-snap-eyebrow = Снимки
dash-snap-title = Точки восстановления
dash-snap-intro = Восстановление заменяет текущее состояние диска. Снимки покрывают только disk.qcow2.
dash-snap-not-loaded = Снимки не загружены
dash-snap-not-loaded-hint = Обновите список, чтобы увидеть точки восстановления этой ВМ.
dash-refresh-list = Обновить список
dash-snap-list-failed = Не удалось получить список снимков
dash-snap-summary =
    Занято { $used } из { $total } · { $count ->
        [one] { $count } снимок
        [few] { $count } снимка
        [many] { $count } снимков
       *[other] { $count } снимка
    } · порядок цепочки — по созданию (#1 самый старый)
dash-snap-none = Снимков пока нет.
snap-col-name = Имя
snap-col-created = Создан
snap-col-age = Возраст
snap-col-vm-state = Состояние ВМ
snap-col-actions = Действия
dash-snap-caption = Внутренние qcow2-снимки имеют общие кластеры с живым диском.
dash-snap-latest = Последний
dash-snap-with-state = с состоянием ВМ · { $size }
dash-snap-disk-only = только диск
dash-restore = Восстановить
dash-delete = Удалить
dash-snap-compact-hint = Удалите снимки выше, чтобы уплотнить диск.
dash-snap-name-ph = необязательное имя (по умолчанию — авто)
dash-snap-take = Создать снимок
dash-snap-compact = Уплотнить диск
dash-resize-disk = Изменить размер диска
dash-resize-title = Изменить размер диска
dash-resize-current = Текущий размер: { $size }
dash-resize-new-size = Новый размер
dash-resize-warning = Увеличение размера нельзя отменить уменьшением. Сделайте снимок перед изменением размера.
dash-resize-confirm = Изменить размер диска
dash-resize-pending = APFS ещё не расширен: { $before } -> { $after }. Расширьте его в Terminal гостя, затем отметьте как готово.
dash-resize-copy-cmd = Копировать команду расширения
dash-resize-mark-done = Отметить как расширенный
dash-resize-preview = { $current } -> { $new } (+{ $delta })
dash-net-title = Сеть
dash-net-none = Перенаправленных портов нет.
dash-fwd-file-sharing = Общий доступ к файлам
dash-fwd-custom-net = Своё (ваша сеть)
dash-fwd-custom-pc = Своё (этот ПК)
dash-fwd-line = { $label }: { $addr } → гость:{ $port }
dash-scope-pc = Только этот ПК
dash-scope-net = Ваша сеть
dash-remove = Убрать
dash-add-ssh = Добавить SSH
dash-add-file-sharing = Добавить общий доступ к файлам
dash-add-screen-sharing = Добавить общий экран
dash-host-port = Порт хоста
dash-guest-port = Порт гостя
dash-every-interface = Все интерфейсы
dash-add-forward = Добавить перенаправление
dash-net-note = Изменения применяются со следующего запуска. Перенаправления на всех интерфейсах доступны любому устройству в вашей сети.
dash-net-firewall-note = Брандмауэр может попросить разрешить QEMU в частных сетях для этих перенаправлений. Разрешайте только частные сети — перенаправление не нужно, чтобы этот хост достиг гостя, и запрос не появится, пока в этом разделе нет перенаправлений на все интерфейсы.
dash-net-mode-nat = Сеть: NAT (пользовательская сеть)
dash-net-mode-bridge = Сеть: мост через { $uplink }
dash-net-mode-off = Сеть: выключена (только служебный канал)
net-mode-title = Режим сети
net-mode-nat = NAT
net-mode-bridge = Мост
net-mode-off = Выкл
net-mode-bridge-note = Гость подключается к сети этого компьютера через выбранный адаптер и получает собственный адрес в вашей локальной сети.
net-mode-off-note = У гостя нет сети: он не может выйти в сеть этого компьютера или интернет. Буфер обмена и файловые инструменты по-прежнему работают через служебный канал.
net-uplink-label = Адаптер-uplink
net-uplink-pick = Выберите адаптер-uplink…
net-uplink-required = Сначала выберите проводной адаптер-uplink — без него режим моста не запустится.
net-uplink-none = Адаптеры ещё не перечислены. Запустите проверки хоста (Doctor), чтобы перечислить сетевые адаптеры этого компьютера.
net-capture-missing = Для режима моста нужен драйвер захвата (TAP-Windows или Npcap), чтобы захватывать кадры с физического адаптера, а он не установлен. Установите драйвер TAP-Windows и снова запустите проверки хоста (Doctor).
net-bridge-linux-missing = На Linux не хватает предусловий для TAP-моста: { $missing }. Установите iproute2 и загрузите модуль tun, если они названы, или примените в Doctor исправление bridge-prepare, чтобы создать мост reimsbr0. Режимы NAT и «выкл.» работают.
net-wireless-unsupported = Wi-Fi uplink пока не поддерживается
net-forwards-nat-only = Перенаправление портов работает только в режиме NAT, поэтому в этом режиме оно отключено.
net-bridge-stats = Трафик моста: отправлено { $sent } · получено { $received } · отброшено { $dropped }
net-tap-stats = Трафик TAP: отправлено { $sent } байт · получено { $received } байт · отброшено { $dropped }
act-vm-network-saved = Режим сети сохранён — применится на следующем старте.
act-vm-network-saved-log = Режим сети сохранён в vm.toml.
act-vm-network-not-saved = Не удалось сохранить режим сети: { $error }
dash-dns-title = DNS хоста для гостя
dash-dns-mode-off = Выкл
dash-dns-mode-system = Системный
dash-dns-mode-doh = DoH
dash-dns-badge-active = DNS активен
dash-dns-badge-stale = DNS устарел
dash-dns-badge-pending = DNS ожидает
dash-dns-badge-off = DNS выключен
dash-dns-badge-still-active = DNS ещё активен
dash-dns-stale-hint = Прокси DNS в госте работает, но его исполняемый файл или конфиг старше текущей применённой версии — примените его в госте заново.
dash-dns-still-active-hint = DNS хоста здесь выключен, но прокси в госте всё ещё работает — выполните команду отключения в госте, чтобы остановить его.
dash-dns-pending-hint = DNS хоста включён, но прокси в госте ещё не сообщил об активности — примените его в госте, если ещё не применяли.
dash-dns-off-hint = Имена в госте разрешает сам гость; хост ничего не спрашивает.
dash-dns-endpoint = DoH-эндпоинт
dash-dns-preset-cloudflare = Cloudflare
dash-dns-preset-google = Google
dash-dns-preset-alidns = AliDNS
dash-dns-preset-custom = Свой
dash-dns-save-endpoint = Сохранить эндпоинт
dash-dns-test = Проверить резолв
dash-dns-copy-apply = Копировать команду apply
dash-dns-copy-disable = Копировать команду disable
dash-dns-saved = Настройки DNS сохранены
dash-dns-saved-log = Конфиг DNS хоста сохранён в vm.toml.
dash-dns-not-saved = Не удалось сохранить настройки DNS: { $error }
dash-dns-endpoint-invalid = Эндпоинт DNS не сохранён: { $error }
dash-dns-test-failed = Тестовый DNS-запрос не удался: { $error }
dash-bridge-running = Мост работает
dash-bridge-starts = Запускается с ВМ
dash-clip-active = Синхронизация буфера активна
dash-ime-active = Мост IME активен
dash-ime-active-hint = Текст Windows IME идёт напрямую гостю.
dash-ime-needs-agent = Мост IME включён, но гостевой агент ещё не подключён
dash-ime-hint = Печатаете по-японски или по-русски с IME? Включите мост IME в настройках (Дисплей).
dash-clip-active-hint = Копируйте на любой стороне — появится на другой.
dash-clip-needs-setup = Буферу нужна однократная настройка в госте
dash-clip-setup-hint = Выполните команду ниже один раз в Terminal гостя. После этого копирование и вставка будут синхронизироваться в обе стороны автоматически.
dash-clip-stopped-hint = Синхронизация буфера начинается с ВМ; команда однократной настройки гостя — ниже.
dash-clip-off = Буфер обмена выключен
dash-agent-outdated = Гостевой агент устарел: гость сообщает { $reported }, лаунчер содержит { $expected }
dash-agent-legacy = Гостевой агент — устаревшая shell-сборка
dash-agent-reinstall = Переустановить гостевой агент
dash-clip-summary = Буфер обмена: { $detail }
dash-tools-intro = Синхронизация буфера и передача файлов по приватной сети гостя.
dash-tools-clipboard = Буфер обмена
dash-copy-command = Копировать команду
dash-guest-network = Сеть гостя
dash-kv-frontmost = Активное приложение
dash-kv-guest-windows = Окна гостя
dash-tools-share-title = Общая папка
dash-kv-on-this-pc = На этом ПК
dash-share-mount-note = В macOS монтируется в ~/ReimsShare.
dash-kv-incoming = Входящие
dash-share-incoming-note = В macOS они появляются в ~/ReimsShare/incoming.
dash-open-share = Открыть общую папку
dash-open-incoming = Открыть папку входящих
dash-send-to-guest = Отправить в приложение гостя на переднем плане
dash-send-to-guest-picker = Выбрать файлы для отправки
dash-kv-guest-url = URL гостя
dash-bridge-portal-note = Портал моста внутри macOS (буфер обмена и файлы).
dash-kv-dav = Адрес WebDAV в macOS
dash-dav-note = Адрес общей папки внутри macOS; гостевой агент монтирует его автоматически.
dash-tools-eyebrow = Гостевые инструменты
dash-tools-title = Файлы и буфер обмена
dash-insp-no-vm-toml = vm.toml не найден
dash-insp-cpu = { $l } логических / { $p } физических
dash-insp-not-sampled = ещё не замерено
dash-insp-qmp-no-reply = ещё нет ответа
dash-insp-qmp-not-queried = ещё не запрашивался
act-yes = да
act-no = нет
dash-kv-graphics = Графика
dash-kv-disk = Диск
dash-kv-cpu = CPU
dash-kv-qmp = QMP
dash-kv-suspended = Приостановлена
dash-insp-eyebrow = Инспектор
dash-insp-title = Детали сессии
dash-log-hide = Скрыть журнал программы
dash-log-show = Показать журнал программы
dash-log-empty = Записей пока нет.
dash-log-pause = Пауза
dash-log-resume = Продолжить
dash-log-latest = Последняя
dash-log-title = Журнал программы
dash-log-tab-app = Приложение
dash-log-tab-qemu = QEMU
dash-log-tab-serial = Serial
dash-log-search-placeholder = Поиск по журналу…
dash-log-errors-only = Только ошибки
dash-log-matches =
    { $count ->
        [one] { $count } совпадение
        [few] { $count } совпадения
        [many] { $count } совпадений
       *[other] { $count } совпадения
    }
dash-log-match-prev = Предыдущее совпадение
dash-log-match-next = Следующее совпадение
dash-log-copy-visible = Копировать видимое
dash-log-copy-all = Копировать всё
dash-log-refresh = Обновить
dash-log-export = Экспорт диагностики
dash-log-empty-app = Записей пока нет.
dash-log-empty-qemu = Журнала QEMU пока нет.
dash-log-empty-serial = Последовательного журнала пока нет.
dash-log-truncated = Журнал обрезан — старые строки отброшены.
dash-log-showing-last = Показаны последние { $shown } из { $total } строк.
dash-log-vm-launch = Запуск ВМ
dash-log-unseen =
    { $count ->
        [one] { $count } непросмотренная ошибка
        [few] { $count } непросмотренные ошибки
        [many] { $count } непросмотренных ошибок
       *[other] { $count } непросмотренные ошибки
    }
dash-log-large-copy-title = Копировать большой журнал?
dash-log-large-copy-body =
    { $count ->
        [one] Этот текст журнала большой (1 строка). Копирование поместит весь текст в буфер обмена.
        [few] Этот текст журнала большой ({ $count } строки). Копирование поместит весь текст в буфер обмена.
        [many] Этот текст журнала большой ({ $count } строк). Копирование поместит весь текст в буфер обмена.
       *[other] Этот текст журнала большой ({ $count } строки). Копирование поместит весь текст в буфер обмена.
    }
dash-log-large-copy-anyway = Копировать всё равно
dash-log-resize-hint = Тяните, чтобы изменить высоту; двойной щелчок — высота по умолчанию.
diag-export-title = Пакет диагностики экспортирован
diag-export-running = Экспорт диагностики…
diag-export-host = Проверки хоста (Doctor)
diag-export-log = Находки в логах
diag-export-files = Включённые файлы
diag-export-summary = Сводка
diag-export-checklist = Перед отправкой
diag-export-check-attach = Приложите экспортированный .zip-архив как есть.
diag-export-check-steps = Опишите шаги, которые воспроизводят проблему.
diag-export-check-vmjson = Файл vm.json внутри архива уже очищен от секретов.
diag-export-check-secrets = Не прикладывайте settings.toml и токены отдельно.
diagfinding-gpu-device-lost-title = Потеряно графическое устройство
diagfinding-gpu-device-lost-desc = Графическое устройство сообщило об ошибке device-lost и перестало отвечать. Перезапуск виртуальной машины часто устраняет единичную потерю устройства.
diagfinding-gpu-vulkan-floor-title = Нет подходящего графического устройства
diagfinding-gpu-vulkan-floor-desc = Ни один физический GPU или драйвер не соответствовал минимальным требованиям Vulkan, поэтому дисплей не мог правильно запуститься.
diagfinding-whpx-unavailable-title = Аппаратное ускорение недоступно
diagfinding-whpx-unavailable-desc = Windows сообщила, что гипервизор WHPX недоступен, поэтому аппаратное ускорение виртуализации использовать нельзя.
diagfinding-qmp-closed-title = Закрыт канал управления
diagfinding-qmp-closed-desc = Канал управления QMP был закрыт во время работы виртуальной машины, что может прерывать операции запуска, остановки или предпросмотра.
diagfinding-host-memory-limit-title = Достигнут лимит памяти хоста
diagfinding-host-memory-limit-desc = Аллокация была отклонена за пределами лимита памяти хоста виртуальной машины, который зависит от RAM гостя. Увеличение RAM виртуальной машины повышает лимит.
diagfinding-low-memory-hint-title = Недостаток памяти в логах
diagfinding-low-memory-hint-desc = В логах упоминаются нехватка памяти или сбои выделения памяти. Может помочь закрытие ресурсоёмких приложений на хосте или увеличение RAM виртуальной машины.
diag-export-copy-summary = Копировать сводку
diag-export-copy-path = Копировать путь архива
diag-export-show-folder = Показать папку отчётов
diag-export-no-log-findings = Известных сигнатур в логах не найдено.
diag-export-host-ok = Проверки хоста в порядке — нет блокирующих проблем и предупреждений.
dash-preview-waiting = Ожидание первого живого кадра…
dash-preview-stopped-tip = ВМ остановлена
dash-preview-no-frame = Живого кадра пока нет
dash-preview-error = Предварительный просмотр недоступен: { $error }
dash-preview-live = Живой предварительный просмотр · снимок экрана QMP
dash-preview-last = Последний кадр · сохраняется при остановленной ВМ
dash-preview-starts = Последний кадр · запускается с ВМ
dash-preview-title = Предварительный просмотр

# --- Catalog line ---

catalog-line = { $id } · { $size } · macOS { $range }
engine-built-label = { $name } от { $date }
cfg-image-browse = Выбрать…
cfg-fwd-ssh-tip = Безопасно: доступ только с этого ПК (127.0.0.1), в сеть ничего не открывается. SSH в гостя с хоста.
cfg-fwd-smb-tip = Даёт другим устройствам в вашей сети доступ к общей папке ReimsShare (обмен файлами).
cfg-fwd-screen-tip = Позволяет другим устройствам в вашей сети смотреть экран гостя и управлять им (Screen Sharing).
doctor-engine-after-choice = Пакет движка: проверим ещё раз после выбора движка на следующем шаге — на свежей установке чинить пока нечего.
month-1 = янв
month-2 = фев
month-3 = мар
month-4 = апр
month-5 = май
month-6 = июн
month-7 = июл
month-8 = авг
month-9 = сен
month-10 = окт
month-11 = ноя
month-12 = дек

# --- Host fixes (localized at display by code/variant/params) ---

fix-whpx-title = Windows Hypervisor Platform
fix-whpx-done = Уже включено. ВМ работают на WHPX.
fix-whpx-pending = Windows запросит права администратора; после включения перезагрузитесь.
fix-tap-windows-title = Драйвер пакетов TAP-Windows
fix-tap-windows-done = Драйвер захвата уже установлен. Мостовой сетевой режим может захватывать кадры.
fix-tap-windows-pending = Устанавливает драйвер TAP-Windows тихо (подготовка драйвера, создание адаптера и объединение с физическим адаптером; права администратора запрашиваются один раз); без визарда установщика.
help-tap-windows-title = Установить драйвер пакетов TAP-Windows
help-tap-windows-description = Мостовой сетевой режим захватывает кадры с физического адаптера через драйвер пакетов (Npcap или TAP-Windows). Без него ВМ в мостовом режиме откажутся запускаться (режимы NAT и отключённой сети не затрагиваются). Исправление устанавливает драйвер TAP-Windows тихо, из копии, входящей в поставку лаунчера, и само объединяет адаптер с физическим в сетевой мост (не позднее первого запуска в режиме моста — один запрос администратора).
help-tap-windows-step-1 = Нажмите «Установить TAP-Windows» (в Doctor или в разделе моста мастера) и подтвердите запрос Windows на повышение прав.
help-tap-windows-step-2 = Когда установка завершится, снова запустите проверки. ВМ в режиме моста на TAP-адаптере затем выходят в LAN напрямую на скорости провода — замерено ≈4× быстрее загрузки установщика, чем через NAT.
help-tap-windows-doc-1 = Исходники TAP-Windows (OpenVPN)
net-tap-install = Установить TAP-Windows
net-tap-speed-note = Прямой TAP: замерено ≈4× быстрее скачивание установщика macOS, чем через NAT на эталонном хосте (~210 МБ/мин против ~50 МБ/мин по росту диска при копировании пейлоада).
fix-hyperv-hypervisor-title = Microsoft Hyper-V Hypervisor
fix-hyperv-hypervisor-done = Уже включено. У WHPX есть свой гипервизор.
fix-hyperv-hypervisor-pending = Windows запросит права администратора; после включения перезагрузитесь.
fix-udmabuf-title = Загрузить udmabuf
fix-udmabuf-detail = Память гостя достигает GPU через /dev/udmabuf; без него гость может падать на 4K.
fix-kvm-title = Добавить этого пользователя в kvm
fix-kvm-detail = Войдите снова после этого изменения для доступа к /dev/kvm.
fix-kvm-ignore-msrs-title = Включить kvm.ignore_msrs
fix-kvm-ignore-msrs-detail = kvm.ignore_msrs выключен: USB-passthrough может не сработать, когда ядро встретит MSR, который оно не обрабатывает. Исправление записывает Y в параметр модуля и закрепляет options kvm ignore_msrs=Y в modprobe.d.
fix-vm-max-map-count-title = Поднять vm.max_map_count
fix-vm-max-map-count-detail = Сейчас { $current }, нужно минимум { $want }: на NVIDIA GPU иначе буферы гостя копируются.
fix-lru-gen-min-ttl-ms-title = Отключить защиту MGLRU от thrashing
fix-lru-gen-min-ttl-ms-detail = min_ttl_ms = { $value }: ядро может убить QEMU при свободной ОЗУ. 0 отключает механизм.
fix-usb-title = Правило USB passthrough
fix-usb-detail = Позволяет QEMU открывать USB-устройства хоста без root; применяется после перелогина или переподключения.
fix-raw-disks-title = Правило доступа к сырым дискам
fix-raw-disks-detail = Позволяет QEMU открывать сырые диски без root: добавляет вашу учётную запись в группу disk и устанавливает udev-правило для дисковых устройств. После применения войдите заново.
fix-bridge-prepare-title = Создать мост reimsbr0
fix-bridge-prepare-detail = Создаёт пустой kernel-мост reimsbr0, к которому ВМ в режиме моста на Linux подключают своё TAP-устройство. При первом запуске ВМ сама присоединяет выбранный uplink к этому мосту. Нужен iproute2 (команда ip).
fix-restart-title = Перезагрузить ПК
fix-restart-detail = Перезагрузите ПК, чтобы новые настройки хоста вступили в силу.

# --- Toast finish ---

toast-done = { $label } — готово
toast-failed = { $label } — не удалось
toast-action-review = Просмотреть
toast-action-reinstall = Переустановить
toast-dismiss = Закрыть уведомление
act-completed-in = Выполнено за { $ms } мс

# --- Tray ---

tray-open = Открыть Reims Studio
tray-quit = Выйти
tray-state-running = Выполняется
tray-state-stopped = Остановлена
tray-state-suspended = Приостановлена
tray-state-busy = Занята
tray-screenshot = Скриншот

# --- Fix-help modal entries ---

help-generic-title = Как исправить эту проблему
help-generic-description = Эту проверку нужно исправлять вне программы. Следуйте описанию у самой проблемы.
help-generic-step-1 = Внимательно прочитайте текст проблемы выше.
help-generic-step-2 = Примените рекомендованное изменение на хосте.
help-generic-step-3 = Нажмите «Повторить проверку» в Doctor, чтобы проверить результат.
help-generic-doc-1 = Скрипты установщика вышестоящего проекта
help-virtualization-title = Включить аппаратную виртуализацию
help-virtualization-description = VT-x (Intel) или AMD-V/SVM должны быть включены в прошивке ПК. Reims Studio не может изменить настройки прошивки за вас.
help-virtualization-step-1 = Сохраните работу, затем перезагрузите ПК.
help-virtualization-step-2 = Войдите в настройку прошивки клавишей Del, F2, F10 или Esc на первом экране загрузки.
help-virtualization-step-3 = Найдите Advanced / CPU Configuration / Northbridge и включите Intel Virtualization Technology (VT-x) или AMD-V / SVM.
help-virtualization-step-4 = Сохраните и выйдите. Дайте ПК загрузиться обычно.
help-virtualization-step-5 = Снова откройте Reims Studio и нажмите «Повторить проверку» в Doctor.
help-virtualization-doc-1 = Microsoft: включение виртуализации
help-virtualization-doc-2 = Intel: статья о поддержке VT-x
help-virtualization-doc-3 = AMD: AMD-V
help-whpx-title = Включить Windows Hypervisor Platform
help-whpx-description = WHPX — компонент Windows для запуска ВМ QEMU. Программа может включить его, но Windows запросит права администратора и потребуется перезагрузка.
help-whpx-step-1 = Нажмите «Применить исправление» у этой проблемы.
help-whpx-step-2 = Подтвердите запрос администратора Windows (UAC). Reims Studio никогда не повышает права молча.
help-whpx-step-3 = Когда программа предложит перезагрузить ПК, нажмите дважды для подтверждения или перезагрузите Windows сами.
help-whpx-step-4 = После перезагрузки откройте Reims Studio и нажмите «Повторить проверку».
help-whpx-doc-1 = Microsoft: обзор WHPX API
help-whpx-doc-2 = Microsoft: включение Hyper-V
help-whpx-doc-3 = install.ps1 вышестоящего проекта (справочно)
help-hyperv-hypervisor-title = Включить Microsoft Hyper-V Hypervisor
help-hyperv-hypervisor-description = WHPX работает на самом гипервизоре Microsoft Hyper-V Hypervisor, поэтому одного Windows Hypervisor Platform недостаточно. Программа может включить оба компонента, но Windows запросит права администратора и потребуется перезагрузка.
help-hyperv-hypervisor-step-1 = Нажмите «Применить исправление» у этой проблемы.
help-hyperv-hypervisor-step-2 = Подтвердите запрос администратора Windows (UAC). Reims Studio никогда не повышает права молча.
help-hyperv-hypervisor-step-3 = Когда программа предложит перезагрузить ПК, нажмите дважды для подтверждения или перезагрузите Windows сами.
help-hyperv-hypervisor-step-4 = После перезагрузки откройте Reims Studio и нажмите «Повторить проверку».
help-hyperv-hypervisor-doc-1 = Microsoft: обзор WHPX API
help-hyperv-hypervisor-doc-2 = Microsoft: включение Hyper-V
help-vulkan-title = Установить драйвер GPU с поддержкой Vulkan
help-vulkan-description = Гость отрисовывается через драйвер Vulkan вашего GPU. Без него ВМ нечем отображать графику.
help-vulkan-step-1 = Установите новейший драйвер NVIDIA, AMD или Intel для вашего GPU.
help-vulkan-step-2 = Перезагрузитесь, если установщик попросит.
help-vulkan-step-3 = По желанию: установите Vulkan SDK ради vulkaninfo — с ним Doctor сможет перечислить ваши GPU.
help-vulkan-step-4 = Нажмите «Повторить проверку» в Doctor. Отсутствие одного только vulkaninfo больше не ошибка.
help-vulkan-doc-1 = Khronos: Vulkan SDK
help-vulkan-doc-2 = База данных оборудования Vulkan
help-vulkan-doc-3 = install-ctl.sh вышестоящего проекта (справочно)
help-udmabuf-title = Загрузить модуль ядра udmabuf
help-udmabuf-description = Память гостя попадает в GPU через /dev/udmabuf. Без него гость может падать при разрешении 4K.
help-udmabuf-step-1 = Нажмите «Применить исправление» под этой находкой.
help-udmabuf-step-2 = Если /dev/udmabuf так и не появился, перезагрузите ПК и нажмите «Повторить проверку».
help-kvm-title = Получить доступ к /dev/kvm
help-kvm-description = Группа kvm даёт доступ к устройству аппаратной виртуализации. Без неё ВМ не запускается или работает очень медленно.
help-kvm-step-1 = Нажмите «Применить исправление», чтобы добавить пользователя в группу kvm.
help-kvm-step-2 = Выйдите из системы и войдите снова (или перезагрузитесь), затем нажмите «Повторить проверку».
help-vm-max-map-count-title = Увеличить vm.max_map_count
help-vm-max-map-count-description = Отображениям памяти гостя нужен больший map count, особенно на GPU NVIDIA.
help-vm-max-map-count-step-1 = Нажмите «Применить исправление»: значение поднимется сейчас и сохранится в /etc/sysctl.d до следующей загрузки.
help-vm-max-map-count-step-2 = Нажмите «Повторить проверку» в Doctor, чтобы убедиться в новом значении.
help-lru-gen-min-ttl-ms-title = Отключить защиту MGLRU от thrashing
help-lru-gen-min-ttl-ms-description = Ненулевой min_ttl_ms позволяет ядру забирать память у QEMU даже при свободной RAM, что может убить ВМ.
help-lru-gen-min-ttl-ms-step-1 = Нажмите «Применить исправление», чтобы выставить 0 и закрепить это через tmpfiles.
help-lru-gen-min-ttl-ms-step-2 = Нажмите «Повторить проверку» в Doctor, чтобы проверить изменение.
help-kvm-ignore-msrs-title = Включить kvm.ignore_msrs
help-kvm-ignore-msrs-description = При выключенном kvm.ignore_msrs ядро отклоняет обращения к MSR, которые не обрабатывает, что может сломать USB-passthrough.
help-kvm-ignore-msrs-step-1 = Нажмите «Применить исправление», чтобы записать Y в /sys/module/kvm/parameters/ignore_msrs и закрепить options kvm ignore_msrs=Y в /etc/modprobe.d/reims-studio-kvm-ignore-msrs.conf.
help-kvm-ignore-msrs-step-2 = Нажмите «Повторить проверку» в Doctor, чтобы проверить изменение.
help-usb-title = Настройте проброс USB на хосте
help-usb-description = В Linux правило udev позволяет QEMU открывать USB-устройства хоста без root. В Windows установите UsbDk или привяжите устройство к драйверу WinUSB (например, через Zadig); без этого QEMU не сможет открыть устройство.
help-usb-step-1 = В Linux нажмите «Применить исправление», чтобы записать правило udev и перезагрузить udev. В Windows установите UsbDk или привяжите устройство к WinUSB через Zadig.
help-usb-step-2 = Переподключите устройство или войдите заново, затем нажмите «Повторить проверку».
help-raw-disks-title = Открыть сырые диски для проброса в Linux
help-raw-disks-description = QEMU нужен доступ на чтение и запись к устройству сырого диска. В Linux такой доступ дают группа disk и udev-правило; без них устройство закрыто, и ни один сырой диск предложить нельзя.
help-raw-disks-step-1 = Нажмите «Применить исправление»: ваша учётная запись будет добавлена в группу disk, а udev-правило для дисковых устройств — установлено и перезагружено.
help-raw-disks-step-2 = Войдите заново (или перезагрузите компьютер), затем нажмите «Повторить проверку» в Doctor.
help-bridge-prepare-title = Подготовить мост-сеть на Linux
help-bridge-prepare-description = В режиме моста на Linux сетевая карта гостя подключается к TAP-устройству на host-мосте, поэтому хосту нужны iproute2, /dev/net/tun и интерфейс моста. Без них ВМ с мостом не запустится (NAT и «выкл.» работают).
help-bridge-prepare-step-1 = Нажмите «Применить исправление»: пустой мост reimsbr0 будет создан и поднят (один запрос повышения прав).
help-bridge-prepare-step-2 = Затем запустите ВМ с мостом: её TAP-устройство и выбранный uplink сами присоединятся к reimsbr0 при первом запуске.
help-restart-title = Перезагрузить ПК
help-restart-description = Некоторые изменения хоста вступают в силу только после перезагрузки.
help-restart-step-1 = Сохраните работу и закройте открытые программы.
help-restart-step-2 = Нажмите «Перезагрузить ПК» (дважды для подтверждения), затем снова откройте Reims Studio.
guest-window-wayland-unavailable = Параметры окна гостя не работают в нативной сессии Wayland: Wayland не показывает окна других приложений. Войдите в сессию X11 или XWayland, чтобы использовать режим без рамок или фиксацию пропорций.

# --- About page ---

about-title = macOS на Windows и Linux
about-body = Портативная программа для запуска macOS в QEMU с OpenCore, мостом буфера обмена гостя и живым предварительным просмотром экрана. Без установщика и ключей реестра: всё живёт в папке рядом с исполняемым файлом.
about-install-eyebrow = Установка
about-install-title = Эта портативная папка
about-meta-paths = пути
about-kv-root = Корень
about-kv-settings = Настройки
about-kv-vm-state = Состояние ВМ
about-kv-bridge = Мост
about-bridge-healthy = исправен
about-bridge-unreachable = недоступен
about-bridge-not-running = не работает
about-kv-suspend = Пауза
about-suspend-supported = поддерживается этим движком
about-suspend-not-supported = не поддерживается этим движком
about-kv-theme = Тема
about-open-folder = Открыть портативную папку
about-copy-diagnostics = Копировать диагностику
about-export-diagnostics = Экспортировать пакет диагностики
act-export-diagnostics-done = Пакет диагностики сохранён по пути { $path }
act-export-diagnostics-failed = Не удалось экспортировать диагностику: { $error }
act-drop-too-many = В перетащенной папке слишком много файлов (не более { $limit })
act-drop-too-large = Перетащенный файл слишком большой, чтобы отправить его гостю: { $path }
act-guest-files-delivered-log = Файлы гостя доставлены в { $path }
act-clipboard-files-applied-log =
    Файлы из буфера обмена гостя помещены в буфер обмена хоста ({ $count ->
        [one] { $count } файл в { $path }
        [few] { $count } файла в { $path }
        [many] { $count } файлов в { $path }
        *[other] { $count } файла в { $path }
    })
act-clipboard-files-staged = Файлы гостя сохранены в { $path }
act-clipboard-files-not-applied = Не удалось поместить файлы гостя в буфер обмена хоста; повтор будет выполнен (сохранены в { $path })
act-clipboard-text-not-applied = Не удалось поместить текст гостя в буфер обмена хоста; повтор будет выполнен ({ $error })
act-clipboard-text-skipped = Не удалось поместить текст гостя в буфер обмена хоста после { $attempts } попыток; пропускаю, чтобы следующий пакет мог продолжить
act-clipboard-image-applied-log = Изображение из буфера обмена гостя помещено в буфер обмена хоста
act-clipboard-image-not-applied = Не удалось поместить изображение гостя в буфер обмена хоста
act-clipboard-image-staged = Изображение гостя сохранено в { $path } (помещение изображений в буфер обмена хоста здесь недоступно)
settings-display-eyebrow = Дисплей и общий доступ
settings-display-title = Дисплей гостя и буфер обмена
cfg-display-title = Дисплей и буфер обмена
cfg-display-lock-aspect = Фиксировать соотношение сторон окна
cfg-display-lock-aspect-note = Сохраняет за окном гостя форму разрешения экрана гостя целыми шагами; окно открывается высотой не более 1080px, поэтому при фиксации 3840x2160 или 2560x1440 открывается как 1920x1080; применяется со следующего запуска.
cfg-display-lock-aspect-fallback = Форме этого разрешения нужны шаги больше допустимых движком, поэтому фиксация превращается в подгонку окна; ближайшая рабочая форма — { $shape }.
cfg-resolution-shape-note = Если включено «Фиксировать соотношение сторон окна», окно открывается в этой форме целыми шагами, не выше 1080px: заблокированные 3840x2160 или 2560x1440 откроются на 1920x1080. Без блокировки выбранный размер используется точно.
cfg-display-count = Дисплеи
cfg-display-count-note = Все дисплеи пока используют одно разрешение; количество применяется со следующего запуска.
cfg-display-auto-res = Автоматическое разрешение экрана по целевому дисплею
cfg-display-auto-res-note = Задаёт разрешение экрана гостя по выбранному дисплею при каждом запуске; ручной выбор разрешения остаётся запасным вариантом.
cfg-display-borderless = Окно гостя без рамки
cfg-display-borderless-note = Прячет рамку окна гостя во время работы ВМ; рамка восстанавливается при остановке ВМ.
cfg-display-host-drop = Отправлять в гостя файлы, перетащенные на окно гостя
cfg-display-host-drop-note = Файлы, перетащенные на окно движка, передаются в гостя как нативный drag в точке указателя; применяется со следующего запуска.
cfg-display-host-drop-unsupported = Установленный движок не поддерживает приём файлов перетаскиванием — обновите движок, чтобы использовать это.
cfg-display-ime-bridge = Мост Windows IME
cfg-display-ime-bridge-note = Отправляет текст, набранный через Windows IME (CJK, эмодзи, голос), напрямую гостю вместо окна QEMU. Нужен гостевой агент; на время работы ВМ устанавливается низкоуровневый перехват клавиатуры.
cfg-display-ime-bridge-windows-only = Только Windows.
cfg-fullscreen-hotkey = Горячая клавиша полного экрана
cfg-fullscreen-hotkey-note = Пока окно гостя в фокусе, это сочетание переключает полноэкранный режим (только Windows; в Linux глобальная горячая клавиша пока не регистрируется). Оно никогда не отправляет клавиши в гостя. Esc также выходит из полноэкранного режима, пока окно гостя в фокусе (только Windows), поэтому полноэкранный гость на единственном мониторе никогда не становится ловушкой.
cfg-fullscreen-hotkey-invalid = Это сочетание недействительно или зарезервировано Windows (нужен модификатор, кроме F1-F12).
cfg-fullscreen-hotkey-windows-only = Горячая клавиша полноэкранного режима работает только в Windows.
settings-clipboard-eyebrow = Буфер обмена
settings-clipboard-title = Политика синхронизации буфера обмена
cfg-clipboard-enabled = Синхронизация буфера обмена включена
cfg-clipboard-enabled-note = Когда выключено, содержимое буфера не перемещается между хостом и гостем ни в одну сторону.
cfg-clipboard-direction = Направление
cfg-clipboard-direction-bidirectional = Оба направления
cfg-clipboard-direction-host-to-guest = Хост → гость
cfg-clipboard-direction-guest-to-host = Гость → хост
cfg-clipboard-text = Синхронизировать текст
cfg-clipboard-text-note = Копирует обычный текст между буферами обмена хоста и гостя.
cfg-clipboard-files = Синхронизировать файлы
cfg-clipboard-files-note = Копирует файлы между буферами обмена хоста и гостя, а не только текст.
cfg-clipboard-images = Синхронизировать изображения
cfg-clipboard-images-note = Копирует изображения PNG между буферами обмена хоста и гостя, а не только текст.
settings-shared-title = Дополнительные общие папки
settings-vm-eyebrow = Машина
settings-vm-title = Размер и устройства ВМ
settings-vm-ram = RAM (МиБ)
settings-vm-vcpus = vCPU
settings-vm-save-sizing = Сохранить размер
settings-vm-disk-controller = Контроллер диска
cfg-disk-controller-nvme = NVMe
cfg-disk-controller-ahci = SATA (AHCI)
settings-vm-graphics = Графика
settings-vm-graphics-reims = reims-vgpu (ускоренная)
settings-vm-graphics-svga = VMware SVGA (безопасный режим)
settings-vm-graphics-lavapipe = Lavapipe (диагностика)
settings-vm-graphics-lavapipe-note = Lavapipe — диагностический режим, сохранённый в vm.toml. Его нельзя выбрать здесь: у reims-ctl нет для него значения graphics, поэтому запущенная ВМ использует устройство движка по умолчанию. Выберите Reims или безопасный режим, чтобы изменить сохранённый режим.
settings-vm-resolution = Разрешение
settings-vm-audio = Аудио (звуковые устройства)
settings-vm-audio-note = Два устройства virtio-звука: динамик и микрофон. Применяется со следующего запуска.
settings-vm-next-start = Изменения применяются со следующего запуска. Контроллер диска можно менять, только когда установщик не подключён.
settings-shared-default = По умолчанию доступна только общая папка ReimsShare.
settings-shared-readonly = только чтение
act-display-saved = Настройки дисплея сохранены
act-display-saved-log = Настройки дисплея сохранены в vm.toml.
act-ime-hook-started-log = Перехват Windows IME установлен.
act-ime-hook-failed-log = Не удалось установить перехват Windows IME: { $error }
act-ime-dispatch-dropped-log = Мост IME: отброшено фраз: { $count } (транспорт гостя недоступен).
act-display-not-saved = Не удалось сохранить настройки дисплея: { $error }
act-display-save-failed-log = Не удалось сохранить настройки дисплея.
act-clipboard-policy-saved = Политика буфера обмена сохранена
act-clipboard-policy-saved-log = Политика буфера обмена сохранена в vm.toml.
act-clipboard-policy-not-saved = Не удалось сохранить политику буфера обмена: { $error }
act-vm-sizing-saved = Размер ВМ сохранён — применяется со следующего запуска.
act-vm-sizing-saved-log = Размер ВМ сохранён в vm.toml.
act-vm-sizing-not-saved = Не удалось сохранить размер ВМ: { $error }
act-vm-disk-bus-saved = Контроллер диска сохранён — применяется со следующего запуска.
act-vm-disk-bus-saved-log = Контроллер диска сохранён в vm.toml.
act-vm-disk-bus-not-saved = Не удалось сохранить контроллер диска: { $error }
act-vm-disk-bus-installer = Сначала извлеките установщик, затем меняйте контроллер диска.
act-vm-graphics-saved = Графический режим сохранён — применяется со следующего запуска.
act-vm-graphics-saved-log = Графический режим сохранён в vm.toml.
act-vm-graphics-not-saved = Не удалось сохранить графический режим: { $error }
act-vm-audio-saved = Настройка аудио сохранена — применяется со следующего запуска.
act-vm-audio-saved-log = Настройка аудио сохранена в vm.toml.
act-vm-audio-not-saved = Не удалось сохранить настройку аудио: { $error }
act-vm-resolution-saved = Разрешение сохранено — применяется со следующего запуска.
act-vm-resolution-saved-log = Разрешение сохранено в vm.toml.
act-vm-resolution-not-saved = Не удалось сохранить разрешение: { $error }
act-applies-next-start = Применится при следующем запуске ВМ
act-importing-disk = Импорт существующего диска…
act-importing-disk-desc = Преобразование диска в qcow2 в папке ВМ.
act-cancelling-import = Отмена импорта диска…
act-disk-import-failed = Импорт диска не завершён
act-disk-import-failed-status = Импорт диска не удался: { $error }
act-disk-import-failed-log = Импорт диска не удался: { $error }
act-bridge-agent-prepare-failed-log = Не удалось обновить файлы гостевого агента: { $error }
act-bridge-folders-log = Не удалось обновить манифест общих папок для гостевого агента: { $error }
about-no-engine = Движок не выбран
about-diagnostics =
    Reims Studio { $version }
    хост: { $host } ({ $arch })
    портативная папка: { $root }
    движок: { $engine }
    ВМ: { $vm }
    ОЗУ: { $ram } МиБ · vCPU: { $vcpus }
    пауза возможна: { $suspend }
about-hl-eyebrow = Что вы можете делать
about-hl-title = Возможности
about-meta-features = возможности
about-hl-lifecycle = Жизненный цикл ВМ
about-hl-lifecycle-desc = Запуск, остановка, пауза и возобновление через поставляемый reims-ctl; программа никогда не строит свою команду QEMU.
about-hl-snapshots = Снимки
about-hl-snapshots-desc = Внутренние точки восстановления диска с датированной таблицей, подтверждением восстановления и уплотнением QCOW2 на месте.
about-hl-guest-tools = Гостевые инструменты
about-hl-guest-tools-desc = Двунаправленная синхронизация буфера обмена и общая папка WebDAV, монтируемая в macOS в ~/ReimsShare; перетаскивайте файлы на это окно для отправки.
about-hl-diagnostics = Диагностика
about-hl-diagnostics-desc = Живой предварительный просмотр экрана QMP, проверки хоста с пошаговыми исправлениями и копируемая диагностика для сообщений об ошибках.
about-hl-portable = Портативность
about-hl-portable-desc = Без установщика и ключей реестра: движки, ВМ, настройки и временные данные живут в этой папке и перемещаются с ней.
about-docs-eyebrow = Документация
about-docs-title = Руководства в этом репозитории
about-meta-docs = docs
about-docs-body = Быстрый старт, архитектура, сборки движков и устранение неполадок — те же страницы, на которые ссылаются другие экраны, в одном месте.
about-doc-quick-start = Быстрый старт
about-doc-architecture = Архитектура
about-doc-engine-builds = Сборки движков
about-doc-troubleshooting = Устранение неполадок
about-doc-ui-style = Стиль интерфейса
about-doc-changelog = Журнал изменений
about-project-eyebrow = Проект
about-project-title = Ссылки и поддержка
about-project-body = Исходники, заметки о релизах и сообщения о проблемах — на GitHub.
about-repository = Репозиторий
about-releases = Релизы
about-report-issue = Сообщить о проблеме
about-credits-eyebrow = Благодарности
about-credits-title = Собрано на открытом ПО
about-meta-upstream = вышестоящий проект
about-credits-body = iced и shadcn-iced для интерфейса, QEMU для эмулятора, OpenCore для загрузчика и ответвление reims-vgpu для виртуального GPU.
about-credits-body2 = Движки собирает CI этого репозитория из steelbrain/reims-vgpu (гостевые драйверы и GPU) и steelbrain/qemu-reims-vgpu (QEMU с исправлениями). Сама программа никогда не компилирует движок.
about-credit-vgpu = reims-vgpu (драйверы)
about-credit-qemu = qemu-reims-vgpu (ответвление QEMU)
about-credit-pins = Закрепления движков и документ сборки
about-trademark = macOS — товарный знак Apple Inc. Reims Studio не поставляет ПО Apple.

# --- Engine page ---

ep-summary-title = Активная сборка и происхождение
ep-summary-meta = чья это сборка?
ep-kv-active = Активен для ВМ
ep-kv-installed-here = Установлено здесь
ep-kv-catalog = Каталог
ep-no-engine = движок ещё не установлен
ep-src-remote = Релиз на GitHub (свежий)
ep-src-cached = локальный кэш (офлайн-копия)
ep-src-empty = ещё не загружен
ep-summary-body = Движок — это пакет, собранный CI: гостевые драйверы reims-vgpu и виртуальный GPU (steelbrain/reims-vgpu) плюс QEMU с исправлениями (steelbrain/qemu-reims-vgpu). Эта программа никогда не компилирует движок; она загружает, проверяет и выбирает его.
ep-build-docs = Документация сборки
ep-builds-title = Опубликованные сборки
ep-badge-active = Активна
ep-badge-newer = Есть новее
ep-row-meta = { $size } · macOS { $range }
ep-undated = без даты
ep-none-title = Сборка не выбрана
ep-detail-empty-title = Показывать нечего
ep-detail-empty-hint = Обновите каталог с GitHub, затем выберите сборку слева.
ep-active-vm = Активна для ВМ
ep-not-installed = Не установлена
ep-ready = Готова к использованию
ep-use-for-vm = Использовать для ВМ
ep-detail-title = Выбранная сборка
ep-detail-meta = Детали и заметки к релизу
ep-provenance = Происхождение — закреплённые ревизии вышестоящего проекта, из которых собран этот пакет:
ep-kv-archive = Архив
ep-kv-qemu-fork = Форк QEMU
ep-release-page = Страница релиза

# --- Settings: remaining cards ---

set-engine-title = Активная сборка
set-engine-meta = Обзор и установка на странице движков
set-engine-none-line = Движок ещё не выбран.
set-ready-vm = Готова для ВМ
set-manage-engines = Управлять движками
set-checks-meta = Запускается автоматически при каждом запуске
set-no-report = Отчёта пока нет.
set-probes-busy = Проверки системы идут в фоне; окно остаётся доступным.
set-probes-pending = Проверки системы идут в фоне и появятся здесь по завершении.
set-last-run = Последний запуск: { $when }
ago-not-run = ещё не запускалась
set-checking = Проверка…
set-run-checks = Запустить проверку хоста
set-blockers-note = Блокирующие проблемы учитываются всегда; предупреждения носят рекомендательный характер.
set-tuning-eyebrow = Настройка хоста
set-tuning-title = Необязательные изменения системы
set-tuning-meta = Требуется повышение прав
set-no-tweaks = Последняя проверка не предложила настроек хоста.
set-fix-all = Исправить всё возможное
set-fix-all-note = Применяет каждое быстрое исправление по очереди; ОС будет запрашивать права администратора на каждый шаг.
set-applied = Применено
set-needs-attention = Требует внимания
set-apply-elevation = Применить с повышением прав
set-ports-eyebrow = Дополнительно
set-ports-title = Порты и GPU
set-bridge-port = Порт моста
set-qmp-port = Порт QMP
set-vulkan-gpu = Vulkan GPU
set-gpu-placeholder = 10de:2204 (пусто = хост по умолчанию)
set-ports-note = Меняйте порты, только если другой программе уже принадлежит порт по умолчанию.
settings-keymap-eyebrow = Ввод в гостя
settings-keymap-title = Горячие клавиши
settings-keymap-preset = Пресет
settings-keymap-preset-raw = Как есть
settings-keymap-preset-mac = Сочетания macOS
settings-keymap-preset-custom = Свои
settings-keymap-ctrl = Control
settings-keymap-alt = Alt / Option
settings-keymap-super = Клавиша Windows / Super
settings-keymap-shift = Shift
settings-keymap-target-ctrl = Ctrl
settings-keymap-target-alt = Option (Alt)
settings-keymap-target-meta = ⌘ Cmd
settings-keymap-target-none = Игнорировать
settings-keymap-preview = { $from } → { $to } в гостевой системе
settings-keymap-note = Сначала работают точные сочетания, затем строки модификаторов выше. Применяется только к команде CLI key; ввод настройки гостя и окно QEMU не затрагиваются.
settings-keymap-target-shift = Shift
settings-keymap-bindings-vm = Свои сочетания — эта ВМ
settings-keymap-bindings-empty-vm = Для этой ВМ правил пока нет — добавьте ниже.
settings-keymap-binding-host = Сочетание на хосте
settings-keymap-binding-guest = Сочетание в госте
settings-keymap-binding-add = Добавить правило
settings-keymap-binding-delete = Удалить правило
settings-keymap-binding-error = Такое сочетание нельзя отправить — исправьте его или удалите строку.
settings-keymap-chip-alt-space = Alt+Space → Cmd+Space
settings-keymap-chip-alt-tab = Alt+Tab → Cmd+Tab
set-save-settings = Сохранить настройки
set-render-command = Показать команду QEMU
set-maint-eyebrow = Обслуживание
set-maint-title = Настройка и папки
set-maint-meta = Редко нужно
set-maint-body = Повторный запуск мастера настройки не удаляет ВМ.
set-rerun-setup = Повторить настройку
set-create-arm = Создать arm64 ВМ

# --- Actions: shell / tray / settings form ---

act-setup-incomplete = Настройка ещё не завершена: ВМ должна успешно запуститься.
act-setup-complete = Настройка завершена. Теперь можно пользоваться панелью.
act-setup-skipped = Настройка пропущена — существующие ВМ открыты на панели
act-setup-flag-written = setup_done.flag не записан: { $error }
act-setup-complete-log = настройка завершена
act-setup-flag-removed = setup_done.flag не удалён: { $error }
act-opened-doc = Открыта документация: { $url }
act-browser-failed = Не удалось запустить браузер: { $error }
act-copied = Скопировано в буфер обмена.
act-opened-path = Открыто: { $path }
act-could-not-open = Не удалось открыть { $path }: { $error }
act-log-paused = журнал поставлен на паузу
act-log-resumed = журнал возобновлён
act-cancelling-update = Отмена загрузки обновления…
act-window-minimized-log = запрошено закрытие окна; окно свёрнуто в область уведомлений вместо выхода
act-tray-hidden-log = запрошено закрытие окна; окно скрыто в область уведомлений вместо выхода
act-tray-hide-failed-log = настоящее скрытие недоступно; окно свёрнуто в область уведомлений вместо выхода
act-tray-start-hidden-unavailable-log = запущено с --background, но значок в трее недоступен; окно остаётся видимым
act-tray-hide-on = Закрытие окна будет скрывать его в область уведомлений (или сворачивать, где скрытие недоступно).
act-tray-hide-off = Закрытие окна будет завершать программу.
act-tray-screenshot-copied = Скриншот скопирован в буфер обмена.
act-tray-screenshot-failed = Скриншот не удался: { $error }
act-tray-autostart-on = Reims Studio будет запускаться скрыто при входе в систему.
act-tray-autostart-off = Reims Studio больше не будет запускаться при входе в систему.
act-tray-autostart-vm-on = ВМ будет запускаться при запуске приложения.
act-tray-autostart-vm-off = ВМ больше не будет автоматически запускаться при запуске приложения.
act-tray-autostart-failed = Не удалось создать запись автозапуска: { $error }
act-settings-tray-unavailable-hint = Системный трей на этом рабочем столе не обнаружен; окно будет сворачиваться в панель задач вместо скрытия в трей (значок в трее даёт хост StatusNotifier, например плагин панели или расширение GNOME AppIndicator).
act-settings-tray-unavailable-hint-generic = На этой системе значок в трее недоступен; окно будет сворачиваться в панель задач вместо скрытия в трей.
act-tray-not-saved = Настройка области уведомлений не сохранена: { $error }
act-creating-vm = Создание ВМ
act-writing-vm = Запись { $name } и её OpenCore-образа
act-vm-not-created = ВМ не создана
act-forward-saved = Перенаправление сохранено — применится со следующего запуска.
act-forwards-saved-log = перенаправления ВМ сохранены
act-forward-not-saved = Перенаправление не сохранено: { $error }
act-forwards-save-failed-log = сохранение перенаправлений не удалось: { $error }
act-keymap-saved = Карта клавиш сохранена — команды CLI key используют её со следующей команды.
act-keymap-saved-log = карта клавиш ВМ сохранена
act-keymap-not-saved = Карта клавиш не сохранена: { $error }
act-keymap-save-failed-log = сохранение карты клавиш ВМ не удалось: { $error }
act-forward-exists = Такое перенаправление уже есть.
act-remove-forward-log = убрано перенаправление { $hostfwd }
act-forward-ports-invalid = Порты перенаправления должны быть числами от 1 до 65535.
act-settings-saved-status = Настройки сохранены в settings.toml.
act-settings-saved-log = настройки сохранены
act-settings-saved-title = Настройки сохранены
act-settings-not-saved-status = Настройки не сохранены: { $error }
act-settings-not-saved-title = Настройки не сохранены

# --- Actions: Doctor ---

act-doctor-fresh = Проверка ПК ещё свежая; повтор не нужен.
act-applying-fix = Применение: { $title }…
act-fix-queue-restart-left = Все быстрые исправления применены; изменения с перезагрузкой остаются вручную.
act-no-quick-fixes = Ожидающих быстрых исправлений нет.
act-fix-applied-status = { $label } применено. { $output }
act-done-word = Готово.
act-fix-applied-log = исправление хоста применено: { $label }
act-restart-required-log = для новой настройки требуется перезагрузка
act-fix-rerunning = Исправление применено. Повторная проверка ПК…
act-no-restart-pending = Перезагрузка не ожидается.
act-restart-confirm = Нажмите «Перезагрузить ПК» ещё раз для подтверждения.
act-restart-requested = Перезагрузка запрошена. ПК перезагрузится.
act-all-quick-applied = Все быстрые исправления применены.
act-applying-fix-elevation = Применение: { $title } — ОС запросит права администратора.
act-checking-title = Проверка этого ПК
act-checking-desc = Проверки хоста, GPU и установленных инструментов
act-doctor-done-log = Проверки Pre-Flight завершены с проверками хоста
act-doctor-complete = Проверка ПК завершена. Просмотрите результаты ниже.
act-doctor-new-first =
    { $count ->
        [one] 1 новая проблема: { $cause }
        [few] { $count } новые проблемы. Первая: { $cause }
        [many] { $count } новых проблем. Первая: { $cause }
       *[other] { $count } новые проблемы. Первая: { $cause }
    }
act-no-autofix-virtualization = Включите VT-x или AMD-V в настройке прошивки ПК (BIOS/UEFI), сохраните и перезагрузитесь. Из программы запуска это не изменить.
act-no-autofix-vulkan = Установите рантайм Vulkan драйвера GPU (или инструменты Vulkan SDK для диагностики). GPU нужен для окна гостя.
act-no-autofix-generic = У этой проблемы нет автоматического исправления; следуйте её описанию.
act-guest-network-not-restored = сеть гостя не восстановлена: { $error }

# --- Actions: catalog & install ---

act-catalog-downloading = Загрузка каталога движков с GitHub…
act-refreshing-engines = Обновление движков
act-downloading-index = Загрузка индекса релиза
act-catalog-refreshed-log =
    { $count ->
        [one] каталог обновлён в фоне: { $count } сборка
        [few] каталог обновлён в фоне: { $count } сборки
        [many] каталог обновлён в фоне: { $count } сборок
       *[other] каталог обновлён в фоне: { $count } сборки
    }
act-catalog-refresh-failed-log = фоновое обновление каталога не удалось (сохраняется кэш): { $error }
act-engine-selected = Выбран движок { $id }
act-engine-selected-log = выбран движок { $id }
act-stop-vm-engine = Остановите ВМ перед сменой сборки движка.
act-select-engine-first = Сначала выберите движок.
act-no-vm-to-update = Нечего обновлять: { $error }
act-vm-now-uses = ВМ теперь использует { $id }
act-vm-reprovisioned-log = ВМ перенастроена на { $id }
act-channel-cached = Канал движков: { $channel } (локальный кэш)
act-select-engine-url = Выберите движок перед копированием его URL.
act-opened-release = Открыта страница релиза: { $url }
act-no-release-url = У этого движка нет URL страницы релиза.
act-catalog-loaded =
    { $count ->
        [one] Загружена 1 сборка движка из релиза на GitHub.
        [few] Загружено { $count } сборки движка из релиза на GitHub.
        [many] Загружено { $count } сборок движка из релиза на GitHub.
       *[other] Загружено { $count } сборки движка из релиза на GitHub.
    }
act-catalog-log = каталог: { $count } сборок
act-offline-cached = Без сети — показан закэшированный каталог. { $error }
act-catalog-unavailable = Каталог недоступен: { $error }
act-catalog-refresh-failed = обновление каталога не удалось: { $error }
act-select-engine-install = Выберите движок перед его установкой.
act-downloading-engine = Загрузка { $id }…
act-installing-engine = Установка движка
act-downloading = Загрузка { $id }
act-remove-installer-failed = Не удалось удалить старый установщик: { $error }
act-vm-registered-starting = ВМ зарегистрирована в reims-ctl; запуск…
act-starting-vm = Запуск ВМ
act-restarting-vm = Выполняется перезапуск ВМ
act-deleting-vm = Удаление ВМ
act-registering-launching = Регистрация и запуск QEMU
act-installer-failed-status = Не удалось подготовить установщик: { $error }
act-installer-failed = Не удалось подготовить установщик
act-installer-prep-failed-log = подготовка установщика не удалась: { $error }
act-cancelling-download = Отмена загрузки…
act-engine-installed-status = Движок загружен, проверен и установлен.
act-engine-installed-log = движок установлен
act-engine-install-failed = Установка движка не удалась: { $error }
act-engine-install-failed-log = установка движка не удалась: { $error }
act-engine-installed-title = Движок установлен
act-engine-install-failed-title = Установка движка не удалась
act-downloading-installer = Загрузка установщика macOS { $version }…
act-preparing-installer = Подготовка установщика macOS
act-starting-download = Начало загрузки…

# --- Actions: VM lifecycle ---

act-vm-saved-log = ВМ { $name } сохранена: { $ram } МиБ, { $vcpus } vCPU
act-host-settings-applied-log = настройки OpenCore хоста применены автоматически
act-host-settings-failed-log = настройки OpenCore хоста не применены: { $error }
act-vm-created-title = ВМ создана
act-vm-created-desc = { $name } · { $ram } МиБ, { $vcpus } vCPU
act-vm-not-created-status = ВМ не создана: { $error }
act-eject-suspended-first = Возобновите или отбросьте состояние паузы перед извлечением установщика.
act-installer-ejected = Установщик извлечён для следующего запуска ВМ.
act-installer-ejected-log = установщик извлечён из ВМ
act-eject-failed = Не удалось извлечь установщик: { $error }
act-command-rendered = Команда QEMU готова; см. журнал.
act-command-failed = Команда не выполнилась: { $error }
act-vm-started-title = ВМ запущена
act-qemu-running-installer = QEMU работает с подключённым установщиком macOS.
act-vm-resumed-msg = ВМ возобновлена из сохранённого состояния
act-vm-did-not-start-status = ВМ не запустилась: { $error }
act-vm-did-not-start = ВМ не запустилась
act-snap-list-failed-log = список снимков не получен: { $error }
act-suspended-status = ВМ приостановлена · сохранено { $size }
act-suspend-failed = Пауза не удалась: { $error }
act-resume-failed = Возобновление не удалось: { $error }
act-compacted-status = Диск уплотнён: освобождено { $reclaimed } ({ $before } -> { $after })
act-compaction-failed = Уплотнение диска не удалось: { $error }
act-snap-failed = Снимок ({ $verb }) не удался: { $error }
act-snap-verb-create = создание
act-snap-verb-restore = восстановление
act-snap-verb-delete = удаление
act-snap-working-create = Создание снимка
act-snap-working-restore = Восстановление снимка
act-snap-working-delete = Удаление снимка
snap-op-create = снимок { $tag } создан
snap-op-restore = снимок { $tag } восстановлен
snap-op-delete = снимок { $tag } удалён
act-snap-name-required = нужно имя снимка
act-snap-name-too-long = имя снимка — не более 64 символов
act-snap-name-invalid = имя снимка содержит недопустимые символы
act-arm-created = arm64 ВМ создана; её статус — в журнале.
ctl-label-stop = Остановка ВМ
ctl-label-status = Статус ВМ
ctl-label-arm = arm64 ВМ
ctl-label-force-stop = Принудительная остановка ВМ
ctl-success-stop = ВМ остановлена
ctl-success-status = Статус ВМ
ctl-success-arm = arm64 ВМ
ctl-success-force-stop = ВМ принудительно остановлена
act-ctl-reply = { $label }: { $reply }
act-ctl-failed = { $label } не удалось: { $error }
act-arm-needs-host = arm64 ВМ нужны arm64 Mac или Linux-хост.
act-install-engine-first = Сначала установите движок.
act-no-arm-ctl = В этом пакете движка нет reims-ctl для arm64 ВМ.
act-creating-arm = Создание arm64 ВМ через reims-ctl…
act-qemu-not-found = Процесс QEMU ещё не найден; настройка хоста пропущена
act-host-tuning-failed-log = настройка хоста не удалась: { $error }
act-screen-blank-log = дамп экрана пустой; сохранён последний кадр предварительного просмотра
act-flag-cleared-log = ui_booting.flag очищен через 3 с
act-flag-not-cleared-log = ui_booting.flag не очищен: { $error }
act-qemu-stopped-unexpectedly = QEMU остановился неожиданно; предварительный просмотр хранит последний кадр.
act-qemu-gone-log = Процесс QEMU исчез; ВМ больше не работает
act-vm-adopted-log = Подхвачена уже работающая ВМ

# --- Actions: snapshots / suspend ---

act-no-engine-snapshots = Движок не выбран для снимков.
act-resume-first-snapshots = Возобновите или отбросьте состояние паузы перед изменением снимков.
act-stop-vm-snapshots = Остановите ВМ перед изменением снимков.
act-stop-vm-delete = Остановите ВМ перед удалением.
act-resume-first-restart = Возобновите или отбросьте состояние паузы перед перезапуском.
act-vm-deleted-log = ВМ удалена
act-delete-vm-failed = Не удалось удалить ВМ: { $error }
act-suspend-unsupported = Эта сборка движка не может приостановить гостя: она не заявляет возможность vm-suspend.
act-suspend-space = Недостаточно свободного места для паузы: нужно около { $need }, доступно только { $free }.
act-suspending-vm = Приостановка ВМ
act-saving-guest-state = Сохранение состояния гостя на диск
act-no-engine-resume = Движок не выбран для возобновления ВМ.
act-resuming-vm = Возобновление ВМ
act-restoring-state = Восстановление сохранённого состояния гостя
act-suspend-discarded = Состояние паузы отброшено.
act-suspend-discarded-log = состояние паузы отброшено
act-discard-failed = Не удалось отбросить состояние паузы: { $error }
act-discard-failed-log = отброс состояния паузы не удался: { $error }
act-resume-first-compact = Возобновите или отбросьте состояние паузы перед уплотнением диска.
act-stop-vm-compact = Остановите ВМ перед уплотнением диска.
act-no-engine-compact = Движок не выбран для уплотнения диска.
act-compacting-disk = Уплотнение диска
act-compacting-desc = Пересборка disk.qcow2 без удалённых блоков
act-resume-first-resize = Возобновите ВМ или отбросьте состояние паузы перед изменением размера диска.
act-stop-vm-resize = Остановите ВМ перед изменением размера её диска.
act-no-engine-resize = Движок не выбран для изменения размера диска.
act-resizing-disk = Изменение размера диска
act-resized-status = Размер диска изменён: { $before } -> { $after }
act-resize-expanded-marked = Расширение APFS гостя отмечено как выполненное.

# --- Actions: bridge ---

act-bridge-stopped-log = гостевой мост остановлен
act-bridge-failed-status = Сбой гостевого моста: { $error }
act-bridge-failed-log = сбой гостевого моста: { $error }
act-clipboard-pushed-log = буфер обмена хоста отправлен гостю
act-clipboard-push-failed-log = отправка буфера не удалась: { $error }
act-paste-failed-log = Не удалось вставить текст в гостевую систему: { $error }
act-guest-frontmost-log = активное приложение гостя: { $app }
act-clipboard-applied-log = применено { $count } байт буфера от гостя
act-guest-agent-reinstall-copied = Команда установщика гостевого агента скопирована в буфер обмена. В госте: сфокусируйте Terminal, вставьте (Cmd+V), нажмите Enter — и нажмите «Разрешить» на любые запросы macOS.
act-guest-agent-reinstall-failed = Не удалось подготовить файлы гостевого агента для переустановки: { $error }
act-guest-agent-reinstall-no-port = Неверный порт моста — укажите числовой порт моста в настройках и повторите переустановку.
act-drop-copy-failed = Не удалось скопировать перетащенный файл: { $error }
act-drop-copy-failed-log = копирование перетащенного не удалось: { $error }
act-drop-stage-partial =
    { $count ->
        [one] 1 перетащенный файл не доставлен
        [few] { $count } перетащенных файла не доставлено
        [many] { $count } перетащенных файлов не доставлено
       *[other] { $count } перетащенных файла не доставлено
    }
act-bridge-port-invalid-log = гостевой мост не запущен: неверный порт моста
act-bridge-port-agent-stale = Гостевой агент по-прежнему использует порт { $old }, пока гостевые инструменты не будут переустановлены
act-bridge-started-log = гостевой мост запущен в процессе программы
act-files-copied =
    { $count ->
        [one] 1 файл скопирован в ReimsShare/incoming
        [few] { $count } файла скопировано в ReimsShare/incoming
        [many] { $count } файлов скопировано в ReimsShare/incoming
       *[other] { $count } файла скопировано в ReimsShare/incoming
    }
act-drop-gone = { $path } больше не существует
act-drop-create-folder = не удаётся создать папку входящих: { $error }
act-drop-read = не удаётся прочитать { $path }: { $error }
act-drop-create = не удаётся создать { $path }: { $error }
act-drop-list = не удаётся перечислить { $path }: { $error }
act-drop-list-folder = не удаётся перечислить перетащенную папку: { $error }
act-drop-copy = не удаётся скопировать { $path }: { $error }
act-frontmost-vm-off = Сначала запустите ВМ — файлы отправляются работающему гостю.
act-frontmost-agent-off = Гостевой агент ещё не подключился — выполните одноразовую настройку в разделе «Гостевые инструменты».
act-frontmost-clipboard-off = Синхронизация файлов буфера обмена отключена для этой ВМ — сначала включите файлы в политике буфера обмена.
act-frontmost-no-files = Во входящей папке пока нет файлов — положите их туда или используйте выбор файлов.
act-frontmost-sending = Отправка файлов в буфер обмена гостя…
act-frontmost-sent =
    { $count ->
        [one] 1 файл отправлен в буфер обмена гостя
        [few] { $count } файла отправлено в буфер обмена гостя
        [many] { $count } файлов отправлено в буфер обмена гостя
       *[other] { $count } файла отправлено в буфер обмена гостя
    }
act-frontmost-clip-write-failed = Не удалось поместить файлы в буфер обмена этого ПК: { $error }
act-frontmost-paste-failed = Не удалось нажать Cmd+V в госте: { $error }
act-frontmost-paste-timeout = Файлы так и не попали в буфер обмена гостя — проверьте синхронизацию буфера обмена, затем вставьте Cmd+V в госте вручную.
act-frontmost-not-syncable = Ни один из этих файлов не укладывается в лимиты буфера обмена гостя — отправьте файлы меньшего размера.
act-frontmost-pick-unavailable = На этой системе недоступен выбор файлов — скопируйте файлы во входящую папку.

# --- Actions: self-update ---

act-update-dismissed-log = обновление v{ $version } отклонено; молчим
act-update-available-log = доступно обновление: v{ $version }
act-update-check-none-log = проверка обновлений: для этой системы нового релиза нет
act-update-check-failed-log = проверка обновлений не удалась: { $error }
act-downloading-update-log = загрузка обновления v{ $version }
act-update-downloaded-log = обновление v{ $version } загружено и проверено: { $path }
act-update-no-candidate = загрузка обновления завершена без кандидата
act-update-downloaded-status = Обновление загружено и проверено.
act-update-cancelled-log = загрузка обновления отменена
act-update-download-failed-log = загрузка обновления не удалась: { $error }
act-update-download-failed-status = Загрузка обновления не удалась: { $error }
act-update-staged-log = обновление подготовлено ({ $script }); перезапуск для установки
act-update-install-failed-status = Установка обновления не удалась: { $error }
act-update-install-failed-log = установка обновления не удалась: { $error }
act-autoupdate-on = Автоматическая проверка обновлений включена.
act-autoupdate-off = Автоматическая проверка обновлений выключена.
act-autoupdate-not-saved = Настройка проверки обновлений не сохранена: { $error }
act-update-channel = Канал обновлений лаунчера: { $channel }.
act-update-ready-discarded-log = готовая версия v{ $version } отброшена после смены канала
act-engine-update-available-log = доступно обновление движка: { $new } (используется { $current })
act-engine-update-skipped-incompatible-log = обновление движка { $id } пропущено: несовместимо с этой версией лаунчера
act-engine-incompatible = Движок несовместим с этим лаунчером: { $error }
act-engine-update-check-failed-log = проверка каталога движков не удалась: { $error }
act-engine-autoupdate-not-saved = Подписка на обновления движка не сохранена: { $error }
act-engine-channel-subscribed = Обновления движка из канала { $channel } включены.
act-engine-channel-unsubscribed = Обновления движка из канала { $channel } выключены.

# --- Boot ---

boot-settings-recreated-failed = Не удалось пересоздать settings.toml: { $error }
boot-settings-invalid-backup = settings.toml был неверен; резервная копия сохранена в { $path }
boot-folder-unavailable = портативная папка недоступна: { $error }
boot-settings-not-written = Не удалось записать settings.toml: { $error }
act-boot-started-log = Reims Studio запущен на { $backend }
act-boot-channel-log = канал движков: { $channel }
act-boot-settings-present-log = settings.toml по умолчанию на месте
act-boot-catalog-count-log = локально доступно сборок движка: { $count }
act-boot-catalog-unavailable-log = локальный каталог недоступен: { $error }
act-boot-catalog-loaded = Локальный каталог движков загружен.
act-boot-no-catalog = Локального каталога пока нет. Выберите движок для загрузки.
act-boot-language-log = язык: { $tag } (система: { $system })
act-boot-pipe-unavailable-log = pipe единственного экземпляра недоступен: канал передачи не привязан (команды продолжают работать напрямую)
act-boot-tray-watcher-absent-log = Системный трей не найден (StatusNotifierWatcher отсутствует): значок в трее будет скрыт, пока хост не появится (например, расширение GNOME AppIndicator). Закрытие окна будет сворачивать в панель задач вместо скрытия в трей.
act-boot-tray-unverified-log = Системный трей не удалось проверить при запуске; повторная попытка в фоне.
act-boot-tray-ready-log = Системный трей появился; значок в трее теперь доступен.

# --- Progress detail ---

act-progress-downloaded = Загружено { $done }
act-progress-line = { $pct }% · { $done } / { $total }

# --- Installer worker errors ---

inst-no-engine = движок не выбран для установщика
inst-cannot-run-util = не удаётся запустить reims-util: { $error }
inst-cannot-read-progress = не удаётся прочитать прогресс reims-util
inst-cannot-read-output = не удаётся прочитать вывод reims-util: { $error }
inst-cannot-wait = не удаётся дождаться reims-util: { $error }
inst-exited = reims-util завершился со статусом { $status }
inst-no-image = reims-util не создал образ установщика
inst-no-binary = в пакете движка нет исполняемого файла reims-util
inst-image-not-found = образ установщика не найден: { $path }
inst-convert-cannot = не удаётся преобразовать установщик: { $error }
inst-convert-failed = преобразование установщика не удалось: { $error }
act-vm-start-task-failed = Задача запуска ВМ не удалась: { $error }
vm-invalid-ram = неверный объём ОЗУ: { $error }
vm-invalid-disk-size = неверный размер диска: { $error }
vm-invalid-vcpus = неверное число vCPU: { $error }
vm-resolution-format = разрешение должно быть вида WIDTHxHEIGHT
vm-invalid-width = неверная ширина
vm-invalid-height = неверная высота
vm-no-engine-selected = установленный движок не выбран

# --- Sync worker errors (vm/disk/snapshot/bridge) ---

disk-only-qcow2 = уплотнять можно только диски qcow2 (найдено: { $format })
disk-unknown-format = неизвестный формат
disk-overlay = нельзя уплотнять диск, связанный с родительским образом; уплотните базовую ВМ
disk-snapshots-first =
    { $count ->
        [one] сначала удалите { $count } снимок; уплотнение отбросит его
        [few] сначала удалите { $count } снимка; уплотнение отбросит их
        [many] сначала удалите { $count } снимков; уплотнение отбросит их
       *[other] сначала удалите { $count } снимка; уплотнение отбросит их
    }
disk-space = недостаточно свободного места для безопасного уплотнения: нужно около { $need } свободного, доступно только { $free }
disk-img-run = не удаётся запустить qemu-img: { $error }
disk-img-info = qemu-img info не удался: { $error }
disk-convert-run = не удаётся запустить qemu-img convert: { $error }
disk-convert-no-pipe = qemu-img convert не предоставил канал вывода
disk-convert-output = вывод qemu-img convert не удался: { $error }
disk-convert-wait = qemu-img convert не удался: { $error }
disk-convert-failed = qemu-img convert (уплотнение) не удался: { $detail }
disk-check-run = не удаётся запустить qemu-img check: { $error }
disk-check-failed = уплотнённый образ не прошёл проверку целостности: { $detail }
disk-aside = не удаётся отложить исходный диск в сторону: { $error }
disk-install = не удаётся установить уплотнённый диск: { $error }
disk-resize-only-qcow2 = изменять размер можно только дисков qcow2 (найдено: { $format })
disk-resize-overlay = нельзя изменять размер диска, связанного с родительским образом; измените базовый диск ВМ
disk-resize-shrink = новый размер { $new } должен быть больше текущего { $current }
disk-resize-too-large = новый размер превышает максимум 16 TiB
disk-resize-invalid = недопустимый размер диска "{ $value }": ожидалось, например, 256G или +64G
disk-resize-zero = размер диска указан как ноль; изменить размер нельзя
disk-resize-run = не удалось запустить qemu-img resize: { $error }
disk-resize-failed = qemu-img resize завершился ошибкой: { $detail }
disk-resize-verify = размер диска после изменения не совпал: ожидалось { $expected }, найдено { $actual }
disk-import-format = можно импортировать только диски vmdk, raw или qcow2 (найден { $format })
disk-import-raw-device = raw-устройство импортировать нельзя; укажите файл образа диска
disk-import-backing = нельзя импортировать связанный диск-оверлей; импортируйте базовый диск
disk-import-snapshots = удалите внутренние снимки диска перед импортом; импорт копирует только текущее состояние
disk-import-source-is-destination = это собственный диск этой ВМ (или файл в её папке); выберите образ диска в другом месте
disk-import-donor-running = этот диск принадлежит запущенной ВМ; сначала остановите её или выберите другой диск
disk-import-destination-exists = у ВМ уже есть disk.qcow2; импорт перезапишет его
disk-import-missing = исходный диск не найден: { $path }
disk-import-convert-failed = импорт диска не удался: { $detail }
disk-import-check-failed = импортированный диск не прошёл проверку целостности: { $detail }
disk-import-verify = не совпал размер импортированного диска: ожидался { $expected }, найден { $actual }
disk-import-install = не удалось установить импортированный диск: { $error }
disk-import-cancelled = импорт диска отменён
img-no-binary = в пакете движка нет исполняемого файла qemu-img
img-no-disk = у ВМ нет disk.qcow2
vm-start-incoming = запуск входящей ВМ не удался: { $error }
vm-restore-args = не удалось восстановить стартовые аргументы ВМ: { $error }
vm-kexts-list = не удаётся перечислить гостевые kexts: { $error }
vm-util-opencore-failed = reims-util opencore не удался: { $detail }
vm-firmware-missing = в пакете движка отсутствует firmware/{ $name }
vm-disk-create-run = не удаётся создать системный диск: { $error }
vm-disk-create-failed = не удалось создать системный диск: { $detail }
clip-write-failed = запись буфера обмена моста не удалась: { $error }
clip-read-failed = чтение буфера обмена моста не удалось: { $error }
clip-body-failed = не удалось получить тело буфера обмена моста: { $error }
clip-network-read-failed = чтение сети моста не удалось: { $error }
clip-network-body-failed = не удалось получить тело сети моста: { $error }
snap-op-failed = qemu-img snapshot { $flag } не удался: { $detail }
# VM settings fields: clipboard limits, shared folders, target
# display, verbose boot, MAC address and USB passthrough.
settings-clipboard-limit-text = Максимальный размер текста (МиБ)
settings-clipboard-limit-image = Максимальный размер изображения (МиБ)
settings-clipboard-limit-files = Максимальный размер файлов (МиБ)
settings-clipboard-limits-save = Сохранить лимиты размеров
settings-clipboard-limits-max = Лимиты проверяются по диапазонам сохранённой политики при сохранении (текст до { $text } МиБ, изображения до { $image } МиБ, файлы до { $files } МиБ) и применяются сразу.
vm-invalid-clipboard-limit = недопустимый лимит размера буфера обмена: { $error }
vm-invalid-clipboard-limit-overflow = лимит размера буфера обмена слишком велик
settings-shared-id = Идентификатор папки
settings-shared-path = Путь внутри портативной папки
settings-shared-writable = Доступна гостю для записи
settings-shared-add = Добавить папку
settings-shared-note = Пути задаются относительно портативной папки и не должны выходить за её пределы. Изменения применяются со следующего запуска.
act-vm-shared-saved = Общие папки сохранены — они применяются со следующего старта.
act-vm-shared-saved-log = Общие папки сохранены в vm.toml.
act-vm-shared-not-saved = Не удалось сохранить общие папки: { $error }
settings-display-target = Целевой дисплей (необязательно)
settings-display-target-placeholder = Основной дисплей
settings-display-target-save = Сохранить целевой дисплей
settings-display-target-note = Пустое значение — основной дисплей; используется с автоматическим разрешением со следующего старта.
settings-vm-verbose = Подробная загрузка
settings-vm-verbose-note = Добавляет -v к загрузке гостя, чтобы были видны ранние сообщения загрузки. Применяется со следующего старта.
act-vm-verbose-saved = Настройка подробной загрузки сохранена — она применяется со следующего старта.
act-vm-verbose-saved-log = Настройка подробной загрузки сохранена в vm.toml.
act-vm-verbose-not-saved = Не удалось сохранить настройку подробной загрузки: { $error }
settings-vm-mac = MAC-адрес
settings-vm-mac-note = Шесть пар hex-байт, например 52:54:00:11:22:33. Применяется со следующего старта.
settings-vm-save-mac = Сохранить MAC-адрес
act-vm-mac-saved = MAC-адрес сохранён — он применяется со следующего старта.
act-vm-mac-saved-log = MAC-адрес сохранён в vm.toml.
act-vm-mac-not-saved = Не удалось сохранить MAC-адрес: { $error }
settings-vm-usb-title = USB-устройства (проброс)
settings-vm-usb-none = USB-устройства не пробрасываются.
settings-vm-usb-device = USB-устройство (VID:PID)
settings-vm-usb-add = Добавить устройство
settings-vm-usb-note = Идентификаторы производителя и продукта — по четыре hex-цифры, например 1234:5678. Применяется со следующего старта. В Linux QEMU нужно правило udev, чтобы открывать устройство без root; в Windows установите UsbDk или привяжите устройство к WinUSB (например, через Zadig), иначе QEMU его не откроет.
act-vm-usb-saved = USB-устройства сохранены — они применяются со следующего старта.
act-vm-usb-saved-log = USB-устройства сохранены в vm.toml.
act-vm-usb-not-saved = Не удалось сохранить USB-устройства: { $error }
cfg-disk-extended-l2 = Расширенные записи L2
cfg-disk-extended-l2-tip = Более быстрый доступ на больших дисках; применяется при создании системного диска или его уплотнении.
dash-snap-extended-l2 = Включить расширенный L2 при уплотнении
dash-snap-extended-l2-note = При уплотнении диск перезаписывается с расширенными записями L2.
dash-raw-hint = Эта ВМ загружается с сырого диска хоста: снимки, уплотнение и изменение размера для неё недоступны.
settings-vm-disk-cache = Кэш диска
cfg-disk-cache-default = По умолчанию
cfg-disk-cache-writeback = Отложенная запись (writeback)
cfg-disk-cache-none = Без кэша
cfg-disk-cache-unsafe = Небезопасный
cfg-disk-cache-note = Режим кэша системного диска. Небезопасный режим не сбрасывает данные из кэша хоста на диск и может повредить файловую систему гостя при потере питания; для него требуется подтверждение. Режимы с кэшированием могут требовать движок, который их поддерживает.
settings-vm-disk-cache-windows = В Windows с текущими движками работает только режим по умолчанию — остальным режимам нужен движок с поддержкой win32-native-aio.
act-vm-disk-cache-saved = Кэш диска сохранён — применится при следующем запуске.
act-vm-disk-cache-saved-log = Кэш диска сохранён в vm.toml.
act-vm-disk-cache-not-saved = Не удалось сохранить кэш диска: { $error }
act-vm-disk-cache-unsafe-warn = Небезопасный кэш диска требует подтверждения: сбои хоста могут повредить файловую систему гостя.
dash-disk-cache-unsafe-title = Использовать небезопасный кэш диска?
dash-disk-cache-unsafe-desc = Небезопасный кэш пропускает все сбросы со стороны хоста на диск. При потере питания файловая система гостя может быть повреждена. Используйте только если принимаете этот риск.
dash-disk-cache-unsafe-action = Использовать небезопасный кэш
cfg-raw-disk-toggle = Прямой доступ к сырому диску
cfg-raw-disk-tip = Загружать эту ВМ с целого диска хоста или несмонтированного раздела (например, тома APFS Boot Camp) вместо импорта образа. Диск хоста используется как есть.
cfg-raw-disk-path = Путь устройства
cfg-raw-disk-path-placeholder = <path>/device
cfg-raw-disk-probe = Найти сырые диски
cfg-raw-disk-select = Доступные сырые диски
cfg-raw-disk-note = Системные диски, диск портативной папки, смонтированные тома и разделы EFI/MSR/WinRE никогда не предлагаются. Путь устройства можно также ввести вручную.
act-raw-disks-found = Найдено кандидатов в сырые диски: { $count }.
act-raw-disks-probe-failed = Не удалось найти сырые диски: { $error }
act-raw-disks-probe-failed-log = Не удалось найти сырые диски: { $error }
disk-raw-unsupported = Сырые диски хоста не имеют образа qcow2: снимки, уплотнение и изменение размера неприменимы.
act-compacted-l2-log = На сжатом диске включены расширенные записи L2.

# --- Автоматическая установка (только Recovery) ---
cfg-autoinstall = Устанавливать macOS автоматически в Recovery
cfg-autoinstall-tip = Reims Studio загружает Recovery, стирает диск и запускает установку из офлайн-терминала, а затем передаёт управление на Setup Assistant для ручного завершения.
cfg-autoinstall-sla = Подтверждаю условия лицензионного соглашения Apple для автоматической установки
cfg-autoinstall-sla-tip = Обязательно: автоматическая установка принимает условия лицензии Apple от вашего имени для запуска установки.
cfg-autoinstall-lang = Язык гостя (Recovery)
cfg-autoinstall-lang-tip = Тег языка, выбираемый в Recovery (по умолчанию en-US). Ввод в гостя всегда использует американскую раскладку, поэтому скрипт на другом языке может набираться с ошибками.
cfg-provision = Создавать учётную запись гостя офлайн
cfg-provision-tip = Reims Studio создаёт provisioning-образ для одного запуска, создающий учётную запись гостя при установке, а затем стирает его. Пароль нигде не сохраняется.
cfg-provision-note = Учётная запись создаётся офлайн до Setup Assistant; имя и пароль вы выбираете здесь.
cfg-provision-full-name = Полное имя
cfg-provision-full-name-placeholder = например, Иван Петров
cfg-provision-account = Имя учётной записи
cfg-provision-account-placeholder = например, ivan (строчными)
cfg-provision-password = Пароль
cfg-provision-password-placeholder = Пароль гостя (минимум 4 символа)
cfg-provision-appearance = Оформление
cfg-provision-appearance-auto = Авто
cfg-provision-appearance-light = Светлое
cfg-provision-appearance-dark = Тёмное
cfg-provision-appearance-tip = Оформление, которое скрипт provisioning применит при создании учётной записи.
cfg-provision-sla = Подтверждаю условия лицензионного соглашения Apple для офлайн-создания учётной записи
cfg-provision-sla-tip = Обязательно: офлайн-provisioning создаёт учётную запись на условиях лицензии Apple, принятых здесь.
dash-autoinstall-eyebrow = Автоматическая установка
dash-autoinstall-title = Автоматическая установка (Recovery)
dash-autoinstall-not-configured = Автоматическая установка для этой ВМ не включена. Включите её выше (или в мастере) и примите условия лицензии.
dash-autoinstall-not-started = Ещё не запущена.
dash-autoinstall-stage-label = Этап
dash-autoinstall-updated-label = Обновлено
dash-autoinstall-pause-reason = Пауза: { $reason }
dash-autoinstall-start = Запустить установку
dash-autoinstall-pause = Пауза
dash-autoinstall-resume = Продолжить
dash-autoinstall-stop = Остановить
dash-autoinstall-status-idle = Ожидание
dash-autoinstall-status-running = Выполняется
dash-autoinstall-status-paused = Приостановлено
dash-autoinstall-status-completed = Завершено
dash-autoinstall-status-failed = Ошибка
dash-autoinstall-status-stopped = Остановлено
act-autoinstall-started = Автоматическая установка запущена.
act-autoinstall-started-log = Запущен воркер автоматической установки для { $name }.
act-autoinstall-paused = Автоматическая установка на паузе.
act-autoinstall-resumed = Автоматическая установка продолжена.
act-autoinstall-stopped = Запрошена остановка автоматической установки.
act-autoinstall-no-config = Автоматическая установка для этой ВМ не включена.
act-autoinstall-sla-required = Сначала примите условия лицензионного соглашения Apple для автоматической установки.
act-autoinstall-vm-stopped = Сначала запустите ВМ: автоматическая установка управляет работающим гостем.
act-autoinstall-no-worker = Воркер автоматической установки не запущен.
act-autoinstall-saved = Настройки автоматической установки сохранены.
act-autoinstall-saved-log = Настройки автоматической установки сохранены.
act-autoinstall-not-saved = Настройки автоматической установки не сохранены: { $error }
act-autoinstall-already-running = Автоматическая установка уже выполняется.
act-autoinstall-no-engine = Для автоматической установки не выбран движок.
act-autoinstall-suspended = Сначала возобновите ВМ или отбросьте сохранённое состояние перед автоматической установкой.
finding-data-paths-stale-warning = Некоторые файлы регистраций по-прежнему указывают на предыдущую папку данных (затронуто файл(ов): { $count }). Перезапуск приложения исправит их автоматически, или выполните: reims-studio --cli data migrate --repair-only
finding-data-migrate-incomplete-warning = В этой папке данных остался маркер незавершённой миграции. Миграция в эту папку не завершилась; продолжите её или удалите папку.
act-guest-window-fullscreen-unsupported = Полноэкранный режим не поддерживается в этой сессии (например, нативная сессия Wayland не даёт доступ к окнам для полноэкранного режима)
act-guest-window-borderless-unsupported = Безрамочный режим не удалось применить в этой сессии (платформа отказала в изменении оформления окна гостя)
act-boot-data-repaired-log = При запуске исправлены пути папки данных: обновлено файл(ов): { $count }.
act-boot-data-repair-failed-log = Исправление путей папки данных пропущено: { $error }
act-boot-migration-incomplete-log = В этой папке есть маркер незавершённой миграции; миграция в неё не завершилась. Папка по-прежнему используется как папка данных.
set-data-eyebrow = Папка данных
set-data-title = Расположение папки данных
set-data-meta = Портативная папка
set-data-current = Текущая папка: { $path }
set-data-vms = Папок виртуальных машин в папке данных: { $count }
set-data-note = Перемещение копирует всю портативную папку (движки, ВМ, кэши и настройки) в новое расположение и исправляет сохранённые там абсолютные пути. Из текущей папки ничего не удаляется, если вы не попросите об этом ниже.
set-data-dest-label = Новая папка
set-data-dest-placeholder = Путь к новой папке данных
set-data-browse = Обзор…
set-data-move = Переместить папку данных…
set-data-running = Перемещение… скопировано { $done } из { $total }.
set-data-cancel = Отменить перемещение
set-data-delete-old = Удалять данные старой папки после успешного перемещения
set-data-delete-old-note = По умолчанию выключено. Когда включено, в текущей папке остаётся только исполняемый файл; её данные удаляются после проверки перемещения. Эта сборка не может удалить работающий исполняемый файл.
set-data-delete-old-confirm = Удалить данные старой папки после перемещения? Копия в новой папке сначала проверяется; виртуальные машины и настройки этой папки будут удалены.
set-data-delete-old-yes = Удалить старые данные
set-data-delete-old-no = Сохранить старые данные
set-data-done = Перемещение завершено. Закройте Reims Studio и запустите его из новой папки ({ $path }), чтобы продолжить там.
set-data-done-cleaned = Данные старой папки удалены.
set-data-done-warnings = Предупреждений при перемещении: { $count }. См. журнал.
act-data-migrate-no-dest = Сначала выберите папку назначения.
act-data-migrate-vm-running = Остановите запущенную виртуальную машину перед перемещением папки данных.
act-data-migrate-started-log = Начата миграция папки данных: { $src } → { $dst }
act-data-migrate-done-log = Миграция папки данных завершена: файл(ов): { $files }, байт: { $bytes } скопировано в { $dst }.
act-data-migrate-failed = Не удалось переместить папку данных: { $error }
act-data-migrate-failed-log = Миграция папки данных не удалась: { $error }
act-data-migrate-cancelled = Перемещение папки данных отменено. В папке назначения остался маркер незавершённой миграции, и миграцию можно продолжить.
act-data-migrate-cancelled-log = Миграция папки данных отменена.
act-data-migrate-cancelling = Отмена перемещения папки данных…
# Guest tools switch (per VM)
cfg-guest-tools = Гостевые инструменты
cfg-guest-tools-tip = Устанавливает агент буфера обмена и вспомогательные утилиты в гостевой системе и поддерживает их в актуальном состоянии. Выключите, чтобы остановить автоматику; уже установленные файлы останутся.
settings-vm-guest-tools = Гостевые инструменты
settings-vm-guest-tools-note = Включено по умолчанию. Выключение прекращает раздачу инструментов и обновлений; из гостевой системы ничего не удаляется. Применяется при следующем запуске.
act-vm-guest-tools-saved = Настройка гостевых инструментов сохранена — применится при следующем запуске.
act-vm-guest-tools-saved-log = Настройка гостевых инструментов сохранена в vm.toml.
act-vm-guest-tools-not-saved = Не удалось сохранить настройку гостевых инструментов: { $error }
dash-guest-tools-off = Гостевые инструменты выключены
dash-guest-tools-off-hint = Для этой ВМ инструменты и обновления не раздаются. Уже установленный агент продолжает работать; включите гостевые инструменты, чтобы управлять им.
act-guest-agent-reinstall-disabled = Гостевые инструменты для этой ВМ выключены; включите их перед переустановкой агента.
act-bridge-folder-tools-overlap-log = Общая папка { $id } пересекается с каталогом guest-tools и не смонтирована: гость не должен иметь возможности подменить инструменты, которые выполняет.

act-stream-failed = Сбой Stream-сессии: { $error }
act-stream-waiting-login = Ожидание входа в macOS: переключитесь в Mac mode и войдите
act-stream-suspend-refused = Приостановка недоступна, пока активна Stream-сессия. Сначала остановите виртуальную машину.
# --- Host integration ---

set-host-integration-eyebrow = Интеграция с системой
set-host-integration-title = Изменения на стороне системы
set-host-integration-meta = Изменения вне портативной папки
set-host-integration-note = Изменения на стороне системы, внесённые Reims Studio (автозапуск, права и подобное), записываются в host-mutations.json, чтобы очистка удаляла только созданное этим лаунчером.
set-host-integration-refresh = Обновить
set-host-integration-loading = Проверка записанной интеграции с системой…
set-host-integration-empty = Записей об интеграции с системой нет.
set-host-integration-summary = Можно удалить: { $removable }; пропущено: { $skipped }.
set-host-integration-cleanup-action = Очистить интеграцию с системой
set-host-integration-running = Очистка интеграции с системой…
set-host-integration-confirm-note = Удалить перечисленные ниже записанные изменения на стороне системы? Удаляются только записи, принадлежащие манифесту; это действие нельзя отменить. Остановите запущенные VM перед очисткой.
set-host-integration-confirm-cancel = Отмена
set-host-integration-confirm-apply = Удалить записанные изменения
set-host-integration-report = Очистка завершена: удалено { $removed }, уже отсутствовало { $already_absent }, пропущено { $skipped }, ошибок { $failed }.
set-host-integration-report-failed = Некоторые записи не удалось удалить. Подробности в журнале.
set-host-integration-status-applied = Применено
set-host-integration-status-present = Присутствует
set-host-integration-status-missing = Отсутствует
set-host-integration-status-stale = Устарело
set-host-integration-status-failed = Ошибка
set-host-integration-error = Не удалось проверить интеграцию с системой: { $error }
act-host-integration-load-failed = Не удалось загрузить интеграцию с системой: { $error }
act-host-integration-load-failed-log = не удалось загрузить интеграцию с системой: { $error }
act-host-integration-clean-failed = Не удалось очистить интеграцию с системой: { $error }
act-host-integration-clean-failed-log = не удалось очистить интеграцию с системой: { $error }
act-host-integration-nothing = Очищать нечего.
act-host-integration-cleaned = Интеграция с системой очищена: удалено { $removed }, пропущено { $skipped }, уже отсутствовало { $already_absent }.
act-host-integration-cleaned-with-failures = Очистка интеграции с системой завершилась с ошибками: удалено { $removed }, пропущено { $skipped }, ошибок { $failed }.
act-host-integration-cleaned-log = интеграция с системой очищена: удалено { $removed }, пропущено { $skipped }, уже отсутствовало { $already_absent }
# --- Apps page and Stream views ---
page-apps = Приложения
apps-title = Библиотека приложений
apps-subtitle = Устанавливайте приложения и открывайте их в этой виртуальной машине.
apps-refresh = Обновить
apps-refresh-tooltip = Перезагрузить список приложений из гостя
apps-install = Установить…
apps-install-tooltip = Установить в гостя .dmg, .pkg или .app
apps-install-title = Установка приложения
apps-install-busy = Ещё одна операция с приложением выполняется. Попробуйте, когда она завершится.
apps-install-not-connected = Файл { $file } выбран, но установка приложений в госте ещё не подключена. В виртуальную машину ничего не отправлено.
apps-refresh-not-connected = Перезагрузка списка приложений из гостя ещё не подключена.
apps-refresh-failed = Не удалось обновить список приложений: { $error }
apps-actions-not-connected = Открытие приложений и управление ими станут доступны после подключения гостевой службы приложений.
apps-count =
    { $count ->
        [one] { $count } приложение
        [few] { $count } приложения
        [many] { $count } приложений
       *[other] { $count } приложений
    }
apps-search-placeholder = Поиск приложений
apps-search-empty = Нет приложений по запросу «{ $query }».
apps-search-clear = Очистить поиск
apps-empty-title = Приложения не найдены
apps-empty-body = В /Applications и ~/Applications приложений нет. Установите приложение кнопкой «Установить…» или проверьте актуальность guest tools.
apps-loading = Загрузка приложений из гостя…
apps-badge-running = Запущено
apps-badge-installing = Установка…
apps-badge-failed = Ошибка
apps-action-open = Открыть
apps-action-show = Показать
apps-action-uninstall = Удалить…
apps-tile-window-count =
    { $count ->
        [one] { $count } окно
        [few] { $count } окна
        [many] { $count } окон
       *[other] { $count } окон
    }
apps-tile-installing-name = Установка { $name }…
apps-tile-removing-name = Удаление { $name }…
apps-error-inline = { $error }
apps-dismiss-error = Скрыть
apps-view-label = Вид
apps-view-window-tooltip = Классическое окно движка с экраном macOS
apps-view-app-windows-tooltip = Каждое окно гостевого приложения открывается своим окном на хосте
apps-view-mac-mode-tooltip = Весь рабочий стол macOS в одном окне
apps-gate-no-capability-title = Движок не поддерживает окна приложений
apps-gate-no-capability-body = Установленный пакет движка не заявляет возможность window-stream. Установите более новый движок, чтобы использовать App windows.
apps-gate-open-engine = Открыть движки
apps-gate-start-stream-title = Запуск в Stream
apps-gate-start-stream-body = Эта ВМ использует профиль Window. Запуск в Stream включает App windows и сохраняет Stream как предпочтительный вид.
apps-gate-start-stream = Запустить в Stream
apps-gate-needs-stream-title = Для App windows нужен профиль Stream
apps-gate-needs-stream-body = ВМ запущена в профиле Window. Переключение на Stream перезапустит виртуальную машину.
apps-gate-switch-stream = Переключить на Stream…
apps-gate-vm-stopped-title = Виртуальная машина не запущена
apps-gate-vm-stopped-body = Запустите ВМ в Stream, чтобы открывать приложения и управлять ими.
apps-gate-session-title = App windows не подключены
apps-gate-session-body = Виртуальная машина запущена без сеанса окон приложений. Перезапустите её, чтобы подключить сеанс.
apps-gate-login-title = Ожидание входа в macOS
apps-gate-login-body = Для App windows нужен вошедший пользователь macOS, а ВМ находится на экране входа. Переключитесь в Mac mode и войдите один раз или настройте автоматический вход при подготовке ВМ.
apps-gate-login-auto-note = Подготовка ВМ включает автоматический вход; для этой ВМ войдите один раз в Mac mode.
apps-gate-stream-failed-title = Поток дисплея не подключён
apps-gate-stream-failed-body = Перезапустите виртуальную машину, чтобы снова запустить поток дисплея.
apps-gate-agent-title = Гостевой агент не отвечает
apps-gate-agent-body = Убедитесь, что ВМ завершила загрузку, guest tools включены, а гостевой агент актуален. Затем нажмите «Обновить».
apps-gate-paused-note = ВМ на паузе. Открытие приложения или «Обновить» разбудит её.
apps-gate-mac-mode-note = Вы в Mac mode. Переключитесь в App windows, чтобы видеть каждое приложение отдельным окном хоста.
view-profile-label = Профиль отображения
view-profile-window = Window
view-profile-stream = Stream
view-preferred-label = Предпочтительный вид при запуске
view-preferred-window = Window
view-preferred-app-windows = App windows
view-preferred-mac-mode = Mac mode
view-pref-saved = Предпочтительный вид сохранён
view-pref-saved-log = Предпочтительный вид сохранён в vm.toml: { $mode }
view-preferred-note-running = Сохранено. Новый профиль отображения применится при следующем запуске ВМ.
view-preferred-restart-now = Перезапустить…
view-restart-required = Перезапустите ВМ, чтобы применить новый профиль отображения.
view-switch-restart-title = Перезапустить для смены профиля отображения?
view-switch-restart-body = Переключение между Window и Stream перезапускает виртуальную машину. Запущенные приложения закроются. Диск и файлы сохранятся.
view-switch-restart-to-stream = Перезапустить в Stream
view-switch-restart-to-window = Перезапустить в Window
view-mode-switched-app-windows = Включён вид App windows
view-mode-switched-mac-mode = Включён вид Mac mode
stream-status-session = Сеанс App windows
stream-status-stopped = Остановлено
stream-status-connecting = Подключение…
stream-status-connected = Подключено
stream-status-paused = Пауза
stream-status-paused-idle = Пауза (простой)
stream-status-waking = Пробуждение…
stream-status-hibernating = Гибернация…
stream-status-hibernated = В гибернации
stream-status-reconnecting = Переподключение…
stream-status-stale-windows = Список окон устарел
stream-status-waiting-login = Ожидание входа в macOS
stream-status-failed = Поток дисплея завершился с ошибкой
stream-status-stopping = Остановка…
stream-status-fps = { $fps } кадр/с
stream-status-windows =
    { $count ->
        [one] { $count } окно
        [few] { $count } окна
        [many] { $count } окон
       *[other] { $count } окон
    }
stream-step-starting = Запуск ВМ…
stream-step-connecting = Подключение к потоку дисплея…
stream-step-syncing = Ожидание первого кадра…
stream-step-hibernating = Сохранение памяти ВМ на диск…
stream-step-resuming = Восстановление памяти ВМ…
stream-step-waiting-login = Ожидание входа в macOS…
stream-status-manual-pause = Приостановить
stream-status-resume = Продолжить
stream-pause-tooltip = Приостановить гостя командой QMP stop; пробуждается при вводе
stream-retry = Повторить
stream-switch-mac-login = Переключиться на Mac mode
stream-capability-supported = поддерживается
stream-capability-absent = не поддерживается
stream-notice-no-aqua-session = macOS на экране входа. Для App windows нужен вошедший пользователь; переключитесь в Mac mode для входа или включите автоматический вход.
stream-notice-aqua-session-ready = Вход выполнен; окна приложений доступны
stream-notice-paused-idle = ВМ приостановлена после простоя без окон приложений.
stream-notice-reconnecting = Поток дисплея потерян; переподключение…
stream-notice-reconnected = Поток дисплея восстановлен
stream-notice-windows-stale = Гость перестал присылать список окон.
stream-notice-windows-fresh = Список окон снова обновляется.
stream-notice-hibernating = Гибернация ВМ…
stream-notice-hibernated = ВМ переведена в гибернацию
stream-notice-wake-by-input = Щёлкните по окну приложения, чтобы разбудить ВМ.
stream-notice-resumed = ВМ возобновлена
power-paused-idle-hint = Пауза после { $minutes } мин без окон приложений
stream-error-no-capability = Этот движок не может запустить профиль Stream (нет возможности window-stream).
stream-error-vnc-auth = Потоку дисплея не удалось аутентифицироваться в ВМ.
stream-error-vnc-protocol = Ошибка протокола потока дисплея.
stream-error-vnc-connect = Не удалось подключиться к потоку дисплея ВМ.
stream-error-qmp = Не удалось подключиться к монитору ВМ.
stream-error-engine-start = Не удалось запустить ВМ в режиме Stream.
stream-error-timeout = Поток дисплея не стал готов вовремя.
stream-error-notice = Поток окон приложений: { $error }
set-stream-eyebrow = Дисплей
set-stream-title = App windows
set-stream-no-vm = Создайте виртуальную машину, чтобы изменить настройки окон приложений.
set-stream-headless-res = Максимальное разрешение headless
set-stream-headless-res-note = Верхний предел разрешения экрана macOS в Stream. Большие разрешения требуют больше процессора и памяти. Применяется при следующем запуске.
set-stream-headless-res-option = { $width } × { $height }
set-stream-capability = Возможность движка window-stream: { $state }
act-stream-saved = Настройки окон приложений сохранены
act-stream-saved-log = Настройки окон приложений сохранены в vm.toml.
act-stream-save-failed = Настройки окон приложений не сохранены: { $error }
set-power-eyebrow = Простой и питание
set-power-title = Питание
set-power-idle-pause = Приостанавливать при простое
set-power-idle-pause-note = Приостанавливает гостя, когда нет открытых окон приложений, ввода и активных задач приложений. Действует только в виде App windows.
set-power-delay = Пауза через
set-power-delay-option = { $minutes } мин
set-power-wake = Пробуждение при вводе
set-power-wake-note = Щелчок или ввод в окне приложения возобновляет ВМ с паузы. Это всегда включено.
set-power-scope-note = Пауза при простое действует только в виде App windows; в Mac mode автоматической паузы нет.
set-power-saved = Настройки питания сохранены
set-power-saved-log = Настройки питания сохранены в vm.toml.
set-power-save-failed = Настройки питания не сохранены: { $error }
act-host-integration-cleaned-with-failures-log = очистка интеграции с системой завершилась с ошибками: удалено { $removed }, пропущено { $skipped }, ошибок { $failed }
tray-state-attention = Требуется внимание
stream-launch-needs-stream-profile = Эта виртуальная машина запущена в профиле Window. Переключите её на Stream, чтобы открывать приложения в отдельных окнах.
stream-launch-app-failed = Не удалось открыть { $target }: { $error }
stream-launch-app-not-found = Приложение не найдено в госте: { $target }
stream-launch-app-not-wired = Открытие { $target } появится после подключения реестра приложений.
stream-launch-vm-not-found = Виртуальная машина { $vm } не найдена.
stream-launch-hibernated = { $vm } находится в гибернации. Возобновите её или удалите сохранённое состояние в Reims Studio, прежде чем открывать приложения.
stream-launch-vm-start-failed = Не удалось запустить { $vm } в Stream: { $error }
stream-launch-timeout = Виртуальная машина не успела стать готовой к работе с приложениями.
stream-launch-busy = В очереди слишком много запусков приложений. Повторите попытку чуть позже.
stream-launch-invalid-target = Недопустимый идентификатор приложения или путь к .app: { $target }
tray-notify-launch-failed-title = Reims Studio
tray-notify-launch-failed-body = { $error }
tray-notify-stream-profile-title = Для окон приложений нужен Stream
tray-notify-stream-profile-body = { $vm } запущена в профиле Window. Откройте Reims Studio, чтобы переключить её.
tray-notify-no-capability-title = Для окон приложений нужен более новый движок
tray-notify-no-capability-body = Этот движок не умеет работать в профиле отображения Stream (нет возможности window-stream).
tray-notify-login-required-title = Войдите в macOS
tray-notify-login-required-body = { $vm } ожидает на экране входа macOS. Откройте Reims Studio и переключитесь в режим Mac mode, чтобы войти.
apps-toast-refreshed = Список приложений обновлён
apps-toast-installed = Установлено: { $app }
apps-toast-uninstalled = Удалено: { $app }
apps-toast-launched = Открыто: { $app }
apps-toast-install-started = Установка { $name }…
apps-toast-uninstall-started = Удаление { $app }…
apps-installer-staged-log = Установщик приложения подготовлен в share/.apps-inbox: { $name } ({ $bytes } байт)
apps-installer-cleanup-failed-log = Не удалось удалить папку подготовки установщика { $dir }: { $error }
apps-install-body = Файлы копируются в общую папку гостя, устанавливаются внутри гостя и затем удаляются из общей папки.
apps-install-from-file = Выбрать файл .dmg или .pkg…
apps-install-from-bundle = Выбрать пакет .app…
apps-install-pkg-note = Установка .pkg запускает установщик Apple с правами администратора внутри гостя через помощник пакетов. Делайте это только для доверенных пакетов.
apps-install-pkg-helper-off = Для установки пакетов .pkg нужен помощник пакетов гостя. Сначала включите его в Настройки → App windows.
apps-goto-pkg-helper = Включить в настройках
apps-install-dmg-note = Образы дисков и пакеты .app устанавливаются от имени пользователя гостя без прав администратора; образ монтируется только для чтения и всегда отключается после установки.
apps-install-start = Установить
apps-uninstall-confirm-title = Удалить { $app }?
apps-uninstall-confirm = { $app } будет перемещено в Корзину внутри гостя. Данные пользователя в ~/Library сохранятся.
apps-uninstall-confirm-action = Удалить
apps-tile-pkg-wait = Установка с правами администратора в госте…
apps-action-open-tooltip = Запустить { $app } в госте
apps-action-show-tooltip = Показать окно { $app }
apps-action-uninstall-tooltip = Переместить { $app } в Корзину в госте
apps-updated-now = Только что обновлено
apps-last-refresh = Обновлено { $time }
apps-error-unsupported-arch = Это приложение поддерживает только { $arch }; в госте { $guest_arch }, запустить его нельзя.
apps-error-invalid-path = Файл установщика отклонён: его путь небезопасен.
apps-error-invalid-bundle = Файл не содержит корректного пакета .app.
apps-error-not-found = Приложение не найдено в госте.
apps-error-already-exists = Приложение с тем же именем уже установлено в госте.
apps-error-not-managed = Здесь можно удалять только приложения, установленные через Reims Studio.
apps-error-hash-mismatch = Файл установщика изменился после подготовки для гостя. Попробуйте снова.
apps-error-needs-elevation = Для этой операции нужны права администратора через помощник пакетов гостя. Включите его в Настройки → App windows или проверьте права в госте.
apps-error-needs-accessibility = Агенту гостя нужно разрешение Accessibility в госте, чтобы управлять этим окном.
apps-error-no-aqua-session = В госте никто не вошёл в macOS. Переключитесь в Mac mode для входа или включите автоматический вход.
apps-error-timeout = Операция в госте превысила время ожидания.
apps-error-busy = Гость занят другой операцией. Повторите попытку через мгновение.
apps-error-too-large = Файл слишком большой для установки или результат превысил лимит размера.
apps-error-unsupported = Агент гостя не поддерживает эту операцию. Обновите гостевые инструменты в госте.
apps-error-failed = Операция завершилась ошибкой в госте: { $error }
set-stream-pkg-helper = Разрешить установку .pkg с правами администратора в госте
set-stream-pkg-helper-note = Запускает установщик Apple только для файлов .pkg, подготовленных в общей папке гостя, через узкий помощник внутри корневого демона guest-tools. Требуются актуальные гостевые инструменты. По умолчанию выключено.
set-stream-pkg-helper-status-on = Помощник пакетов активен
set-stream-pkg-helper-status-off = Помощник пакетов выключен
set-stream-pkg-helper-outdated = Гостевые инструменты слишком стары для помощника пакетов. Сначала переустановите гостевые инструменты в ВМ.
shortcuts-eyebrow = Интеграция с системой
shortcuts-title = Ярлыки и типы файлов
shortcuts-meta = Ярлыки приложений и типы установщиков на этом компьютере
shortcuts-note = Ярлыки открывают приложения в виртуальной машине через Reims Studio. Ярлыки и типы файлов записываются в host-mutations.json, поэтому очистка удаляет только созданное лаунчером.
shortcuts-unavailable = Ярлыки хоста недоступны в этой системе.
shortcuts-loading = Проверка ярлыков хоста:
shortcuts-busy = Обновление ярлыков хоста:
shortcuts-failed = Ошибка ярлыков хоста: { $error }
shortcuts-nothing = Нет ярлыков хоста для удаления.
shortcuts-status-none = Ярлыков хоста нет
shortcuts-status-active = Активно: { $count }
shortcuts-status-needs-repair = Требуется восстановление
shortcuts-status-failed = Ошибка
shortcuts-state-off = Не создано
shortcuts-state-active = Активно
shortcuts-state-repair = Требуется восстановление
shortcuts-state-conflict = Конфликт
shortcuts-state-failed = Ошибка
shortcuts-state-unsupported = Недоступно
shortcuts-windows-start = Ярлыки установленных приложений в меню «Пуск»
shortcuts-windows-start-note = Создаёт ярлык в меню «Пуск» для каждого установленного приложения, открывающий его в Reims Studio.
shortcuts-windows-filetypes = Связать .dmg и .pkg с Reims Studio
shortcuts-windows-filetypes-note = Двойной щелчок по образу диска или пакету открывает его в Reims Studio для этой ВМ (только текущий пользователь).
shortcuts-windows-appverb = Добавить «Install in Reims Studio» для папок .app
shortcuts-windows-appverb-note = .app — это папка, а не расширение: добавляет пункт контекстного меню в классическом меню Проводника и срабатывает только для папок, имя которых оканчивается на .app. Регистрируется вместе с ассоциациями .dmg и .pkg.
shortcuts-linux-desktop = Записи рабочего стола для установленных приложений
shortcuts-linux-desktop-note = Записывает одну запись .desktop для каждого установленного приложения, открывающую его в Reims Studio.
shortcuts-linux-mime = Открывать .dmg и .pkg в Reims Studio
shortcuts-linux-mime-note = Регистрирует типы MIME XDG и обработчики по умолчанию; отказывает, если обработчик уже назначен. Требуются xdg-mime и update-mime-database.
shortcuts-linux-launcher-note = При запуске как AppImage или из обёртки Nix ярлыки указывают на этот файл, а не на внутренний исполняемый файл.
shortcuts-per-app-title = Ярлыки приложений в { $vm }
shortcuts-per-app-empty = Для этой ВМ пока нет приложений. Обновите страницу «Приложения» после установки.
shortcuts-per-app-not-installed = Не установлено в этой ВМ
shortcuts-per-app-create = Создать ярлык
shortcuts-per-app-remove = Удалить
shortcuts-repair = Восстановить ярлыки
shortcuts-remove = Удалить все ярлыки
shortcuts-remove-title = Удалить ярлыки хоста?
shortcuts-remove-body = Будут удалены ярлыки меню «Пуск», записи рабочего стола, ассоциации файлов и пункты контекстного меню, созданные Reims Studio. Созданное другими приложениями не затрагивается.
shortcuts-remove-confirm = Удалить ярлыки
shortcuts-applied = Ярлыки хоста обновлены, активно: { $count }.
shortcuts-removed = Удалены ярлыки и записи хоста: { $count }.
shortcuts-repair-done = Ярлыки хоста восстановлены.
shortcuts-saved-log = ярлыки хоста: { $message }
stream-install-invalid = Недопустимый установщик: { $target }
stream-install-failed = Не удалось установить { $target }: { $error }

dash-snap-compress = Сжимать кластеры (zstd)
dash-snap-compress-note = Перезаписывает кластеры со сжатием zstd; только на один запуск, не сохраняется.
act-compacted-status-compressed = Диск сжат (сжатие zstd): освобождено { $reclaimed } ({ $before } -> { $after })
act-compacted-compressed-log = На сжатом диске включено сжатие кластеров zstd.
dash-snap-trim = Освободить место в macOS
dash-snap-trim-hint = Освобождает место внутри запущенной гостевой системы. После этого остановите ВМ и нажмите «Сжать диск», чтобы вернуть место хосту.
dash-snap-trim-busy = Освобождение места в гостевой системе...
dash-snap-trim-unavailable = Служба приложений гостя ещё не подключена.
dash-snap-trim-last = Последняя очистка: освобождено { $trimmed } (было свободно { $free }, { $volume })
dash-snap-trim-last-unsupported = Последняя очистка: том { $volume } нельзя очистить (свободно { $free })
disk-trim-not-running = Запустите ВМ, прежде чем освобождать место в гостевой системе.
disk-trim-no-service = Служба приложений гостя не подключена; дождитесь моста гостя и повторите попытку.
disk-trim-busy = Очистка гостевой системы уже выполняется.
disk-trim-done = Освобождено { $trimmed } в гостевой системе на { $volume } (до очистки свободно { $free }). Остановите ВМ и сожмите диск, чтобы вернуть место хосту.
disk-trim-done-log = очистка гостя: освобождено { $trimmed } на { $volume } (метод { $method }, до очистки свободно { $free })
disk-trim-not-apfs = { $volume } не является томом APFS; очистка поддерживается только для APFS.
disk-trim-unsupported = Гостевой том { $volume } не поддерживает trim; место нельзя освободить через trimspace.
disk-trim-failed = Очистка гостевой системы не удалась: { $error }
disk-trim-failed-log = очистка гостевой системы не удалась: { $error }
vms-remove-installer = Удалить образ установщика...
dash-remove-installer-title = Удалить образ установщика?
dash-remove-installer-desc = Файл installer.img будет удалён, освободится { $size }. Для повторной установки macOS образ установщика понадобится снова.
dash-remove-installer-action = Удалить образ установщика
act-remove-installer-missing = Нет образа установщика для удаления.
act-remove-installer-running = Остановите ВМ, прежде чем удалять образ установщика.
act-remove-installer-suspended = Возобновите или удалите состояние сна, прежде чем удалять образ установщика, с которым оно было сохранено.
act-remove-installer-detach-failed = Не удалось отсоединить установщик: { $error }
act-remove-installer-image-failed = Не удалось удалить образ установщика: { $error }
act-remove-installer-failed-log = удаление образа установщика не удалось: { $error }
act-remove-installer-done = Образ installer.img удалён, освобождено { $size }.
act-remove-installer-already = Образ установщика уже удалён.
act-remove-installer-done-log = образ установщика удалён из { $path } (освобождено { $size })
