# Reims Studio — español.
# Mismo conjunto de claves que en.ftl (la prueba de integridad lo exige).

# --- App chrome ---

nav-exit = Salir
nav-exit-tooltip = Cerrar Reims Studio
page-setup = Configuración
page-dashboard = Máquina virtual
page-engine = Motor
page-settings = Ajustes
page-about = Acerca de
page-vms = Máquinas
vms-summary = { $count } VM · { $running } en ejecución · { $disk } en disco
vms-summary-empty = Aún no se ha analizado ninguna VM
vms-loading = Cargando…
vms-refresh = Actualizar
vms-new-vm = Nueva VM
vms-empty-title = Aún no hay VM
vms-empty-hint = Crea tu primera VM para empezar.
vms-create-first = Crear VM
vms-only-active-hint = Esta es tu única VM por ahora. Las máquinas nuevas aparecen aquí después de que la configuración las crea.
vms-scan-failed-title = No se pudo analizar la carpeta de VM
vms-scan-failed = No se pudo analizar la carpeta de VM: { $error }
vms-active = Activa
vms-state-broken = Rota
vms-state-missing-config = Configuración faltante
vms-running-elsewhere = En ejecución en otro lugar
vms-uptime = Tiempo activo { $time }
vms-disk-line = Disco: { $actual } usados
vms-disk-line-full = Disco: { $actual } usados de { $virtual } · { $count } instantáneas
vms-warning-mac = La misma dirección MAC que otra VM
vms-warning-port = El puerto del host { $port } también lo reenvía otra VM
vms-warning-installer = El instalador está adjunto pero falta installer.img
vms-warning-name-mismatch = El nombre de la configuración no coincide con esta carpeta
vms-warning-engine-missing = El paquete del motor no está instalado
vms-warning-engine-garbage = El id del motor registrado no es válido
vms-engine-catalog-hint = El motor está en el catálogo: instálalo en la página Motor
vms-suspended-hint = Esta VM está suspendida. Reanúdala desde el panel tras cambiar a ella (el cambio llega en una fase posterior).
vms-images = Imágenes
vms-settings = Ajustes de la VM
vms-more = Más acciones
vms-open-folder = Abrir carpeta
vms-create-snapshot = Crear instantánea…
vms-active-delete-note = La VM activa se elimina desde el panel, no aquí.
vms-active-manage = Gestiona la VM activa desde el panel.
vms-img-system = Disco del sistema
vms-img-installer = Instalador
vms-img-boot = Arranque (OpenCore)
vms-img-firmware = Firmware (OVMF)
vms-img-missing = Faltante
vms-img-overlay = overlay
vms-img-meta-only = Detalles no disponibles: solo se muestran los tamaños de archivo
vms-snapshots = Instantáneas
vms-prepare-installer = Preparar instalador…
vms-delete-desc = La VM { $name }, su disco y su estado guardado se eliminarán permanentemente. Esto no se puede deshacer.
vms-clone = Clonar…
vms-clone-title = Clonar { $name }
vms-clone-desc = Se creará una copia de { $name } como una capa sobre su disco. El disco de origen se vuelve de solo lectura mientras exista el clon, así que mantén detenida la VM de origen. El clon obtiene una nueva dirección MAC y puertos; es posible que el invitado te pida iniciar sesión en los servicios de nuevo.
vms-clone-action = Clonar
vms-clone-name-label = Nombre de la nueva VM
vms-clone-installer = Expulsa el instalador antes de clonar: no se puede clonar una VM con el instalador adjunto.
vms-cloned = VM { $name } clonada desde { $source }.
vms-storage-move-action = Mover almacenamiento…
vms-storage-move-title = Mover almacenamiento de { $name }
vms-storage-move-desc = Copia el disco y la imagen del instalador de la VM a otra carpeta, los verifica, cambia la VM a la nueva carpeta y elimina las copias antiguas. La VM permanece detenida mientras tanto.
vms-storage-move-current = Almacenamiento actual: { $path }
vms-storage-move-use-default = Usar predeterminada
vms-storage-move-target = Los archivos se copiarán a { $path }
vms-storage-move-note = Solo se mueven disk.qcow2 e installer.img. vm.toml, OpenCore, el firmware, los tokens y la imagen de aprovisionamiento permanecen en la carpeta de la VM; las futuras descargas del instalador usan la caché installers de la nueva carpeta.
vms-storage-move-start = Mover archivos
vms-storage-move-running = Copiando archivos: { $done } de { $total }
vms-storage-move-cancel = Cancelar movimiento
vms-storage-move-cancelling = Cancelando el movimiento de almacenamiento…
vms-storage-move-cancelled = Movimiento cancelado; la VM sigue usando su carpeta anterior.
vms-storage-move-done = Archivos de { $name } movidos ({ $bytes }) a { $path }.
vms-storage-move-failed = Error al mover el almacenamiento: { $error }
vms-storage-move-blocked-run = Detén la VM antes de mover su almacenamiento.
vms-storage-move-blocked-suspend = Reanuda o descarta el estado suspendido antes de mover el almacenamiento.
vms-storage-move-blocked-raw = Una VM con raw-passthrough no tiene imagen de disco del lanzador que mover.
settings-vm-storage-change = Cambiar carpeta de almacenamiento…
settings-vm-storage-note = Mueve disk.qcow2 e installer.img a otra carpeta; la configuración y el firmware permanecen en la carpeta de la VM.
vms-started = VM { $name } iniciada.
vms-stopped = VM { $name } detenida.
vms-deleted = VM { $name } eliminada.
vms-installer-prepared = Instalador preparado para { $name }.
vms-not-found = No se encontró la VM { $name }: actualiza la lista.
vms-already-running = La VM { $name } ya está en ejecución.
vms-conflict = La VM { $name } comparte un proceso con la VM activa; las acciones se han denegado.
vms-not-running = La VM { $name } no está en ejecución.
vms-start-broken = No se puede iniciar { $name }: { $reason }
vms-start-needs-engine = No se puede iniciar { $name }: su paquete del motor no está instalado.
vms-start-missing-files = No se puede iniciar { $name }: faltan su disco del sistema o su imagen de arranque.
vms-start-blocked-installer = No se puede iniciar { $name }: el instalador está adjunto pero falta installer.img. Usa Preparar instalador… en la sección Imágenes.
action-kind-doctor = Comprobación del equipo
action-kind-catalog = Actualización del catálogo
action-kind-install = Instalación del motor
action-kind-vm = Creación de la VM
action-kind-launch = Arranque de la VM
action-kind-restart = Reinicio de la VM

# --- Setup wizard frame ---

setup-title = Configurar Reims Studio
setup-subtitle = VM portátil con macOS
setup-step-of = Paso { $current } de { $total }
step-welcome = Bienvenido
step-doctor = Comprobar este equipo
step-engine = Elegir un motor
step-configure = Configurar el sistema invitado
step-install = Instalar macOS
rail-done = Hecho
rail-in-progress = En curso
rail-pending = Pendiente
action-back = Atrás
action-run-checks = Ejecutar comprobaciones
action-continue = Continuar
action-create-vm = Crear VM y continuar
action-continue-installer = Continuar al instalador de macOS
action-open-dashboard = Abrir el panel
action-skip-setup = Omitir configuración

continue-doctor-running = Las comprobaciones del equipo aún están en curso.
continue-doctor-first = Ejecuta primero las comprobaciones del equipo.
continue-doctor-blockers = Corrige primero las comprobaciones bloqueantes.
continue-doctor-ack = Confirma los hallazgos de aviso para continuar.
continue-engine-first = Descarga e instala primero el motor seleccionado.
continue-vm-creating = Creando la VM…
continue-guest-settings = Termina los ajustes del sistema invitado antes de continuar.
continue-macos-unsupported = El instalador incluido no puede instalar macOS { $version}; la familia más reciente compatible es { $newest }.
continue-macos-too-new = macOS { $version } solo funciona en Macs con Apple Silicon, así que no puede ejecutarse en esta VM Intel; la familia más reciente compatible es { $newest }.
continue-macos-build-online = La compilación { $version } solo se puede instalar desde una imagen de instalación sin conexión; la familia más reciente compatible es { $newest }.
continue-installer-preparing = Preparando el instalador de macOS…
continue-vm-starting = Arrancando la máquina virtual…
continue-installer-failed = El instalador falló. Pulsa Reintentar instalador para intentarlo de nuevo.
continue-qemu-waiting = Esperando a que arranque QEMU…
continue-vm-failed = La VM no arrancó. Pulsa Iniciar VM para intentarlo de nuevo.

# --- Welcome step and the language picker ---

welcome-title = Bienvenido a Reims Studio
welcome-greeting = ¡Hola!
welcome-body-lead = Ejecuta macOS Tahoe en Windows y Linux sin compilar nada.
welcome-body-detail = El lanzador comprueba tu equipo, descarga un motor verificado, adjunta el instalador de macOS y arranca la VM. La única descarga que debes hacer tú es macOS en sí.
welcome-body-note = No se descarga nada hasta que elijas un motor.
language-title = Idioma
language-subtitle = Elige un idioma. Puedes cambiarlo luego en los Ajustes.
language-search-placeholder = Buscar idiomas…
language-system = Sistema
language-follow-system = Usar el idioma del sistema
language-system-unsupported = Tu idioma del sistema ({ $tag }) aún no está disponible.
language-no-match = Ningún idioma coincide con «{ $query }».
language-saved = Idioma actualizado.
language-not-saved = El idioma no se guardó: { $error }
appearance-not-saved = La apariencia no se guardó: { $error }

# --- Floating update card ---

update-available = Actualización disponible
update-pill = Actualización v{ $version }
update-available-body = La versión { $version } está disponible. Tienes la v{ $current }.
update-download = Descargar
update-downloading = Descargando v{ $version }
update-progress = { $done } / { $total } · { $rate }/s
update-progress-done = { $done } descargados · { $rate }/s
update-ready = Actualización lista
update-ready-body = La versión { $version } está descargada y verificada.
update-restart-install = Reiniciar para instalar
update-failed = La actualización falló
update-retry = Reintentar
update-cancel = Cancelar
update-collapse = Contraer tarjeta de actualización
update-dismiss = Descartar actualización
github-star = Marcar con estrella en GitHub
github-starred = Con estrella ✓
github-star-title = ¿Te gusta Reims Studio?
github-star-body = Marca el proyecto con una estrella en GitHub: ayuda a otros a encontrarlo.
github-star-later = Más tarde
github-star-dismiss = Cerrar
engine-update-available = Actualización del motor disponible
engine-update-available-body = Una compilación de motor { $channel } más reciente, { $new }, está disponible. Esta VM usa { $current }.
engine-update-ready-body = La compilación de motor { $channel } { $new } está descargada y lista para aplicarse.
engine-update-install = Actualizar motor
engine-update-apply = Aplicar actualización
engine-update-view = Ver compilación
engine-update-dismiss = Descartar actualización del motor
engine-update-collapse = Contraer el aviso de actualización del motor
engine-update-expand = Expandir el aviso de actualización del motor
engine-update-meta = Compilada el { $date } · { $size }
engine-update-running-note = La VM está en ejecución: primero termina la descarga; la aplicación espera a que se detenga.
engine-update-suspended-note = Esta VM tiene un estado suspendido: reanúdalo o descártalo antes de aplicar el nuevo motor.

# --- Doctor fix help modal ---

help-steps = Pasos
help-docs = Documentación oficial
help-close = Cerrar

# --- Settings: appearance ---

settings-appearance-eyebrow = Preferencias
settings-appearance-title = Apariencia
appearance-note = Los modos oscuro y claro comparten las mismas variables de diseño de shadcn, por lo que el diseño nunca cambia bruscamente.
appearance-light = Tema claro
appearance-dark = Tema oscuro
appearance-system = Tema del sistema
appearance-following = Se sigue el tema de tu sistema ({ $mode }).
appearance-current = Actualmente: { $mode }.
appearance-mode-light = Claro
appearance-mode-dark = Oscuro
appearance-base-color = Color base
appearance-accent = Acento: { $accent }
appearance-accent-label = Acento
appearance-accent-none = ninguno
appearance-radius = Radio de esquinas
appearance-autoupdate = Comprobar actualizaciones automáticamente
appearance-autoupdate-note = Desde GitHub Releases; al instalarlas se reinicia el lanzador.
appearance-update-channel = Canal de actualización del lanzador
appearance-update-channel-note = Stable sigue las versiones publicadas; Alpha y Dev, las versiones preliminares de GitHub.
app-update-channel-stable = Stable
app-update-channel-alpha = Alpha
app-update-channel-dev = Dev
engine-updates-title = Actualizaciones del motor
engine-updates-note = Ofrecer compilaciones de motor más recientes de los canales seleccionados. Hoy solo se publica Master; los demás canales surtirán efecto cuando publiquen. Desmarcar todos los canales desactiva las ofertas de actualización del motor.
engine-channel-master = Master
engine-channel-development = Development
engine-channel-patched = Patched
appearance-tray = Ocultar en la bandeja del sistema al cerrar la ventana
appearance-tray-note = Cerrar la ventana la oculta en la bandeja del sistema (donde la ocultación real no está disponible, la minimiza en la barra de tareas); el lanzador sigue en ejecución.
cfg-shell-eyebrow = Shell
cfg-shell-title = Bandeja e inicio
cfg-autostart-app = Iniciar al iniciar sesión (oculto)
cfg-autostart-app-note = Crea un acceso en Inicio (Windows) o una entrada de inicio automático (Linux) que abre Reims Studio con --background, oculto en la bandeja.
cfg-autostart-app-note-no-tray = Sin un icono en la bandeja, o donde no esté disponible el ocultamiento real, la ventana permanece visible en lugar de ocultarse en la bandeja.
cfg-autostart-vm = Iniciar la VM al abrir la app
cfg-autostart-vm-note = Una vez por inicio, en el panel: inicia la VM o la reanuda si está suspendida.
appearance-on = Sí
appearance-off = No
appearance-saved = Apariencia guardada.

# --- Setup: Doctor step ---

doctor-eyebrow = Diagnóstico
doctor-title = Comprobación del equipo
doctor-meta = Comprobaciones reales del equipo
doctor-badge-complete = Comprobaciones completas
doctor-badge-not-run = Comprobaciones no ejecutadas
doctor-checking = Comprobando este equipo...
doctor-probes-hint = Las comprobaciones del equipo pueden tardar unos segundos.
doctor-not-run-title = Las comprobaciones aún no se han ejecutado.
doctor-not-run-hint = Pulsa Ejecutar comprobaciones en el paso anterior.
doctor-blockers =
    { $count ->
        [one] { $count } bloqueo
       *[other] { $count } bloqueos
    }
doctor-warnings =
    { $count ->
        [one] { $count } aviso
       *[other] { $count } avisos
    }
doctor-passed = { $count } superadas
doctor-apply-fix = Aplicar corrección: { $title }
doctor-how-to-fix = Cómo corregirlo
doctor-restart = Reiniciar el equipo
doctor-restart-confirm = Haz clic otra vez para confirmar el reinicio
doctor-ack-body = Los hallazgos de aviso necesitan tu confirmación para continuar.
doctor-ack-label = Entiendo los hallazgos de aviso
doctor-best-effort = Algunos datos del equipo son aproximados; los bloqueos siempre se aplican.
doctor-rerun = Volver a comprobar

# --- Setup: Engine step ---

engine-empty-title = Aún no hay compilaciones del motor
engine-empty-hint = Descarga el índice publicado desde GitHub y luego elige una compilación para este equipo.
engine-empty-action = Descargar desde GitHub
engine-none-channel = Aún no se ha publicado ninguna compilación para este canal. Actualiza desde GitHub o elige otro canal.
engine-cancel-download = Cancelar descarga
engine-download-failed = La descarga falló
engine-retry-install = Reintentar instalación
engine-installed = Instalado
engine-download-install = Descargar e instalar
engine-ai-summary = Resumen de IA
engine-no-changelog = Aún no se ha publicado el registro de cambios.
engine-meta-line = ABI { $abi } · macOS { $range } · { $size }
kv-channel = Canal
kv-host = Equipo anfitrión
kv-built = Compilado
kv-source-commit = Commit de origen
kv-qemu-commit = Commit de QEMU
engine-history = Historial de commits
engine-copy-url = Copiar URL de descarga
engine-open-release = Abrir la página de GitHub Releases
engine-select-hint = Selecciona una compilación para ver sus detalles.
engine-eyebrow = Selección del motor
engine-title = Elegir un motor
engine-meta = Versión publicada en GitHub
engine-refresh = Actualizar desde GitHub
engine-source-remote = Origen: versión publicada en GitHub
engine-source-cached = Origen: caché local
engine-source-none = Origen: ninguno
action-copy = Copiar
channel-help-master = Revisión fijada del proyecto original — el canal predeterminado y conservador.
channel-help-development = Revisiones fijadas más recientes del proyecto original, con las últimas correcciones de WHPX e iGPU (bajo solicitud).
channel-help-patched = Proyecto original fijado más correcciones del mantenedor procedentes de `patches/*.patch` (bajo solicitud).

# --- Setup: Configure step ---

cfg-eyebrow = Invitado
cfg-title = Configurar la VM
cfg-meta = Los valores predeterminados funcionan
cfg-system-title = Sistema
cfg-hardware-title = Hardware
cfg-guest-title = Herramientas del invitado y automatización
cfg-name = Nombre
cfg-name-placeholder = nombre de la VM
cfg-version-question = ¿Qué versión de macOS vas a instalar?
cfg-installer-source = Origen del instalador
cfg-kind-online = En línea
cfg-kind-offline = Sin conexión
cfg-kind-custom = Imagen personalizada
cfg-kind-existing = Disco existente
cfg-online-note = Descarga la imagen de recuperación de Apple (~1 GB). La versión más reciente de macOS se descarga durante la instalación.
cfg-offline-note = Descarga el instalador COMPLETO de macOS { $version } (13-20 GB) para que la VM se instale sin red. La imagen permanece en la carpeta portátil.
cfg-custom-note = Usa una imagen que ya tienes. No se descarga nada: indica abajo la ruta a un DMG o a una imagen sin procesar.
cfg-existing-note = Usa una imagen de disco que ya tienes (qcow2, raw o VMDK). Se convierte a qcow2 en la carpeta de la VM; tu archivo original no se modifica y no se descarga nada.
cfg-existing-path = Ruta del disco existente
cfg-existing-path-placeholder = <path>/to/disk.qcow2
cfg-image-path = Ruta de la imagen
cfg-image-path-placeholder = <path>/to/installer.dmg
cfg-storage-label = Carpeta de almacenamiento
cfg-storage-placeholder = Predeterminada (dentro de la carpeta de datos)
cfg-storage-browse = Elegir carpeta…
cfg-storage-browse-failed = No hay selector de carpetas disponible aquí; escribe la ruta de la carpeta en el campo.
cfg-storage-note = Los archivos grandes de la VM (disco del sistema, imagen del instalador y descargas del instalador) se guardan en { $path }. Déjalo vacío para mantenerlos en la carpeta de datos.
cfg-created-title = VM creada. Qué hacer en Recuperación de macOS:
recovery-steps = En Recuperación de macOS: abre Utilidad de Discos, borra el disco QEMU HARDDISK Media más grande (~137 GB) como APFS, sal de Utilidad de Discos, elige Reinstalar macOS y selecciona el nuevo Macintosh HD.
recovery-note = El macOS Base System bloqueado de 2,5 GB es el instalador en sí, no el destino de la instalación; el disco de ~134 MB es OpenCore. El lanzador no puede formatear el disco del invitado: macOS aún no está en ejecución.
cfg-network-title = Accesible desde este equipo y tu red
cfg-fwd-ssh = SSH solo en este equipo (127.0.0.1:2222)
cfg-fwd-smb = Compartición de archivos en tu red (puerto 1445)
cfg-fwd-screen = Screen Sharing en tu red (puerto 5900)
cfg-keymap-title = Combinaciones de teclas para el comando key de la CLI
cfg-keymap-raw = Sin traducir
cfg-keymap-mac = Atajos de macOS
cfg-keymap-note = Atajos de macOS envía la tecla Ctrl del host como Cmd al invitado, así que key ctrl+c copia. La asignación por modificador está en Ajustes.
cfg-network-note = Los reenvíos de red se aplicarán a partir del siguiente arranque. Un servicio abierto a tu red es accesible desde cualquier dispositivo de dicha red.
cfg-version-placeholder = Selecciona la versión de macOS
cfg-version-label = Versión
cfg-version-hint = Escribe cualquier versión que pueda instalar el instalador incluido: un número de versión (26.4), un nombre comercial (tahoe), latest o una compilación para instalar sin conexión.
cfg-version-recommend = 26.4+ recomendado para todas las apps de Apple
cfg-version-empty = No hay sugerencias coincidentes: se conserva el valor escrito.
cfg-version-latest = Última versión
cfg-ram = RAM
cfg-gib = { $n } GiB
cfg-ram-hint = Memoria libre del equipo ≈ { $free } GiB · recomendado { $rec } GiB
cfg-disk = Disco del sistema
cfg-disk-hint = Espacio libre en el volumen portátil ≈ { $free } GiB · recomendado { $rec } GiB
cfg-disk-low-space = Mayor que el espacio libre mostrado: el disco ligero crece según macOS lo llena, vigila el espacio libre.
cfg-vcpus = vCPUs
cfg-vcpus-hint = Equipo anfitrión: { $logical } lógicas / { $physical } físicas · recomendado { $rec }
cfg-resolution-placeholder = Selecciona la resolución
cfg-resolution-label = Resolución
cfg-resolution-recommended = { $res } (recomendada)
cfg-custom = Personalizada
cfg-native-hint = Tu pantalla es { $res }; está marcada como recomendada.
cfg-default-hint = 1920x1080 es el valor recomendado predeterminado.
cfg-recommended-badge = Recomendado

# --- Setup: Install step ---

install-eyebrow = Configuración del invitado
install-title = Instalar macOS
install-meta = Lista de verificación
install-host-applied = Ajustes del equipo anfitrión aplicados automáticamente
install-host-pending = Ajustes del equipo anfitrión pendientes
install-auto-body = Todo lo siguiente se hizo automáticamente:
install-badge-vm = VM creada
install-badge-firmware = Firmware y disco preparados
install-badge-idle = Instalador no iniciado
install-badge-preparing = Preparando el instalador
install-badge-attached = Instalador adjunto
install-badge-failed = El instalador falló
install-error = Error del instalador: { $error }
install-kind-online = La imagen de recuperación de Apple está adjunta como installer.img.
install-kind-offline = El instalador completo descargado está adjunto como installer.img.
install-kind-custom = Tu imagen está adjunta como installer.img.
install-kind-existing = Tu disco existente se importa como disk.qcow2.
install-qemu-running = QEMU en ejecución
install-qemu-failed = QEMU no arrancó
install-vm-not-started = La VM aún no ha arrancado
install-launch-error = Error de arranque: { $error }
install-running-note = El instalador de macOS se está ejecutando en la ventana de la VM.
install-auto-start-note = La VM arranca automáticamente cuando el instalador está listo.
install-retry = Reintentar instalador
install-start-vm = Iniciar VM
install-offline-note = Las instalaciones sin conexión arrancan con la red de la VM desactivada; se restaura al expulsar el instalador.
install-clipboard-note = Para activar la sincronización del portapapeles, ejecuta en Terminal cuando macOS haya arrancado:
install-import-running = Importando disco existente
install-import-ready = Disco importado
install-import-progress = Importando disco… { $pct }%
install-import-cancel = Cancelar importación
install-import-retry = Reintentar importación

# --- Doctor findings (re-rendered from code/variant/params) ---

finding-filesystem-fat = FAT32 no puede contener un disco de VM; usa NTFS, exFAT, ext4 o APFS.
finding-filesystem-exfat = exFAT necesita una compactación QCOW2 periódica para recuperar espacio.
finding-filesystem-unknown = Sistema de archivos { $fs } no reconocido; portabilidad no verificada.
finding-memory-warning = Solo hay { $mib } MiB disponibles; por debajo de 4096 MiB, al invitado puede faltarle memoria.
finding-virtualization-blocker = Activa VT-x o SVM en la BIOS o UEFI.
finding-virtualization-warning = No se pudo confirmar la virtualización del firmware; comprueba VT-x o SVM en la BIOS o UEFI.
finding-whpx-pending-reboot = Reinicia para activar WHPX antes de arrancar la VM.
finding-whpx-disabled = Activa Windows Hypervisor Platform en Características de Windows y reinicia.
finding-whpx-no-hypervisor = WHPX está activo pero no corre ningún hipervisor: activa VT-x o AMD-V en el firmware del equipo.
finding-hyperv-hypervisor-blocker = Activa la característica Microsoft Hyper-V Hypervisor y reinicia (dism /online /enable-feature /featurename:Microsoft-Hyper-V-Hypervisor /all).
finding-whpx-reset-warning = Esta compilación de Windows carece de WHvResetPartition: reiniciar macOS reinicia toda la VM (reinicio en frío).
finding-color-depth-warning = wgpu está desactivado por debajo de 24 bits de profundidad de color.
finding-wgpu-warning = La interfaz permanece en tiny-skia con profundidad de color de 16 bits.
finding-kernel-too-old = Linux { $version } es demasiado antiguo: en las versiones anteriores a la 7.2, un udmabuf sobre páginas grandes se forma incorrectamente y una GPU AMD se asocia a páginas incorrectas del invitado. Instala un núcleo más nuevo.
finding-kernel-unparseable = No se puede interpretar la versión del núcleo.
finding-kernel-unknown = Se desconoce la versión del núcleo.
finding-kvm-blocker = Añade el usuario al grupo kvm y comprueba /dev/kvm.
finding-kvm-ignore-msrs-ok = kvm.ignore_msrs=Y: los accesos MSR no admitidos se ignoran, como recomienda el paso directo de USB.
finding-kvm-ignore-msrs-off = kvm.ignore_msrs es N: el paso directo de USB puede fallar cuando el núcleo encuentra un MSR que no maneja. Activa el parámetro del módulo kvm (escribe Y en /sys/module/kvm/parameters/ignore_msrs, o persiste options kvm ignore_msrs=Y) para ignorarlos.
finding-kvm-ignore-msrs-unknown = No se pudo leer kvm.ignore_msrs, así que el soporte de paso directo de USB no está verificado.
finding-xkbcommon-x11-ok = libxkbcommon-x11 está presente: la interfaz gráfica puede iniciarse.
finding-xkbcommon-x11-blocker = Falta libxkbcommon-x11.so.0: la interfaz gráfica se cierra al iniciar antes de abrir ninguna ventana. Instala libxkbcommon-x11-0 (en Debian/Ubuntu: sudo apt install libxkbcommon-x11-0).
finding-udmabuf-blocker = Concede acceso de lectura y escritura a /dev/udmabuf para invitados con AMD.
finding-udmabuf-group = Concede acceso de lectura y escritura a /dev/udmabuf para invitados con AMD. Pertenece al grupo { $group }.
finding-vulkan-no-loader = No se encontró el cargador Vulkan; instala el entorno de ejecución de Vulkan para el controlador de tu GPU.
finding-vulkan-no-vulkaninfo = vulkaninfo no está instalado: no se pudo comprobar la lista de GPU.
finding-vulkan-no-gpu = No se encontró una GPU compatible con Vulkan; el invitado no tiene con qué generar la imagen.
finding-vulkan-ge-13-below-13 = La GPU ofrece Vulkan { $version }, por debajo de la versión 1.3 que requiere reims-vgpu; la VM recurre a VMware SVGA. Actualiza el controlador de la GPU (p. ej. Intel Graphics DCH) si el hardware lo admite.
finding-vulkan-ge-13-unknown-version = No se pudo leer la versión de Vulkan de las GPU; reims-vgpu puede quedar inutilizable.
finding-vm-max-map-count-unreadable = No se puede leer /proc/sys/vm/max_map_count.
finding-vm-max-map-count-low = { $count }: en una GPU NVIDIA, después de aproximadamente { $uncopied } MiB de los { $gib } GiB de una VM nueva, sus búferes se copian, lo que es más lento. Eleva el valor a { $raise } en los ajustes del equipo anfitrión.
finding-lru-gen-min-ttl-ms-guard-on = { $value }: cuando el núcleo no puede mantener en memoria las páginas usadas durante los últimos { $value } ms, termina un proceso, que puede ser QEMU incluso con RAM libre. El valor 0 lo desactiva; los ajustes del equipo anfitrión lo aplican.
finding-usb-warning = Los dispositivos USB que no son concentradores necesitan la regla udev del proyecto original y el grupo kvm; los ajustes del equipo anfitrión los aplican.
finding-bridge-linux-missing = Se usa la red en puente en { $count } VM, pero faltan requisitos para el puente TAP en Linux: { $missing }. Los modos NAT y desactivado sí funcionan; aplica la corrección bridge-prepare o instala lo que falta.
finding-audio-disabled = El audio está desactivado; Safari y YouTube pueden mostrar un error.
finding-audio-no-output = Sin dispositivo de salida: las VM funcionan sin sonido.
finding-audio-no-input = Sin dispositivo de grabación (micrófono): las VM graban silencio.
finding-desktop-windowed =
    { $count ->
        [one] { $count } VM abre una ventana, pero esto no es una sesión de escritorio: arráncala desde una sesión de escritorio o ejecútala sin consola gráfica.
       *[other] { $count } VMs abren una ventana, pero esto no es una sesión de escritorio: arráncalas desde una sesión de escritorio o ejecútalas sin consola gráfica.
    }
finding-desktop-warning = Sin sesión de escritorio; las VM sin consola gráfica siguen funcionando.
finding-gpu-fallback-layer = Los ID de GPU idénticos o un cargador antiguo necesitan vk-gpu-select mediante VK_ADD_LAYER_PATH.
finding-gpu-blocked-elevation = Ejecuta el lanzador sin elevación: el cargador ignora las capas cuando se ejecuta con UAC.
finding-gpu-icd-none = La comprobación ICD no encontró ninguna GPU física.
finding-engine-not-ready = El paquete del motor aún no está listo: { $error }
finding-guest-agent-ok = El agente invitado reporta la versión actual ({ $version }).
finding-guest-agent-outdated = El agente invitado está obsoleto: el sistema invitado reporta { $reported }, el lanzador contiene { $expected }. Reinstálalo desde Herramientas del invitado en el panel.
finding-guest-agent-legacy = El agente invitado es la compilación shell heredada, no el agente Rust actual de este lanzador ({ $expected }). Reinstálalo desde Herramientas del invitado en el panel.
finding-reims-util-no-answer = Incluido, pero --version no respondió.
finding-reims-util-missing = Falta: no se puede preparar el instalador de macOS.
finding-ambrosia-warning = El firmware arm64 no está almacenado en la caché; el primer arranque de una VM arm64 lo descarga.
finding-vm-suspend-ok = La suspensión está lista: capture-replay se comprueba empíricamente al iniciar la VM y solo se conserva donde la copia es exacta.
finding-vm-suspend-engine = Este motor no anuncia vm-suspend; la suspensión a disco no está disponible.
finding-vm-suspend-opted-out = La suspensión está desactivada por METAL2VULKAN_CAPTURE_REPLAY=0 en el entorno.
finding-vm-suspend-forced = METAL2VULKAN_CAPTURE_REPLAY=1 fuerza capture-replay sin la comprobación; un controlador que copia mal puede corromper las texturas.
finding-vm-suspend-gpu-unknown = Aún no se ha probado ninguna GPU: la exactitud de la suspensión la decide la comprobación empírica del motor al iniciar la VM.
finding-vm-memory-warning = La memoria de la VM «{ $ram }» no es un número; los consejos asumen { $default } MiB.
finding-clip-tool-missing-warning = No se encontró el asistente de portapapeles reims-clip-tool incluido junto al lanzador (y no hay una sobrescritura REIMS_CLIP_TOOL utilizable configurada): la sincronización del portapapeles pasa entonces a la carpeta de intercambio temporal y puede no llegar al escritorio del invitado hasta que el asistente esté presente. Reinstala el paquete para restaurar el asistente.
finding-usbdk-unverified-warning = Una VM configura paso directo de USB, pero no se pudo verificar si WinUSB/UsbDk están instalados. Si un dispositivo no se conecta, instala o actualiza UsbDk (o el controlador WinUSB) y vuelve a intentarlo.
finding-monitors-unknown-warning = Sesión Wayland nativa detectada (WAYLAND_DISPLAY está definido y DISPLAY no): la enumeración de monitores es una aproximación sysfs, por lo que la colocación de ventanas y la elección del monitor de destino pueden ser inexactas.

# --- Doctor panel chrome ---

doctor-area-host = Equipo y sistema
doctor-area-windows = Windows / WHPX
doctor-area-graphics = Gráficos
doctor-area-linux = Núcleo de Linux y dispositivos
doctor-area-audio = Audio
doctor-area-other = Otras comprobaciones
doctor-panel-total = { $total } comprobaciones agrupadas por área; abre una sección para ver detalles.
doctor-area-all-passed =
    { $count ->
        [one] 1 comprobación superada.
       *[other] Superadas las { $count } comprobaciones.
    }
doctor-area-more-passed =
    { $count ->
        [one] 1 comprobación más superada.
       *[other] { $count } comprobaciones más superadas.
    }

# --- Verdict / installer badges (ui/format) ---

verdict-not-run = comprobaciones no ejecutadas
verdict-ready = equipo listo
verdict-blockers =
    { $count ->
        [one] el equipo tiene 1 bloqueo
       *[other] el equipo tiene { $count } bloqueos
    }
verdict-ready-warnings =
    { $count ->
        [one] equipo listo con 1 aviso
       *[other] equipo listo con { $count } avisos
    }
installer-badge-idle = Instalador no preparado
installer-badge-failed = Instalador: { $error }

# --- Telemetry meters ---

tel-meter-memory = Memoria
tel-meter-processor = Procesador
tel-meter-storage = Almacenamiento
tel-measuring = Midiendo el equipo…
tel-ram-rss = RSS del invitado { $rss } · { $res } reservados · { $avail } disponibles
tel-ram-running = { $guest } reservados al invitado · { $avail } disponibles para el equipo
tel-ram-planned = { $avail } disponibles de { $total } · { $res } planeados para el invitado
tel-cpu-guest = Invitado { $pct }% de un núcleo · carga del equipo { $load }% en { $n } CPU lógicas
tel-cpu-running = { $vcpus } vCPU del invitado · { $load }% de carga total en { $n } CPU lógicas
tel-cpu-planned = { $n } CPU lógicas · { $vcpus } vCPU planeadas para el invitado
tel-storage-caption = { $guest } de disco del invitado · { $free } libres en { $mount }
seg-vm-rss = RSS de la VM
seg-guest = Invitado
seg-system = Sistema
seg-free = Libre
seg-vm = VM
seg-busy = Ocupado
seg-idle = Inactivo
seg-vm-disk = Disco de la VM
seg-other = Otro
tel-eyebrow = Recursos
tel-title = Equipo e invitado
tel-meta = Muestra en vivo

# --- Dashboard ---

dash-state-failed = falló: { $error }
dash-state-running = en ejecución
dash-state-suspended = suspendida
dash-state-stopped = detenida
dash-uptime-line = Tiempo activo { $time }
dash-uptime-s = { $s } s
dash-uptime-m = { $m } min { $s } s
dash-uptime-h = { $h } h { $m } min
dash-unknown = desconocido
snap-age-just-now = ahora mismo
snap-age-min = hace { $n } min
snap-age-hours = hace { $n } h
snap-age-yesterday = ayer
snap-age-days = hace { $n } d
snap-age-months = hace { $n } meses
snap-age-years = hace { $n } años
dash-engine-recorded = { $id } (registrado para esta VM)
dash-engine-none = Ningún motor seleccionado — abre la página Motores.
dash-engine-channel = { $id }
kv-engine = Motor
dash-kv-display = Pantalla
dash-kv-suspend = Suspender / reanudar
dash-suspend-supported = compatible
dash-suspend-needs = necesita un motor con vm-suspend
dash-suspend-supported-engine = compatible con esta compilación del motor
dash-suspend-needs-engine = necesita un motor capaz de vm-suspend (página Motores)
dash-machine-eyebrow = Máquina
dash-machine-title = macOS invitado
dash-installer-callout-title = Instalador de macOS adjunto
dash-installer-callout-body = Esta VM arrancará el instalador de macOS (Recuperación), no el sistema instalado. Expulsa el instalador para iniciar tu Mac.
dash-eject-installer = Expulsar instalador
dash-suspended-title = VM suspendida
dash-suspended-body = Guardado { $when } · { $size } · { $ram } MiB de RAM · { $vcpus } vCPU · { $res }. Reanuda para continuar, o descarta el estado guardado.
dash-saved-line = Guardado { $when } · { $size } · reanuda para continuar donde lo dejaste
dash-start-hint = Inicia la VM para ver su pantalla en vivo.
dash-bridge-healthy = Puente operativo
dash-bridge-unreachable = Puente inalcanzable
act-start-vm = Iniciar VM
act-stop-vm = Detener VM
act-suspend-vm = Suspender VM
act-resume-vm = Reanudar VM
act-restart-vm = Reiniciar VM
act-fullscreen-vm = VM en pantalla completa
act-fullscreen-hotkey-unavailable = No se pudo registrar la tecla de pantalla completa (puede que ya esté en uso).
act-force-stop-vm = Detener VM por la fuerza
act-delete-vm = Eliminar VM
dash-stop = Detener
dash-tip-snapshot = Instantánea (la VM debe estar detenida)
dash-suspend = Suspender
dash-tip-discard = Descartar estado de suspensión
dash-tip-qmp = Actualizar estado QMP
dash-tip-restart = Reiniciar la VM
dash-tip-force-stop = Detener la VM por la fuerza (apagado inmediato)
dash-tip-prepare-installer = Preparar instalador de macOS
dash-boot-installer-title = ¿Arrancar el instalador en lugar de tu Mac?
dash-boot-installer-desc = El instalador sigue adjunto y tu disco ya usa { $usage }. Iniciar ahora arrancará el instalador de macOS (Recuperación), no el sistema instalado.
dash-not-now = Ahora no
dash-boot-installer-action = Arrancar instalador
dash-already-in-use = ya en uso
dash-restore-title = ¿Restaurar la instantánea { $name }?
dash-restore-desc = El estado actual del disco se reemplazará por esta instantánea. Los cambios realizados desde que se creó se perderán. Esto no se puede deshacer.
dash-restore-action = Restaurar disco
dash-delete-title = ¿Eliminar la instantánea { $name }?
dash-delete-desc = Este punto de restauración se eliminará permanentemente. El disco activo no cambia.
dash-delete-action = Eliminar instantánea
dash-create-title = ¿Crear la instantánea { $name }?
dash-create-desc = El estado actual del disco se guarda como punto de restauración. El disco activo no cambia.
dash-create-action = Crear instantánea
dash-delete-vm = Eliminar VM…
dash-keep-files = Conservar archivos de disco
dash-delete-vm-title = ¿Eliminar esta VM?
dash-delete-vm-desc = La VM, su disco y su estado guardado se eliminarán permanentemente. Esto no se puede deshacer.
dash-delete-vm-desc-keep = Se eliminarán el registro de la VM y el estado guardado, pero sus archivos de disco permanecerán en su lugar. Esto no se puede deshacer.
dash-delete-vm-action = Eliminar VM
dash-force-stop-title = ¿Detener esta VM por la fuerza?
dash-force-stop-desc = La VM se apagará inmediatamente, sin un apagado correcto. El trabajo sin guardar del invitado se perderá.
dash-force-stop-action = Detener por la fuerza
dash-snap-eyebrow = Instantáneas
dash-snap-title = Puntos de restauración
dash-snap-intro = Al restaurar se reemplaza el estado actual del disco. Las instantáneas cubren únicamente disk.qcow2.
dash-snap-not-loaded = Instantáneas no cargadas
dash-snap-not-loaded-hint = Actualiza para listar los puntos de restauración de esta VM.
dash-refresh-list = Actualizar lista
dash-snap-list-failed = No se pudieron listar las instantáneas
dash-snap-summary =
    { $used } usados de { $total } · { $count ->
        [one] { $count } instantánea
       *[other] { $count } instantáneas
    } · el orden de la cadena es el de creación (#1 la más antigua)
dash-snap-none = Aún no hay instantáneas.
snap-col-name = Nombre
snap-col-created = Creada
snap-col-age = Edad
snap-col-vm-state = Estado de la VM
snap-col-actions = Acciones
dash-snap-caption = Las instantáneas qcow2 internas comparten clústeres con el disco activo.
dash-snap-latest = La más reciente
dash-snap-with-state = con estado de la VM · { $size }
dash-snap-disk-only = solo disco
dash-restore = Restaurar
dash-delete = Eliminar
dash-snap-compact-hint = Elimina las instantáneas de arriba para compactar el disco.
dash-snap-name-ph = nombre opcional (automático por defecto)
dash-snap-take = Crear instantánea
dash-snap-compact = Compactar disco
dash-resize-disk = Redimensionar disco
dash-resize-title = Redimensionar disco
dash-resize-current = Tamaño actual: { $size }
dash-resize-new-size = Tamaño nuevo
dash-resize-warning = Redimensionar solo agranda el disco y no puede deshacerse encogiéndolo. Haz una instantánea antes de redimensionar.
dash-resize-confirm = Redimensionar disco
dash-resize-pending = APFS aún no se ha expandido: { $before } -> { $after }. Expándelo en el terminal del invitado y luego márcalo como hecho.
dash-resize-copy-cmd = Copiar comando de expansión
dash-resize-mark-done = Marcar como expandido
dash-resize-preview = { $current } -> { $new } (+{ $delta })
dash-net-title = Red
dash-net-none = Sin puertos reenviados.
dash-fwd-file-sharing = Compartición de archivos
dash-fwd-custom-net = Personalizado (tu red)
dash-fwd-custom-pc = Personalizado (este equipo)
dash-fwd-line = { $label }: { $addr } → invitado:{ $port }
dash-scope-pc = Solo este equipo
dash-scope-net = Tu red
dash-remove = Quitar
dash-add-ssh = Añadir SSH
dash-add-file-sharing = Añadir compartición de archivos
dash-add-screen-sharing = Añadir Screen Sharing
dash-host-port = Puerto del equipo anfitrión
dash-guest-port = Puerto del invitado
dash-every-interface = Todas las interfaces
dash-add-forward = Añadir reenvío
dash-net-note = Los cambios se aplicarán a partir del siguiente arranque. Los reenvíos en todas las interfaces son accesibles desde cualquier dispositivo de tu red.
dash-net-firewall-note = Tu cortafuegos puede pedir permiso para QEMU en redes privadas para estos reenvíos. Permite solo las privadas: no hace falta ningún reenvío para que este equipo anfitrión alcance al invitado, y no se solicitará ninguno mientras esta sección no contenga reenvíos en todas las interfaces.
dash-net-mode-nat = Red: NAT (red de usuario)
dash-net-mode-bridge = Red: puenteada a través de { $uplink }
dash-net-mode-off = Red: desactivada (solo enlace de gestión)
net-mode-title = Modo de red
net-mode-nat = NAT
net-mode-bridge = Puente
net-mode-off = Desactivado
net-mode-bridge-note = El invitado se une a la red de este PC a través del adaptador elegido y obtiene su propia dirección en tu LAN.
net-mode-off-note = El invitado no tiene red: no puede llegar a la red de este PC ni a internet. El portapapeles y las herramientas de archivos siguen funcionando por el enlace de gestión.
net-uplink-label = Adaptador de enlace ascendente
net-uplink-pick = Elige un adaptador de enlace ascendente…
net-uplink-required = Elige primero un adaptador de enlace ascendente por cable: el modo puente no puede iniciarse sin uno.
net-uplink-none = Aún no hay adaptadores en la lista. Ejecuta las comprobaciones del host (Doctor) para enumerar los adaptadores de red de este PC.
net-capture-missing = La red en puente necesita un controlador de captura (TAP-Windows o Npcap) para capturar tramas del adaptador físico, y no hay ninguno instalado. Instala el controlador TAP-Windows y vuelve a ejecutar las comprobaciones del host (Doctor).
net-bridge-linux-missing = Faltan requisitos previos para el puente TAP en Linux: { $missing }. Instala iproute2 y carga el módulo tun si se nombran, o aplica la corrección bridge-prepare en Doctor para crear el puente reimsbr0. Los modos NAT y desactivado funcionan.
net-wireless-unsupported = Enlace Wi-Fi aún no compatible
net-forwards-nat-only = El reenvío de puertos solo funciona con la red NAT, así que está desactivado en este modo.
net-bridge-stats = Tráfico del puente: { $sent } enviados · { $received } recibidos · { $dropped } descartados
net-tap-stats = Tráfico TAP: { $sent } bytes enviados · { $received } bytes recibidos · { $dropped } descartados
act-vm-network-saved = Modo de red guardado: se aplica en el próximo inicio.
act-vm-network-saved-log = Modo de red guardado en vm.toml.
act-vm-network-not-saved = No se pudo guardar el modo de red: { $error }
dash-dns-title = DNS del host para el invitado
dash-dns-mode-off = Desactivado
dash-dns-mode-system = Sistema
dash-dns-mode-doh = DoH
dash-dns-badge-active = DNS activo
dash-dns-badge-stale = DNS desactualizado
dash-dns-badge-pending = DNS pendiente
dash-dns-badge-off = DNS desactivado
dash-dns-badge-still-active = DNS sigue activo
dash-dns-stale-hint = El proxy DNS del invitado se ejecuta, pero su binario o configuración es anterior a la aplicación actual: vuelve a aplicarlo en el invitado.
dash-dns-still-active-hint = El DNS del host está desactivado aquí, pero el proxy del invitado sigue en ejecución: ejecuta el comando de desactivación en el invitado para detenerlo.
dash-dns-pending-hint = El DNS del host está activado, pero el proxy del invitado aún no se ha reportado activo: aplícalo en el invitado si aún no lo has hecho.
dash-dns-off-hint = El invitado resuelve los nombres por sí mismo; no se le pregunta nada al host.
dash-dns-endpoint = Endpoint DoH
dash-dns-preset-cloudflare = Cloudflare
dash-dns-preset-google = Google
dash-dns-preset-alidns = AliDNS
dash-dns-preset-custom = Personalizado
dash-dns-save-endpoint = Guardar endpoint
dash-dns-test = Probar resolución
dash-dns-copy-apply = Copiar comando de aplicación
dash-dns-copy-disable = Copiar comando de desactivación
dash-dns-saved = Configuración DNS guardada
dash-dns-saved-log = Configuración DNS del host guardada en vm.toml.
dash-dns-not-saved = No se pudo guardar la configuración DNS: { $error }
dash-dns-endpoint-invalid = Endpoint DNS no guardado: { $error }
dash-dns-test-failed = La consulta DNS de prueba falló: { $error }
dash-bridge-running = Puente en funcionamiento
dash-bridge-starts = Se inicia con la VM
dash-clip-active = Sincronización del portapapeles activa
dash-ime-active = Puente IME activo
dash-ime-active-hint = El texto del IME de Windows va directo al invitado.
dash-ime-needs-agent = Puente IME activado, pero el agente invitado aún no está conectado
dash-ime-hint = ¿Escribes en japonés o ruso con un IME? Activa el puente IME en Ajustes (Pantalla).
dash-clip-active-hint = Copia en un lado — aparece en el otro.
dash-clip-needs-setup = El portapapeles necesita una configuración única en el sistema invitado
dash-clip-setup-hint = Ejecuta una vez el comando siguiente en la Terminal del sistema invitado. Después, el texto copiado y pegado se sincroniza automáticamente en ambos sentidos.
dash-clip-stopped-hint = La sincronización del portapapeles comienza con la VM; el comando de configuración única del sistema invitado está más abajo.
dash-clip-off = Portapapeles desactivado
dash-agent-outdated = Agente invitado obsoleto: el sistema invitado reporta { $reported }, el lanzador contiene { $expected }
dash-agent-legacy = El agente invitado es la compilación shell heredada
dash-agent-reinstall = Reinstalar agente invitado
dash-clip-summary = Portapapeles: { $detail }
dash-tools-intro = Sincronización del portapapeles y transferencia de archivos por la red privada del invitado.
dash-tools-clipboard = Portapapeles
dash-copy-command = Copiar comando
dash-guest-network = Red del sistema invitado
dash-kv-frontmost = App en primer plano
dash-kv-guest-windows = Ventanas del sistema invitado
dash-tools-share-title = Carpeta compartida
dash-kv-on-this-pc = En este equipo
dash-share-mount-note = Montado en macOS en ~/ReimsShare.
dash-kv-incoming = Entrantes
dash-share-incoming-note = En macOS aparecen en ~/ReimsShare/incoming.
dash-open-share = Abrir carpeta compartida
dash-open-incoming = Abrir carpeta de entrantes
dash-send-to-guest = Enviar a la app en primer plano del invitado
dash-send-to-guest-picker = Elegir archivos para enviar
dash-kv-guest-url = URL del invitado
dash-bridge-portal-note = Portal del puente dentro de macOS (portapapeles y archivos).
dash-kv-dav = Dirección WebDAV en macOS
dash-dav-note = Dirección de la carpeta compartida en macOS; el agente del sistema invitado la monta automáticamente.
dash-tools-eyebrow = Herramientas del invitado
dash-tools-title = Archivos y portapapeles
dash-insp-no-vm-toml = sin vm.toml
dash-insp-cpu = { $l } lógicas / { $p } físicas
dash-insp-not-sampled = aún no se ha medido
dash-insp-qmp-no-reply = aún no ha respondido
dash-insp-qmp-not-queried = aún no consultado
act-yes = sí
act-no = no
dash-kv-graphics = Gráficos
dash-kv-disk = Disco
dash-kv-cpu = CPU
dash-kv-qmp = QMP
dash-kv-suspended = Suspendida
dash-insp-eyebrow = Inspector
dash-insp-title = Detalles de la sesión
dash-log-hide = Ocultar registro del lanzador
dash-log-show = Mostrar registro del lanzador
dash-log-empty = Aún sin entradas.
dash-log-pause = Pausar
dash-log-resume = Reanudar
dash-log-latest = Última
dash-log-title = Registro del lanzador
dash-log-tab-app = App
dash-log-tab-qemu = QEMU
dash-log-tab-serial = Serie
dash-log-search-placeholder = Buscar en el registro…
dash-log-errors-only = Solo errores
dash-log-matches =
    { $count ->
        [one] { $count } coincidencia
       *[other] { $count } coincidencias
    }
dash-log-match-prev = Coincidencia anterior
dash-log-match-next = Coincidencia siguiente
dash-log-copy-visible = Copiar visible
dash-log-copy-all = Copiar todo
dash-log-refresh = Actualizar
dash-log-export = Exportar diagnósticos
dash-log-empty-app = Aún sin entradas en el registro.
dash-log-empty-qemu = Aún sin registro QEMU.
dash-log-empty-serial = Aún sin registro serie.
dash-log-truncated = Registro truncado: se descartaron líneas antiguas.
dash-log-showing-last = Mostrando las últimas { $shown } de { $total } líneas.
dash-log-vm-launch = Arranque de la VM
dash-log-unseen =
    { $count ->
        [one] 1 error sin ver
       *[other] { $count } errores sin ver
    }
dash-log-large-copy-title = ¿Copiar un registro grande?
dash-log-large-copy-body =
    { $count ->
        [one] Este texto de registro es grande (1 línea). Al copiarlo, todo el texto irá al portapapeles.
       *[other] Este texto de registro es grande ({ $count } líneas). Al copiarlo, todo el texto irá al portapapeles.
    }
dash-log-large-copy-anyway = Copiar de todos modos
dash-log-resize-hint = Arrastra para cambiar la altura; doble clic para la altura predeterminada.
diag-export-title = Paquete de diagnóstico exportado
diag-export-running = Exportando diagnósticos…
diag-export-host = Comprobaciones del host (Doctor)
diag-export-log = Hallazgos en los registros
diag-export-files = Archivos incluidos
diag-export-summary = Resumen
diag-export-checklist = Antes de enviarlo
diag-export-check-attach = Adjunta el archivo .zip exportado tal cual.
diag-export-check-steps = Describe los pasos que reproducen el problema.
diag-export-check-vmjson = El vm.json dentro del archivo .zip ya está saneado (secretos eliminados).
diag-export-check-secrets = No adjuntes settings.toml ni tokens por separado.
diagfinding-gpu-device-lost-title = Dispositivo gráfico perdido
diagfinding-gpu-device-lost-desc = El dispositivo gráfico informó de un error de pérdida del dispositivo y dejó de responder. Reiniciar la máquina virtual suele resolver una pérdida puntual del dispositivo.
diagfinding-gpu-vulkan-floor-title = Sin dispositivo gráfico adecuado
diagfinding-gpu-vulkan-floor-desc = Ninguna GPU física ni controlador cumplía los requisitos mínimos de Vulkan, por lo que la pantalla no pudo iniciarse correctamente.
diagfinding-whpx-unavailable-title = Aceleración por hardware no disponible
diagfinding-whpx-unavailable-desc = Windows informó de que el hipervisor WHPX no está disponible, por lo que no se puede usar la aceleración de virtualización por hardware.
diagfinding-qmp-closed-title = Canal de control cerrado
diagfinding-qmp-closed-desc = El canal de control QMP se cerró mientras la máquina virtual estaba en uso, lo que puede interrumpir operaciones de inicio, parada o vista previa.
diagfinding-host-memory-limit-title = Límite de memoria del host alcanzado
diagfinding-host-memory-limit-desc = Se rechazó una asignación más allá del límite de memoria del host de la máquina virtual, que se deriva de la RAM del invitado. Aumentar la RAM de la máquina virtual aumenta el límite.
diagfinding-low-memory-hint-title = Memoria insuficiente en los registros
diagfinding-low-memory-hint-desc = Los registros mencionan falta de memoria o fallos de asignación. Cerrar aplicaciones que consumen mucha memoria en el host o aumentar la RAM de la máquina virtual puede ayudar.
diag-export-copy-summary = Copiar resumen
diag-export-copy-path = Copiar ruta del archivo
diag-export-show-folder = Mostrar carpeta de informes
diag-export-no-log-findings = No se encontró ninguna firma conocida en los registros.
diag-export-host-ok = Las comprobaciones del host están bien: sin bloqueos ni advertencias.
dash-preview-waiting = Esperando el primer fotograma en vivo…
dash-preview-stopped-tip = La VM está detenida
dash-preview-no-frame = Todavía no hay fotograma en vivo
dash-preview-error = Vista previa no disponible: { $error }
dash-preview-live = Vista previa en vivo · captura de pantalla QMP
dash-preview-last = Último fotograma · se conserva mientras la VM está detenida
dash-preview-starts = Último fotograma · se inicia con la VM
dash-preview-title = Vista previa en vivo

# --- Catalog line ---

catalog-line = { $id } · { $size } · macOS { $range }
engine-built-label = { $name } de { $date }
cfg-image-browse = Examinar…
cfg-fwd-ssh-tip = Seguro: accesible solo desde este PC vía 127.0.0.1; nada se expone a tu red. Conéctate por SSH al invitado desde el anfitrión.
cfg-fwd-smb-tip = Permite que otros dispositivos de tu red accedan a las carpetas compartidas ReimsShare (uso compartido de archivos).
cfg-fwd-screen-tip = Permite que otros dispositivos de tu red vean y controlen la pantalla del invitado (Compartir pantalla).
doctor-engine-after-choice = Motor: se comprobará de nuevo tras elegir un motor en el siguiente paso; en una instalación nueva aún no hay nada que corregir.
month-1 = ene.
month-2 = feb.
month-3 = mar.
month-4 = abr.
month-5 = may.
month-6 = jun.
month-7 = jul.
month-8 = ago.
month-9 = sept.
month-10 = oct.
month-11 = nov.
month-12 = dic.

# --- Host fixes (localized at display by code/variant/params) ---

fix-whpx-title = Windows Hypervisor Platform
fix-whpx-done = Ya activado. Las VM funcionan en WHPX.
fix-whpx-pending = Windows pedirá derechos de administrador; reinicia tras activarlo.
fix-tap-windows-title = Controlador de paquetes TAP-Windows
fix-tap-windows-done = Ya hay un controlador de captura instalado. La red en modo puente puede capturar tramas.
fix-tap-windows-pending = Instala el controlador TAP-Windows en silencio (preparación del controlador, creación del adaptador y unión con el adaptador físico; derechos de administrador solicitados una vez); sin asistente de instalación.
help-tap-windows-title = Instalar el controlador de paquetes TAP-Windows
help-tap-windows-description = El modo de red en puente captura tramas del adaptador físico mediante un controlador de paquetes (Npcap o TAP-Windows). Sin él, las VM en modo puente no pueden iniciar (los modos NAT y desactivado no se ven afectados). La corrección instala el controlador TAP-Windows en silencio desde la copia incluida con el lanzador y une el adaptador con el físico automáticamente (un aviso de administrador a más tardar en el primer inicio en modo puente).
help-tap-windows-step-1 = Pulsa Instalar TAP-Windows (en Doctor o en la sección puente del asistente) y confirma el aviso de administrador de Windows.
help-tap-windows-step-2 = Cuando termine, vuelve a ejecutar las comprobaciones. Las VM en modo puente con adaptador TAP llegarán entonces a la LAN directamente a velocidad de cable: descargas del instalador ≈4× más rápidas que con NAT, medido.
help-tap-windows-doc-1 = TAP-Windows upstream (OpenVPN)
net-tap-install = Instalar controlador TAP-Windows
net-tap-speed-note = TAP directo: descargas del instalador de macOS ≈4× más rápidas que con NAT, medido en el host de referencia (~210 MB/min frente a ~50 MB/min de crecimiento del disco al copiar la carga útil).
fix-hyperv-hypervisor-title = Microsoft Hyper-V Hypervisor
fix-hyperv-hypervisor-done = Ya activado. WHPX tiene su hipervisor.
fix-hyperv-hypervisor-pending = Windows pedirá derechos de administrador; reinicia tras activarlo.
fix-udmabuf-title = Cargar udmabuf
fix-udmabuf-detail = La memoria del invitado llega a la GPU a través de /dev/udmabuf; sin él, el invitado puede fallar con resolución 4K.
fix-kvm-title = Añadir este usuario a kvm
fix-kvm-detail = Vuelve a iniciar sesión tras este cambio para acceder a /dev/kvm.
fix-kvm-ignore-msrs-title = Activar kvm.ignore_msrs
fix-kvm-ignore-msrs-detail = kvm.ignore_msrs está desactivado: el paso directo de USB puede fallar cuando el núcleo encuentra un MSR que no maneja. La corrección escribe Y en el parámetro del módulo y persiste options kvm ignore_msrs=Y en modprobe.d.
fix-vm-max-map-count-title = Subir vm.max_map_count
fix-vm-max-map-count-detail = Valor actual { $current }; se necesita al menos { $want }: en una GPU NVIDIA, de lo contrario se copian las vistas del invitado.
fix-lru-gen-min-ttl-ms-title = Desactivar la protección MGLRU
fix-lru-gen-min-ttl-ms-detail = min_ttl_ms es { $value }: el núcleo puede terminar QEMU incluso con RAM libre. El valor 0 desactiva la protección.
fix-usb-title = Regla de paso directo de USB
fix-usb-detail = Permite que QEMU abra los dispositivos USB del equipo anfitrión sin privilegios de root; el cambio se aplica al volver a iniciar sesión o al reconectar el dispositivo.
fix-raw-disks-title = Regla de acceso a discos sin formato
fix-raw-disks-detail = Permite que QEMU abra los discos sin formato sin root: añade tu cuenta al grupo disk e instala una regla udev para los dispositivos de disco. Vuelve a iniciar sesión después de aplicarla.
fix-bridge-prepare-title = Crear el puente reimsbr0
fix-bridge-prepare-detail = Crea el puente vacío reimsbr0 del núcleo al que las VM en modo puente de Linux conectan su dispositivo TAP. Al iniciar una VM en puente, su enlace ascendente elegido se une a este puente una vez. Necesita iproute2 (el comando ip).
fix-restart-title = Reiniciar el equipo
fix-restart-detail = Reinicia para que los nuevos ajustes del equipo anfitrión surtan efecto.

# --- Toast finish ---

toast-done = Completado: { $label }
toast-failed = Falló: { $label }
toast-action-review = Revisar
toast-action-reinstall = Reinstalar
toast-dismiss = Descartar notificación
act-completed-in = Completado en { $ms } ms

# --- Tray ---

tray-open = Abrir Reims Studio
tray-quit = Salir
tray-state-running = En ejecución
tray-state-stopped = Detenida
tray-state-suspended = Suspendida
tray-state-busy = Ocupada
tray-screenshot = Captura de pantalla

# --- Fix-help modal entries ---

help-generic-title = Cómo corregir este hallazgo
help-generic-description = Esta comprobación necesita un cambio fuera del lanzador. Sigue la descripción mostrada junto al hallazgo.
help-generic-step-1 = Lee atentamente el texto del hallazgo anterior.
help-generic-step-2 = Aplica el cambio recomendado en el equipo anfitrión.
help-generic-step-3 = Pulsa Volver a comprobar en Doctor para verificar el resultado.
help-generic-doc-1 = Scripts de instalación del proyecto original
help-virtualization-title = Activar la virtualización por hardware
help-virtualization-description = VT-x (Intel) o AMD-V/SVM deben estar activados en el firmware del equipo. Reims Studio no puede cambiar los ajustes del firmware por ti.
help-virtualization-step-1 = Guarda tu trabajo y luego reinicia el equipo.
help-virtualization-step-2 = Entra en la configuración del firmware con Supr, F2, F10 o Esc al aparecer la primera pantalla de arranque.
help-virtualization-step-3 = Busca Advanced / CPU Configuration / Northbridge y activa Intel Virtualization Technology (VT-x) o AMD-V / SVM.
help-virtualization-step-4 = Guarda y sal. Deja que el equipo arranque normalmente.
help-virtualization-step-5 = Abre Reims Studio de nuevo y pulsa Volver a comprobar en Doctor.
help-virtualization-doc-1 = Microsoft: activar la virtualización
help-virtualization-doc-2 = Intel: artículo de soporte VT-x
help-virtualization-doc-3 = AMD: AMD-V
help-whpx-title = Activar Windows Hypervisor Platform
help-whpx-description = WHPX es la función que Windows usa para ejecutar VM QEMU. El lanzador puede activarla, pero Windows pedirá derechos de administrador y hará falta un reinicio.
help-whpx-step-1 = Pulsa Aplicar corrección bajo este hallazgo.
help-whpx-step-2 = Confirma el mensaje de administrador de Windows (UAC). Reims Studio nunca eleva privilegios en silencio.
help-whpx-step-3 = Cuando el lanzador ofrezca Reiniciar el equipo, haz clic dos veces para confirmar, o reinicia Windows tú mismo.
help-whpx-step-4 = Tras el reinicio, abre Reims Studio y pulsa Volver a comprobar.
help-whpx-doc-1 = Microsoft: vista general de la API WHPX
help-whpx-doc-2 = Microsoft: activar Hyper-V
help-whpx-doc-3 = install.ps1 del proyecto original (referencia)
help-hyperv-hypervisor-title = Activar Microsoft Hyper-V Hypervisor
help-hyperv-hypervisor-description = WHPX se ejecuta en el propio hipervisor Microsoft Hyper-V Hypervisor, así que Windows Hypervisor Platform por sí solo no basta. El lanzador puede activar ambos, pero Windows pedirá derechos de administrador y hará falta un reinicio.
help-hyperv-hypervisor-step-1 = Pulsa Aplicar corrección bajo este hallazgo.
help-hyperv-hypervisor-step-2 = Confirma el mensaje de administrador de Windows (UAC). Reims Studio nunca eleva privilegios en silencio.
help-hyperv-hypervisor-step-3 = Cuando el lanzador ofrezca Reiniciar el equipo, haz clic dos veces para confirmar, o reinicia Windows tú mismo.
help-hyperv-hypervisor-step-4 = Tras el reinicio, abre Reims Studio y pulsa Volver a comprobar.
help-hyperv-hypervisor-doc-1 = Microsoft: vista general de la API WHPX
help-hyperv-hypervisor-doc-2 = Microsoft: activar Hyper-V
help-vulkan-title = Instalar un controlador de GPU con Vulkan
help-vulkan-description = El invitado genera la imagen mediante el controlador Vulkan de tu GPU. Sin él, la VM no tiene con qué dibujar.
help-vulkan-step-1 = Instala el controlador más reciente de NVIDIA, AMD o Intel para tu GPU.
help-vulkan-step-2 = Reinicia si el instalador lo pide.
help-vulkan-step-3 = Opcional: instala el SDK de Vulkan para obtener vulkaninfo, que permite a Doctor listar tus GPU.
help-vulkan-step-4 = Pulsa Volver a comprobar en Doctor. Que solo falte la herramienta vulkaninfo ya no es un error.
help-vulkan-doc-1 = Khronos: SDK de Vulkan
help-vulkan-doc-2 = Base de datos de hardware con Vulkan
help-vulkan-doc-3 = install-ctl.sh del proyecto original (referencia)
help-udmabuf-title = Cargar el módulo del núcleo udmabuf
help-udmabuf-description = La memoria del invitado llega a la GPU a través de /dev/udmabuf. Sin él, el invitado puede fallar a resoluciones 4K.
help-udmabuf-step-1 = Pulsa Aplicar corrección bajo este hallazgo.
help-udmabuf-step-2 = Si /dev/udmabuf sigue faltando, reinicia el PC y pulsa Volver a comprobar.
help-kvm-title = Obtener acceso a /dev/kvm
help-kvm-description = El grupo kvm da acceso al dispositivo de virtualización por hardware. Sin él, la VM no arranca o va muy lenta.
help-kvm-step-1 = Pulsa Aplicar corrección para añadir tu usuario al grupo kvm.
help-kvm-step-2 = Cierra sesión y vuelve a entrar (o reinicia) y luego pulsa Volver a comprobar.
help-vm-max-map-count-title = Subir vm.max_map_count
help-vm-max-map-count-description = Las asignaciones de memoria del invitado necesitan un map count mayor, sobre todo con GPU NVIDIA.
help-vm-max-map-count-step-1 = Pulsa Aplicar corrección: el valor se sube ahora y se conserva en /etc/sysctl.d para el próximo arranque.
help-vm-max-map-count-step-2 = Pulsa Volver a comprobar en Doctor para verificar el valor nuevo.
help-lru-gen-min-ttl-ms-title = Desactivar la protección MGLRU contra thrashing
help-lru-gen-min-ttl-ms-description = Un min_ttl_ms distinto de cero deja que el núcleo recupere memoria de QEMU aunque quede RAM libre, lo que puede matar la VM.
help-lru-gen-min-ttl-ms-step-1 = Pulsa Aplicar corrección para ponerlo a 0 y conservarlo con tmpfiles.
help-lru-gen-min-ttl-ms-step-2 = Pulsa Volver a comprobar en Doctor para verificar el cambio.
help-kvm-ignore-msrs-title = Activar kvm.ignore_msrs
help-kvm-ignore-msrs-description = Con kvm.ignore_msrs desactivado, el núcleo rechaza los accesos MSR que no maneja, lo que puede hacer fallar el paso directo de USB.
help-kvm-ignore-msrs-step-1 = Pulsa Aplicar corrección para escribir Y en /sys/module/kvm/parameters/ignore_msrs y persistir options kvm ignore_msrs=Y en /etc/modprobe.d/reims-studio-kvm-ignore-msrs.conf.
help-kvm-ignore-msrs-step-2 = Pulsa Volver a comprobar en Doctor para verificar el cambio.
help-usb-title = Configurar el paso directo de USB en el equipo anfitrión
help-usb-description = En Linux, una regla udev permite a QEMU abrir los dispositivos USB del host sin root. En Windows, instala UsbDk o vincula el dispositivo al controlador WinUSB (por ejemplo con Zadig); sin una de estas opciones, QEMU no puede abrir el dispositivo.
help-usb-step-1 = En Linux, pulsa Aplicar corrección para escribir la regla udev y recargar udev. En Windows, instala UsbDk o usa Zadig para vincular el dispositivo a WinUSB.
help-usb-step-2 = Reconecta el dispositivo o vuelve a iniciar sesión y pulsa Volver a comprobar.
help-raw-disks-title = Abrir discos sin formato para el paso directo en Linux
help-raw-disks-description = QEMU necesita acceso de lectura y escritura al dispositivo de disco sin formato. En Linux ese acceso procede del grupo disk más una regla udev; sin ellos el dispositivo permanece cerrado y no se puede ofrecer ningún disco sin formato.
help-raw-disks-step-1 = Pulsa Aplicar corrección: tu cuenta se añade al grupo disk y se instala y recarga la regla udev para los dispositivos de disco.
help-raw-disks-step-2 = Vuelve a iniciar sesión (o reinicia) y pulsa Volver a comprobar en Doctor.
help-bridge-prepare-title = Preparar la red en puente en Linux
help-bridge-prepare-description = En modo puente en Linux, la NIC del invitado se conecta a un dispositivo TAP del núcleo en un puente del host, por lo que el host necesita iproute2, /dev/net/tun y una interfaz puente. Sin ellos, una VM en puente no arrancará (NAT y desactivado sí funcionan).
help-bridge-prepare-step-1 = Pulsa Aplicar corrección: se crea el puente vacío reimsbr0 y se activa (una solicitud de elevación).
help-bridge-prepare-step-2 = Después inicia la VM en puente: su dispositivo TAP y el enlace elegido se unen a reimsbr0 automáticamente en el primer inicio.
help-restart-title = Reiniciar el PC
help-restart-description = Algunos cambios del host solo surten efecto tras reiniciar.
help-restart-step-1 = Guarda tu trabajo y cierra los programas abiertos.
help-restart-step-2 = Pulsa Reiniciar PC (dos veces para confirmar) y vuelve a abrir Reims Studio.
guest-window-wayland-unavailable = Las opciones de ventana del invitado no pueden funcionar en una sesión Wayland nativa: Wayland no expone las ventanas de otras aplicaciones. Inicia sesión con X11 o XWayland para usar el modo sin bordes o el bloqueo de proporción.

# --- About page ---

about-title = macOS en Windows y Linux
about-body = Un lanzador portátil para ejecutar macOS en QEMU con OpenCore, un puente para el portapapeles del sistema invitado y una vista previa en vivo de la pantalla. Sin instalador ni claves de registro: todo se encuentra en la carpeta situada junto al ejecutable.
about-install-eyebrow = Instalación
about-install-title = Esta carpeta portátil
about-meta-paths = rutas
about-kv-root = Raíz
about-kv-settings = Ajustes
about-kv-vm-state = Estado de la VM
about-kv-bridge = Puente
about-bridge-healthy = operativo
about-bridge-unreachable = inalcanzable
about-bridge-not-running = no está en funcionamiento
about-kv-suspend = Suspensión
about-suspend-supported = compatible con este motor
about-suspend-not-supported = no compatible con este motor
about-kv-theme = Tema
about-open-folder = Abrir carpeta portátil
about-copy-diagnostics = Copiar diagnóstico
about-export-diagnostics = Exportar paquete de diagnóstico
act-export-diagnostics-done = Paquete de diagnóstico guardado en { $path }
act-export-diagnostics-failed = No se pudo exportar el diagnóstico: { $error }
act-drop-too-many = La carpeta soltada tiene demasiados archivos (límite de { $limit } archivos)
act-drop-too-large = El archivo soltado es demasiado grande para enviarlo al invitado: { $path }
act-guest-files-delivered-log = Archivos del invitado entregados en { $path }
act-clipboard-files-applied-log =
    Los archivos del portapapeles del invitado se copiaron en el portapapeles del equipo anfitrión ({ $count ->
        [one] { $count } archivo en { $path }
        *[other] { $count } archivos en { $path }
    })
act-clipboard-files-staged = Archivos del invitado guardados en { $path }
act-clipboard-files-not-applied = No se pudieron copiar los archivos del invitado al portapapeles del equipo anfitrión; se reintentará (guardados en { $path })
act-clipboard-text-not-applied = No se pudo copiar el texto del invitado al portapapeles del equipo anfitrión; se reintentará ({ $error })
act-clipboard-text-skipped = No se pudo colocar el texto del invitado en el portapapeles del anfitrión tras { $attempts } intentos; se omite para que el siguiente contenido continúe
act-clipboard-image-applied-log = La imagen del portapapeles del invitado se copió en el portapapeles del equipo anfitrión
act-clipboard-image-not-applied = No se pudo copiar la imagen del invitado al portapapeles del equipo anfitrión
act-clipboard-image-staged = Imagen del invitado guardada en { $path } (pegar imágenes en el portapapeles del equipo no está disponible aquí)
settings-display-eyebrow = Pantalla y compartición
settings-display-title = Pantalla del invitado y portapapeles
cfg-display-title = Pantalla y portapapeles
cfg-display-lock-aspect = Bloquear la relación de aspecto de la ventana
cfg-display-lock-aspect-note = La ventana del invitado conserva la forma de la resolución del invitado en pasos enteros; se abre a un máximo de 1080px de alto, así que un 3840x2160 o 2560x1440 bloqueado se abre a 1920x1080; se aplica a partir del siguiente inicio.
cfg-display-lock-aspect-fallback = La forma de esta resolución necesita pasos mayores de los que permite el motor, así que el bloqueo pasa a ajustar la ventana; la forma válida más cercana es { $shape }.
cfg-resolution-shape-note = Con «Bloquear la relación de aspecto de la ventana» activada, la ventana se abre en esa forma en pasos enteros, como máximo 1080px de alto: un 3840x2160 o 2560x1440 bloqueado se abre a 1920x1080. Sin bloqueo, se usa exactamente el tamaño elegido.
cfg-display-count = Pantallas
cfg-display-count-note = Todas las pantallas usan la misma resolución por ahora; el número se aplica en el próximo inicio.
cfg-display-auto-res = Resolución automática a partir de la pantalla de destino
cfg-display-auto-res-note = Ajusta la resolución del invitado a la pantalla elegida en cada inicio; el selector de resolución sigue disponible como alternativa.
cfg-display-borderless = Ventana del invitado sin bordes
cfg-display-borderless-note = Oculta el marco de la ventana del invitado mientras la VM está en ejecución; el marco se restaura al detener la VM.
cfg-display-host-drop = Enviar al invitado los archivos arrastrados a la ventana del invitado
cfg-display-host-drop-note = Los archivos arrastrados a la ventana del motor se entregan al invitado como un arrastre nativo en la posición del puntero; se aplica en el próximo inicio.
cfg-display-host-drop-unsupported = El motor instalado no admite arrastrar desde el host — actualiza el motor para usar esto.
cfg-display-ime-bridge = Puente IME de Windows
cfg-display-ime-bridge-note = Envía el texto compuesto con un IME de Windows (CJK, emoji, voz) directamente al invitado en lugar de a la ventana de QEMU. Requiere el agente invitado; se instala un gancho de teclado de bajo nivel mientras la VM está en ejecución.
cfg-display-ime-bridge-windows-only = Solo Windows.
cfg-fullscreen-hotkey = Tecla de pantalla completa
cfg-fullscreen-hotkey-note = Mientras la ventana del invitado tiene el foco, esta combinación alterna la pantalla completa (solo Windows; en Linux aún no se registra ninguna tecla global). Nunca envía teclas al invitado. Esc también sale de la pantalla completa mientras la ventana del invitado tiene el foco (solo Windows), para que un invitado a pantalla completa en un solo monitor nunca se convierta en una trampa.
cfg-fullscreen-hotkey-invalid = Esa combinación no es válida o está reservada por Windows (se requiere un modificador, excepto en F1-F12).
cfg-fullscreen-hotkey-windows-only = El atajo de pantalla completa solo funciona en Windows.
settings-clipboard-eyebrow = Portapapeles
settings-clipboard-title = Política de sincronización del portapapeles
cfg-clipboard-enabled = Sincronización del portapapeles activada
cfg-clipboard-enabled-note = Desactivada, ningún contenido se mueve entre el equipo anfitrión y el invitado en ninguna dirección.
cfg-clipboard-direction = Dirección
cfg-clipboard-direction-bidirectional = Ambas direcciones
cfg-clipboard-direction-host-to-guest = Anfitrión → invitado
cfg-clipboard-direction-guest-to-host = Invitado → anfitrión
cfg-clipboard-text = Sincronizar texto
cfg-clipboard-text-note = Copia texto plano entre los portapapeles del anfitrión y del invitado.
cfg-clipboard-files = Sincronizar archivos
cfg-clipboard-files-note = Copia archivos entre los portapapeles del anfitrión y del invitado, no solo texto.
cfg-clipboard-images = Sincronizar imágenes
cfg-clipboard-images-note = Copia imágenes PNG entre los portapapeles del anfitrión y del invitado, no solo texto.
settings-shared-title = Carpetas compartidas adicionales
settings-vm-eyebrow = Máquina
settings-vm-title = Tamaño y dispositivos de la VM
settings-vm-ram = RAM (MiB)
settings-vm-vcpus = vCPU
settings-vm-save-sizing = Guardar tamaño
settings-vm-disk-controller = Controladora de disco
cfg-disk-controller-nvme = NVMe
cfg-disk-controller-ahci = SATA (AHCI)
settings-vm-graphics = Gráficos
settings-vm-graphics-reims = reims-vgpu (acelerado)
settings-vm-graphics-svga = VMware SVGA (modo seguro)
settings-vm-graphics-lavapipe = Lavapipe (diagnóstico)
settings-vm-graphics-lavapipe-note = Lavapipe es un modo de diagnóstico guardado en vm.toml. No se puede seleccionar aquí: reims-ctl no tiene un valor de gráficos para él, por lo que la VM iniciada usa el dispositivo predeterminado del motor. Elige Reims o Modo seguro para cambiar el modo guardado.
settings-vm-resolution = Resolución
settings-vm-audio = Audio (dispositivos de sonido)
settings-vm-audio-note = Dos dispositivos de sonido virtio: un altavoz y un micrófono. Se aplica en el siguiente inicio.
settings-vm-next-start = Los cambios se aplican en el siguiente inicio. La controladora de disco solo puede cambiarse si no hay un instalador adjunto.
settings-shared-default = Solo se comparte la carpeta ReimsShare predeterminada.
settings-shared-readonly = solo lectura
act-display-saved = Ajustes de pantalla guardados
act-display-saved-log = Ajustes de pantalla guardados en vm.toml.
act-ime-hook-started-log = Gancho del puente IME de Windows instalado.
act-ime-hook-failed-log = Error al instalar el gancho del puente IME de Windows: { $error }
act-ime-dispatch-dropped-log = El puente IME descartó { $count } frase(s): el transporte del invitado no estaba disponible.
act-display-not-saved = No se pudieron guardar los ajustes de pantalla: { $error }
act-display-save-failed-log = Falló el guardado de los ajustes de pantalla.
act-clipboard-policy-saved = Política del portapapeles guardada
act-clipboard-policy-saved-log = Política del portapapeles guardada en vm.toml.
act-clipboard-policy-not-saved = No se pudo guardar la política del portapapeles: { $error }
act-vm-sizing-saved = Tamaño de la VM guardado: se aplica en el siguiente inicio.
act-vm-sizing-saved-log = Tamaño de la VM guardado en vm.toml.
act-vm-sizing-not-saved = No se pudo guardar el tamaño de la VM: { $error }
act-vm-disk-bus-saved = Controladora de disco guardada: se aplica en el siguiente inicio.
act-vm-disk-bus-saved-log = Controladora de disco guardada en vm.toml.
act-vm-disk-bus-not-saved = No se pudo guardar la controladora de disco: { $error }
act-vm-disk-bus-installer = Expulsa el instalador antes de cambiar la controladora de disco.
act-vm-graphics-saved = Modo gráfico guardado: se aplica en el siguiente inicio.
act-vm-graphics-saved-log = Modo gráfico guardado en vm.toml.
act-vm-graphics-not-saved = No se pudo guardar el modo gráfico: { $error }
act-vm-audio-saved = Ajuste de audio guardado: se aplica en el siguiente inicio.
act-vm-audio-saved-log = Ajuste de audio guardado en vm.toml.
act-vm-audio-not-saved = No se pudo guardar el ajuste de audio: { $error }
act-vm-resolution-saved = Resolución guardada: se aplica en el siguiente inicio.
act-vm-resolution-saved-log = Resolución guardada en vm.toml.
act-vm-resolution-not-saved = No se pudo guardar la resolución: { $error }
act-applies-next-start = Se aplica en el siguiente inicio de la VM
act-importing-disk = Importando disco existente…
act-importing-disk-desc = Convirtiendo el disco a qcow2 en la carpeta de la VM.
act-cancelling-import = Cancelando la importación del disco…
act-disk-import-failed = La importación del disco no terminó
act-disk-import-failed-status = La importación del disco falló: { $error }
act-disk-import-failed-log = La importación del disco falló: { $error }
act-bridge-agent-prepare-failed-log = No se pudieron actualizar los archivos del agente invitado: { $error }
act-bridge-folders-log = No se pudo actualizar el manifiesto de carpetas compartidas para el agente invitado: { $error }
about-no-engine = Ningún motor seleccionado
about-diagnostics =
    Reims Studio { $version }
    equipo anfitrión: { $host } ({ $arch })
    carpeta portátil: { $root }
    motor: { $engine }
    VM: { $vm }
    RAM: { $ram } MiB · vCPU: { $vcpus }
    suspensión posible: { $suspend }
about-hl-eyebrow = Qué puedes hacer
about-hl-title = Destacados
about-meta-features = características
about-hl-lifecycle = Ciclo de vida de la VM
about-hl-lifecycle-desc = Iniciar, detener, suspender y reanudar mediante el reims-ctl incluido; el lanzador nunca construye su propio comando QEMU.
about-hl-snapshots = Instantáneas
about-hl-snapshots-desc = Puntos de restauración internos del disco, con una tabla con fechas, confirmación de restauración y compactación QCOW2 sin copiar el disco.
about-hl-guest-tools = Herramientas del invitado
about-hl-guest-tools-desc = Sincronización bidireccional del portapapeles y una carpeta compartida WebDAV montada en macOS en ~/ReimsShare; suelta archivos sobre esta ventana para enviarlos.
about-hl-diagnostics = Diagnóstico
about-hl-diagnostics-desc = Vista previa de pantalla QMP en vivo, comprobaciones del equipo con correcciones guiadas y un diagnóstico copiable para informes de errores.
about-hl-portable = Portátil
about-hl-portable-desc = Sin instalador ni claves de registro: motores, VM, ajustes y cachés se almacenan en esta carpeta y se mueven con ella.
about-docs-eyebrow = Documentación
about-docs-title = Guías en este repositorio
about-meta-docs = docs
about-docs-body = Inicio rápido, arquitectura, compilaciones del motor y resolución de problemas: las mismas páginas a las que enlazan las demás pantallas, en un único lugar.
about-doc-quick-start = Inicio rápido
about-doc-architecture = Arquitectura
about-doc-engine-builds = Compilaciones del motor
about-doc-troubleshooting = Resolución de problemas
about-doc-ui-style = Estilo de la interfaz
about-doc-changelog = Registro de cambios
about-project-eyebrow = Proyecto
about-project-title = Enlaces y soporte
about-project-body = El código, las notas de versión y el rastreador de incidencias están en GitHub.
about-repository = Repositorio
about-releases = Releases
about-report-issue = Informar de un problema
about-credits-eyebrow = Créditos
about-credits-title = Construido sobre código abierto
about-meta-upstream = proyecto original
about-credits-body = iced y shadcn-iced para la interfaz, QEMU para el emulador, OpenCore para el cargador de arranque y la bifurcación reims-vgpu para la GPU virtual.
about-credits-body2 = La CI de este repositorio compila los motores desde steelbrain/reims-vgpu (controladores del invitado y GPU) y steelbrain/qemu-reims-vgpu (QEMU con correcciones incorporadas). El lanzador en sí nunca compila un motor.
about-credit-vgpu = reims-vgpu (controladores)
about-credit-qemu = qemu-reims-vgpu (bifurcación de QEMU)
about-credit-pins = Versiones fijadas del motor y documento de compilación
about-trademark = macOS es una marca de Apple Inc. Reims Studio no incluye software de Apple.

# --- Engine page ---

ep-summary-title = Compilación activa y procedencia
ep-summary-meta = ¿de quién es esta compilación?
ep-kv-active = Activa para la VM
ep-kv-installed-here = Instaladas aquí
ep-kv-catalog = Catálogo
ep-no-engine = aún sin motor instalado
ep-src-remote = Versión de GitHub (actualizada)
ep-src-cached = caché local (copia sin conexión)
ep-src-empty = aún no descargado
ep-summary-body = Un motor es un paquete compilado por la CI: los controladores del sistema invitado de reims-vgpu y la GPU virtual (steelbrain/reims-vgpu), además de QEMU con correcciones incorporadas (steelbrain/qemu-reims-vgpu). Este lanzador nunca compila un motor; lo descarga, lo comprueba y lo selecciona.
ep-build-docs = Documentación de compilación
ep-builds-title = Compilaciones publicadas
ep-badge-active = Activa
ep-badge-newer = Hay una más reciente
ep-row-meta = { $size } · macOS { $range }
ep-undated = sin fecha
ep-none-title = Ninguna compilación seleccionada
ep-detail-empty-title = Aún nada que mostrar
ep-detail-empty-hint = Actualiza el catálogo desde GitHub y luego elige una compilación a la izquierda.
ep-active-vm = Activa para la VM
ep-not-installed = No instalada
ep-ready = Lista para usar
ep-use-for-vm = Usar para la VM
ep-detail-title = Compilación seleccionada
ep-detail-meta = Detalles y notas de versión
ep-provenance = Procedencia — revisiones fijadas del proyecto original a partir de las cuales se compiló este paquete:
ep-kv-archive = Archivo
ep-kv-qemu-fork = Bifurcación de QEMU
ep-release-page = Página de GitHub Releases

# --- Settings: remaining cards ---

set-engine-title = Compilación activa
set-engine-meta = Explora e instala en la página Motor
set-engine-none-line = Aún no hay motor seleccionado.
set-ready-vm = Lista para la VM
set-manage-engines = Gestionar motores
set-checks-meta = Se ejecutan automáticamente en cada inicio
set-no-report = Aún sin informe.
set-probes-busy = Las comprobaciones del equipo se ejecutan en segundo plano; la ventana sigue disponible.
set-probes-pending = Las comprobaciones del equipo se ejecutan en segundo plano y aparecerán aquí cuando terminen.
set-last-run = Última ejecución: { $when }
ago-not-run = aún no ejecutado
set-checking = Comprobando…
set-run-checks = Ejecutar comprobaciones del equipo
set-blockers-note = Los bloqueos siempre se aplican; los avisos son orientativos.
set-tuning-eyebrow = Ajustes del equipo anfitrión
set-tuning-title = Cambios opcionales del sistema
set-tuning-meta = Se requiere elevación
set-no-tweaks = La última comprobación no propuso ajustes del equipo anfitrión.
set-fix-all = Corregir todo lo posible
set-fix-all-note = Aplica cada corrección rápida una por una; tu sistema operativo pedirá derechos de administrador en cada paso.
set-applied = Aplicada
set-needs-attention = Necesita atención
set-apply-elevation = Aplicar con elevación
set-ports-eyebrow = Avanzado
set-ports-title = Puertos y GPU
set-bridge-port = Puerto del puente
set-qmp-port = Puerto QMP
set-vulkan-gpu = GPU compatible con Vulkan
set-gpu-placeholder = 10de:2204 (vacío = valor predeterminado del equipo anfitrión)
set-ports-note = Cambia los puertos solo si otro programa ya ocupa el predeterminado.
settings-keymap-eyebrow = Entrada del invitado
settings-keymap-title = Atajos de teclado
settings-keymap-preset = Preajuste
settings-keymap-preset-raw = Sin traducir
settings-keymap-preset-mac = Atajos de macOS
settings-keymap-preset-custom = Personalizado
settings-keymap-ctrl = Control
settings-keymap-alt = Alt / Option
settings-keymap-super = Tecla Windows / Super
settings-keymap-shift = Shift
settings-keymap-target-ctrl = Ctrl
settings-keymap-target-alt = Option (Alt)
settings-keymap-target-meta = ⌘ Cmd
settings-keymap-target-none = Ignorar
settings-keymap-preview = { $from } → { $to } en el invitado
settings-keymap-note = Primero se aplican las combinaciones exactas y luego las filas de modificadores de arriba. Solo se aplica al comando key de la CLI: la escritura de configuración del invitado y la ventana de QEMU no se ven afectadas.
settings-keymap-target-shift = Shift
settings-keymap-bindings-vm = Combinaciones propias — esta VM
settings-keymap-bindings-empty-vm = Esta VM aún no tiene combinaciones: añade una abajo.
settings-keymap-binding-host = Combinación del host
settings-keymap-binding-guest = Combinación del invitado
settings-keymap-binding-add = Añadir regla
settings-keymap-binding-delete = Eliminar regla
settings-keymap-binding-error = Esta combinación no se puede enviar tal cual: corrígela o elimina la fila.
settings-keymap-chip-alt-space = Alt+Space → Cmd+Space
settings-keymap-chip-alt-tab = Alt+Tab → Cmd+Tab
set-save-settings = Guardar ajustes
set-render-command = Generar el comando QEMU
set-maint-eyebrow = Mantenimiento
set-maint-title = Configuración y carpetas
set-maint-meta = Rara vez necesario
set-maint-body = Al volver a ejecutar la configuración, el asistente se muestra de nuevo sin borrar la VM.
set-rerun-setup = Volver a ejecutar la configuración
set-create-arm = Crear VM arm64

# --- Actions: shell / tray / settings form ---

act-setup-incomplete = La configuración aún no está completa: la VM debe arrancar con éxito.
act-setup-complete = Configuración completa. Ya puedes usar el panel.
act-setup-skipped = Configuración omitida: las VM existentes se abrieron en el panel
act-setup-flag-written = no se pudo escribir setup_done.flag: { $error }
act-setup-complete-log = configuración completa
act-setup-flag-removed = no se pudo eliminar setup_done.flag: { $error }
act-opened-doc = Documentación abierta: { $url }
act-browser-failed = El navegador no pudo arrancar: { $error }
act-copied = Copiado al portapapeles.
act-opened-path = Abierto { $path }
act-could-not-open = No se pudo abrir { $path }: { $error }
act-log-paused = registro en pausa
act-log-resumed = registro reanudado
act-cancelling-update = Cancelando la descarga de la actualización…
act-window-minimized-log = cierre de ventana solicitado; minimizada en la bandeja del sistema en lugar de salir
act-tray-hidden-log = cierre de ventana solicitado; ocultada en la bandeja del sistema en lugar de salir
act-tray-hide-failed-log = ocultación real no disponible; minimizada en la bandeja del sistema en lugar de salir
act-tray-start-hidden-unavailable-log = iniciada con --background pero no hay icono de bandeja disponible; la ventana permanece visible
act-tray-hide-on = Cerrar la ventana la ocultará en la bandeja (o la minimizará donde ocultarla no esté disponible).
act-tray-hide-off = Cerrar la ventana cerrará el lanzador.
act-tray-screenshot-copied = Captura de pantalla copiada al portapapeles.
act-tray-screenshot-failed = La captura de pantalla falló: { $error }
act-tray-autostart-on = Reims Studio se abrirá oculto al iniciar sesión.
act-tray-autostart-off = Reims Studio ya no se abrirá al iniciar sesión.
act-tray-autostart-vm-on = La VM se iniciará al abrir la app.
act-tray-autostart-vm-off = La VM ya no se iniciará automáticamente al abrir la app.
act-tray-autostart-failed = No se pudo escribir la entrada de inicio automático: { $error }
act-settings-tray-unavailable-hint = No se detectó ningún host de bandeja del sistema en este escritorio; la ventana se minimizará en la barra de tareas en lugar de ocultarse en la bandeja (un host StatusNotifier, p. ej. un complemento de panel o la extensión AppIndicator de GNOME, proporciona el icono).
act-settings-tray-unavailable-hint-generic = No hay ningún icono de bandeja disponible en este sistema; la ventana se minimizará en la barra de tareas en lugar de ocultarse en la bandeja.
act-tray-not-saved = El ajuste de la bandeja del sistema no se guardó: { $error }
act-creating-vm = Creando VM
act-writing-vm = Escribiendo { $name } y su imagen OpenCore
act-vm-not-created = VM no creada
act-forward-saved = Reenvío guardado: se aplicará a partir del siguiente arranque.
act-forwards-saved-log = reenvíos de la VM guardados
act-forward-not-saved = El reenvío no se guardó: { $error }
act-forwards-save-failed-log = falló el guardado de los reenvíos: { $error }
act-keymap-saved = Mapa de teclas guardado — los comandos key de la CLI lo usan desde el siguiente comando.
act-keymap-saved-log = mapa de teclas de la VM guardado
act-keymap-not-saved = El mapa de teclas no se guardó: { $error }
act-keymap-save-failed-log = falló el guardado del mapa de teclas de la VM: { $error }
act-forward-exists = Ese reenvío ya existe.
act-remove-forward-log = reenvío eliminado { $hostfwd }
act-forward-ports-invalid = Los puertos de un reenvío son números de 1 a 65535.
act-settings-saved-status = Ajustes guardados en settings.toml.
act-settings-saved-log = ajustes guardados
act-settings-saved-title = Ajustes guardados
act-settings-not-saved-status = Los ajustes no se guardaron: { $error }
act-settings-not-saved-title = Ajustes no guardados

# --- Actions: Doctor ---

act-doctor-fresh = Las comprobaciones del equipo siguen siendo actuales; no hace falta repetirlas.
act-applying-fix = Aplicando { $title }…
act-fix-queue-restart-left = Todas las correcciones rápidas están aplicadas; los cambios que requieren reinicio quedan pendientes de aplicación manual.
act-no-quick-fixes = No hay correcciones rápidas pendientes.
act-fix-applied-status = { $label } aplicado. { $output }
act-done-word = Hecho.
act-fix-applied-log = corrección del equipo anfitrión aplicada: { $label }
act-restart-required-log = hace falta un reinicio para aplicar los nuevos ajustes del equipo anfitrión
act-fix-rerunning = Corrección aplicada. Se están repitiendo las comprobaciones…
act-no-restart-pending = No hay reinicio pendiente.
act-restart-confirm = Haz clic en Reiniciar el equipo otra vez para confirmar.
act-restart-requested = Reinicio solicitado. El equipo se reiniciará.
act-all-quick-applied = Todas las correcciones rápidas aplicadas.
act-applying-fix-elevation = Aplicando { $title }: tu sistema operativo pedirá derechos de administrador.
act-checking-title = Comprobando este equipo
act-checking-desc = Comprobando el equipo, la GPU y las herramientas instaladas
act-doctor-done-log = Comprobaciones Pre-Flight completadas con las comprobaciones del equipo
act-doctor-complete = Comprobaciones del equipo completas. Revisa los resultados más abajo.
act-doctor-new-first =
    { $count ->
        [one] 1 hallazgo nuevo: { $cause }
       *[other] { $count } hallazgos nuevos. Primero: { $cause }
    }
act-no-autofix-virtualization = Activa VT-x o AMD-V en la configuración del firmware del equipo (BIOS/UEFI), guarda y reinicia. Esto no se puede cambiar desde el lanzador.
act-no-autofix-vulkan = Instala el entorno de ejecución de Vulkan para el controlador de tu GPU (o las herramientas del SDK de Vulkan para diagnóstico). Se necesita una GPU para la ventana del sistema invitado.
act-no-autofix-generic = Este hallazgo no tiene corrección automática; sigue su descripción.
act-guest-network-not-restored = no se restauró la red del sistema invitado: { $error }

# --- Actions: catalog & install ---

act-catalog-downloading = Descargando el catálogo de motores desde GitHub…
act-refreshing-engines = Actualizando motores
act-downloading-index = Descargando el índice de versiones
act-catalog-refreshed-log =
    { $count ->
        [one] catálogo actualizado en segundo plano: 1 compilación
       *[other] catálogo actualizado en segundo plano: { $count } compilaciones
    }
act-catalog-refresh-failed-log = la actualización en segundo plano del catálogo falló (se conserva la caché): { $error }
act-engine-selected = Motor seleccionado { $id }
act-engine-selected-log = motor seleccionado { $id }
act-stop-vm-engine = Detén la VM antes de cambiar su compilación de motor.
act-select-engine-first = Selecciona primero un motor.
act-no-vm-to-update = Sin VM que actualizar: { $error }
act-vm-now-uses = La VM ahora usa { $id }
act-vm-reprovisioned-log = VM reconfigurada con { $id }
act-channel-cached = Canal de motores: { $channel } (caché local)
act-select-engine-url = Selecciona un motor antes de copiar su URL.
act-opened-release = Página de GitHub Releases abierta: { $url }
act-no-release-url = Este motor no tiene URL de la página de GitHub Releases.
act-catalog-loaded =
    { $count ->
        [one] Cargada 1 compilación de motor desde la versión publicada en GitHub.
       *[other] Cargadas { $count } compilaciones de motor desde la versión publicada en GitHub.
    }
act-catalog-log =
    { $count ->
        [one] catálogo: 1 compilación
       *[other] catálogo: { $count } compilaciones
    }
act-offline-cached = Sin conexión — mostrando el catálogo en caché. { $error }
act-catalog-unavailable = Catálogo no disponible: { $error }
act-catalog-refresh-failed = la actualización del catálogo falló: { $error }
act-select-engine-install = Selecciona un motor antes de instalarlo.
act-downloading-engine = Descargando { $id }…
act-installing-engine = Instalando motor
act-downloading = Descargando { $id }
act-remove-installer-failed = No se pudo eliminar el instalador antiguo: { $error }
act-vm-registered-starting = VM registrada en reims-ctl; arrancándola…
act-starting-vm = Arrancando VM
act-restarting-vm = Reiniciando VM
act-deleting-vm = Eliminando VM
act-registering-launching = Registrando y lanzando QEMU
act-installer-failed-status = El instalador falló: { $error }
act-installer-failed = El instalador falló
act-installer-prep-failed-log = la preparación del instalador falló: { $error }
act-cancelling-download = Cancelando la descarga…
act-engine-installed-status = Motor descargado, verificado e instalado.
act-engine-installed-log = motor instalado
act-engine-install-failed = La instalación del motor falló: { $error }
act-engine-install-failed-log = la instalación del motor falló: { $error }
act-engine-installed-title = Motor instalado
act-engine-install-failed-title = La instalación del motor falló
act-downloading-installer = Descargando el instalador de macOS { $version }…
act-preparing-installer = Preparando el instalador de macOS
act-starting-download = Iniciando descarga…

# --- Actions: VM lifecycle ---

act-vm-saved-log = VM { $name } guardada: { $ram } MiB, { $vcpus } vCPU
act-host-settings-applied-log = ajustes de OpenCore del equipo anfitrión aplicados automáticamente
act-host-settings-failed-log = fallaron los ajustes de OpenCore del equipo anfitrión: { $error }
act-vm-created-title = VM creada
act-vm-created-desc = { $name } · { $ram } MiB, { $vcpus } vCPU
act-vm-not-created-status = La VM no se creó: { $error }
act-eject-suspended-first = Reanuda o descarta el estado de suspensión antes de expulsar el instalador.
act-installer-ejected = Instalador expulsado para el siguiente arranque de la VM.
act-installer-ejected-log = instalador expulsado de la VM
act-eject-failed = No se pudo expulsar el instalador: { $error }
act-command-rendered = Comando QEMU generado; revisa los registros.
act-command-failed = El comando falló: { $error }
act-vm-started-title = VM arrancada
act-qemu-running-installer = QEMU se está ejecutando con el instalador de macOS adjunto.
act-vm-resumed-msg = VM reanudada desde su estado guardado
act-vm-did-not-start-status = La VM no arrancó: { $error }
act-vm-did-not-start = La VM no arrancó
act-snap-list-failed-log = la lista de instantáneas falló: { $error }
act-suspended-status = VM suspendida · { $size } guardados
act-suspend-failed = La suspensión falló: { $error }
act-resume-failed = La reanudación falló: { $error }
act-compacted-status = Disco compactado: { $reclaimed } recuperados ({ $before } -> { $after })
act-compaction-failed = La compactación del disco falló: { $error }
act-snap-failed = La instantánea ({ $verb }) falló: { $error }
act-snap-verb-create = creación
act-snap-verb-restore = restauración
act-snap-verb-delete = eliminación
act-snap-working-create = Creando instantánea
act-snap-working-restore = Restaurando instantánea
act-snap-working-delete = Eliminando instantánea
snap-op-create = instantánea { $tag } creada
snap-op-restore = instantánea { $tag } restaurada
snap-op-delete = instantánea { $tag } eliminada
act-snap-name-required = se requiere el nombre de la instantánea
act-snap-name-too-long = el nombre de la instantánea debe tener como máximo 64 caracteres
act-snap-name-invalid = el nombre de la instantánea contiene caracteres inválidos
act-arm-created = VM arm64 creada; consulta los registros para ver su estado.
ctl-label-stop = Detención de la VM
ctl-label-status = Estado de la VM
ctl-label-arm = VM arm64
ctl-label-force-stop = Detención forzada de la VM
ctl-success-stop = VM detenida
ctl-success-status = Estado de la VM
ctl-success-arm = VM arm64
ctl-success-force-stop = VM detenida a la fuerza
act-ctl-reply = { $label }: { $reply }
act-ctl-failed = { $label } falló: { $error }
act-arm-needs-host = Las VM arm64 necesitan un Mac con arm64 o un equipo Linux como anfitrión.
act-install-engine-first = Instala primero un motor.
act-no-arm-ctl = Este paquete de motor no contiene reims-ctl para las VM arm64.
act-creating-arm = Creando la VM arm64 con reims-ctl…
act-qemu-not-found = Proceso QEMU aún no encontrado; se omitió el ajuste del equipo anfitrión
act-host-tuning-failed-log = falló el ajuste del equipo anfitrión: { $error }
act-screen-blank-log = la captura de pantalla estaba en blanco; se conserva el último fotograma
act-flag-cleared-log = ui_booting.flag borrado tras 3 s
act-flag-not-cleared-log = no se pudo borrar ui_booting.flag: { $error }
act-qemu-stopped-unexpectedly = QEMU se detuvo inesperadamente; la vista previa conserva el último fotograma.
act-qemu-gone-log = El proceso QEMU desapareció; la VM ya no está en ejecución
act-vm-adopted-log = VM ya en ejecución adoptada

# --- Actions: snapshots / suspend ---

act-no-engine-snapshots = Ningún motor seleccionado para instantáneas.
act-resume-first-snapshots = Reanuda o descarta el estado de suspensión antes de modificar las instantáneas.
act-stop-vm-snapshots = Detén la VM antes de modificar las instantáneas.
act-stop-vm-delete = Detén la VM antes de eliminarla.
act-resume-first-restart = Reanuda o descarta el estado de suspensión antes de reiniciar.
act-vm-deleted-log = VM eliminada
act-delete-vm-failed = No se pudo eliminar la VM: { $error }
act-suspend-unsupported = Esta compilación del motor no puede suspender el sistema invitado: no declara compatibilidad con vm-suspend.
act-suspend-space = Espacio libre insuficiente para suspender: se necesitan unos { $need } de espacio libre y solo hay { $free }.
act-suspending-vm = Suspendiendo VM
act-saving-guest-state = Guardando el estado del sistema invitado en disco
act-no-engine-resume = Ningún motor seleccionado para reanudar la VM.
act-resuming-vm = Reanudando VM
act-restoring-state = Restaurando el estado guardado del sistema invitado
act-suspend-discarded = Estado de suspensión descartado.
act-suspend-discarded-log = estado de suspensión descartado
act-discard-failed = No se pudo descartar el estado de suspensión: { $error }
act-discard-failed-log = falló el descarte del estado de suspensión: { $error }
act-resume-first-compact = Reanuda o descarta el estado de suspensión antes de compactar el disco.
act-stop-vm-compact = Detén la VM antes de compactar su disco.
act-no-engine-compact = Ningún motor seleccionado para la compactación del disco.
act-compacting-disk = Compactando disco
act-compacting-desc = Reconstruyendo disk.qcow2 sin bloques eliminados
act-resume-first-resize = Reanuda la VM o descarta el estado de suspensión antes de redimensionar el disco.
act-stop-vm-resize = Detén la VM antes de redimensionar su disco.
act-no-engine-resize = Ningún motor seleccionado para redimensionar el disco.
act-resizing-disk = Redimensionando el disco
act-resized-status = Disco redimensionado: { $before } -> { $after }
act-resize-expanded-marked = Expansión de APFS del invitado marcada como hecha.

# --- Actions: bridge ---

act-bridge-stopped-log = servicio de puente del sistema invitado detenido
act-bridge-failed-status = El puente del sistema invitado falló: { $error }
act-bridge-failed-log = el puente del sistema invitado falló: { $error }
act-clipboard-pushed-log = portapapeles del equipo anfitrión enviado al sistema invitado
act-clipboard-push-failed-log = falló el envío del portapapeles: { $error }
act-paste-failed-log = error al pegar en el sistema invitado: { $error }
act-guest-frontmost-log = app en primer plano en el sistema invitado: { $app }
act-clipboard-applied-log = { $count } bytes del portapapeles aplicados desde el sistema invitado
act-guest-agent-reinstall-copied = Instalador del agente invitado copiado al portapapeles. En el sistema invitado: enfoca Terminal, pega (Cmd+V), pulsa Intro y haz clic en Permitir en cualquier solicitud de permisos de macOS.
act-guest-agent-reinstall-failed = No se pudieron preparar los archivos del agente invitado para la reinstalación: { $error }
act-guest-agent-reinstall-no-port = El puerto del puente no es válido: establece un puerto de puente numérico en Ajustes y vuelve a intentar la reinstalación.
act-drop-copy-failed = No se pudo copiar el archivo soltado: { $error }
act-drop-copy-failed-log = la copia del archivo soltado falló: { $error }
act-drop-stage-partial =
    { $count ->
        [one] 1 archivo soltado no se entregó
       *[other] { $count } archivos soltados no se entregaron
    }
act-bridge-port-invalid-log = puente del sistema invitado no iniciado: puerto del puente no válido
act-bridge-port-agent-stale = El agente invitado sigue usando el puerto { $old } hasta que se reinstalen las herramientas del invitado
act-bridge-started-log = servicio de puente del sistema invitado iniciado en el proceso del lanzador
act-files-copied =
    { $count ->
        [one] 1 archivo copiado a ReimsShare/incoming
       *[other] { $count } archivos copiados a ReimsShare/incoming
    }
act-drop-gone = { $path } ya no existe
act-drop-create-folder = no se puede crear la carpeta de entrantes: { $error }
act-drop-read = no se puede leer { $path }: { $error }
act-drop-create = no se puede crear { $path }: { $error }
act-drop-list = no se puede listar { $path }: { $error }
act-drop-list-folder = no se puede listar la carpeta soltada: { $error }
act-drop-copy = no se puede copiar { $path }: { $error }
act-frontmost-vm-off = Inicia primero la máquina virtual: los archivos van al invitado en ejecución.
act-frontmost-agent-off = El agente invitado aún no se ha conectado: ejecuta la configuración única en Herramientas del invitado.
act-frontmost-clipboard-off = La sincronización de archivos del portapapeles está desactivada para esta VM: activa primero los archivos en la política del portapapeles.
act-frontmost-no-files = Aún no hay archivos en la carpeta de entrantes: colócalos allí o usa el selector.
act-frontmost-sending = Enviando archivos al portapapeles del invitado…
act-frontmost-sent =
    { $count ->
        [one] 1 archivo enviado al portapapeles del invitado
       *[other] { $count } archivos enviados al portapapeles del invitado
    }
act-frontmost-clip-write-failed = No se pudieron poner los archivos en el portapapeles de este PC: { $error }
act-frontmost-paste-failed = No se pudo pulsar Cmd+V en el invitado: { $error }
act-frontmost-paste-timeout = Los archivos nunca llegaron al portapapeles del invitado: comprueba la sincronización del portapapeles y pega con Cmd+V en el invitado tú mismo.
act-frontmost-not-syncable = Ninguno de estos archivos cabe en los límites de tamaño del portapapeles del invitado: envía archivos más pequeños.
act-frontmost-pick-unavailable = No hay selector de archivos en este sistema: copia los archivos a la carpeta de entrantes.

# --- Actions: self-update ---

act-update-dismissed-log = actualización v{ $version } descartada; silencio
act-update-available-log = actualización disponible: v{ $version }
act-update-check-none-log = comprobación de actualizaciones: no hay versión más nueva para este sistema
act-update-check-failed-log = la comprobación de actualizaciones falló: { $error }
act-downloading-update-log = descargando actualización v{ $version }
act-update-downloaded-log = actualización v{ $version } descargada y verificada: { $path }
act-update-no-candidate = la descarga de la actualización terminó sin candidato
act-update-downloaded-status = Actualización descargada y verificada.
act-update-cancelled-log = descarga de la actualización cancelada
act-update-download-failed-log = la descarga de la actualización falló: { $error }
act-update-download-failed-status = La descarga de la actualización falló: { $error }
act-update-staged-log = actualización preparada ({ $script }); se reiniciará para instalarla
act-update-install-failed-status = La instalación de la actualización falló: { $error }
act-update-install-failed-log = la instalación de la actualización falló: { $error }
act-autoupdate-on = Comprobaciones automáticas de actualizaciones activadas.
act-autoupdate-off = Comprobaciones automáticas de actualizaciones desactivadas.
act-autoupdate-not-saved = El ajuste de comprobación de actualizaciones no se guardó: { $error }
act-update-channel = Canal de actualización del lanzador: { $channel }.
act-update-ready-discarded-log = se descartó la actualización v{ $version } lista tras cambiar de canal
act-engine-update-available-log = actualización del motor disponible: { $new } (en uso: { $current })
act-engine-update-skipped-incompatible-log = actualización del motor { $id } omitida: incompatible con esta versión del lanzador
act-engine-incompatible = El motor es incompatible con este lanzador: { $error }
act-engine-update-check-failed-log = la comprobación del catálogo de motores falló: { $error }
act-engine-autoupdate-not-saved = La suscripción a actualizaciones del motor no se guardó: { $error }
act-engine-channel-subscribed = Actualizaciones del motor desde { $channel } activadas.
act-engine-channel-unsubscribed = Actualizaciones del motor desde { $channel } desactivadas.

# --- Boot ---

boot-settings-recreated-failed = no se pudo volver a crear settings.toml: { $error }
boot-settings-invalid-backup = settings.toml no era válido; se guardó una copia de seguridad en { $path }
boot-folder-unavailable = carpeta portátil no disponible: { $error }
boot-settings-not-written = no se pudo escribir settings.toml: { $error }
act-boot-started-log = Reims Studio arrancó con { $backend }
act-boot-channel-log = canal de motores: { $channel }
act-boot-settings-present-log = settings.toml predeterminado presente
act-boot-catalog-count-log =
    { $count ->
        [one] 1 compilación de motor disponible localmente
       *[other] { $count } compilaciones de motor disponibles localmente
    }
act-boot-catalog-unavailable-log = catálogo local no disponible: { $error }
act-boot-catalog-loaded = Catálogo local de motores cargado.
act-boot-no-catalog = Aún no hay catálogo local. Elige un motor para descargarlo.
act-boot-language-log = idioma: { $tag } (sistema: { $system })
act-boot-pipe-unavailable-log = canal pipe de instancia única no disponible: canal de traspaso no vinculado (los comandos siguen ejecutándose directamente)
act-boot-tray-watcher-absent-log = No se encontró ningún host de bandeja del sistema (StatusNotifierWatcher ausente): el icono de la bandeja permanecerá oculto hasta que aparezca uno (p. ej., la extensión AppIndicator de GNOME). Cerrar la ventana la minimizará en la barra de tareas en lugar de ocultarla en la bandeja.
act-boot-tray-unverified-log = No se pudo verificar el host de bandeja del sistema al iniciar; reintentándolo en segundo plano.
act-boot-tray-ready-log = El host de bandeja del sistema apareció; el icono de la bandeja ya está disponible.

# --- Progress detail ---

act-progress-downloaded = { $done } descargados
act-progress-line = { $pct }% · { $done } / { $total }

# --- Installer worker errors ---

inst-no-engine = ningún motor seleccionado para el instalador
inst-cannot-run-util = no se puede ejecutar reims-util: { $error }
inst-cannot-read-progress = no se puede leer el progreso de reims-util
inst-cannot-read-output = no se puede leer la salida de reims-util: { $error }
inst-cannot-wait = no se puede esperar a reims-util: { $error }
inst-exited = reims-util terminó con { $status }
inst-no-image = reims-util no produjo ninguna imagen de instalador
inst-no-binary = el paquete del motor no contiene el ejecutable reims-util
inst-image-not-found = no se encontró la imagen del instalador: { $path }
inst-convert-cannot = no se puede convertir el instalador: { $error }
inst-convert-failed = la conversión del instalador falló: { $error }
act-vm-start-task-failed = La tarea de arranque de la VM falló: { $error }
vm-invalid-ram = RAM inválida: { $error }
vm-invalid-disk-size = tamaño de disco inválido: { $error }
vm-invalid-vcpus = número de vCPU inválido: { $error }
vm-resolution-format = la resolución debe tener el formato ANCHO x ALTO
vm-invalid-width = anchura inválida
vm-invalid-height = altura inválida
vm-no-engine-selected = no hay ningún motor instalado seleccionado

# --- Sync worker errors (vm/disk/snapshot/bridge) ---

disk-only-qcow2 = solo los discos qcow2 pueden compactarse (formato encontrado: { $format })
disk-unknown-format = formato desconocido
disk-overlay = no se puede compactar un disco vinculado a una imagen base; compacta la VM base
disk-snapshots-first =
    { $count ->
        [one] elimina primero la instantánea; la compactación la descartaría
       *[other] elimina primero las { $count } instantáneas; la compactación las descartaría
    }
disk-space = espacio libre insuficiente para compactar con seguridad: se necesitan unos { $need } de espacio libre y solo hay { $free }
disk-img-run = no se puede ejecutar qemu-img: { $error }
disk-img-info = qemu-img info falló: { $error }
disk-convert-run = no se puede ejecutar qemu-img convert: { $error }
disk-convert-no-pipe = qemu-img convert no devolvió un canal de salida
disk-convert-output = la salida de qemu-img convert falló: { $error }
disk-convert-wait = qemu-img convert falló: { $error }
disk-convert-failed = qemu-img convert (compactación) falló: { $detail }
disk-check-run = no se puede ejecutar qemu-img check: { $error }
disk-check-failed = la imagen compactada no superó su comprobación de integridad: { $detail }
disk-aside = no se puede mover a un lado el disco original: { $error }
disk-install = no se puede instalar el disco compactado: { $error }
disk-resize-only-qcow2 = solo los discos qcow2 pueden redimensionarse (formato encontrado: { $format })
disk-resize-overlay = no se puede redimensionar un disco vinculado a una imagen base; redimensiona el disco de la VM base
disk-resize-shrink = el tamaño nuevo { $new } debe ser mayor que el actual { $current }
disk-resize-too-large = el tamaño nuevo supera el máximo de 16 TiB
disk-resize-invalid = tamaño de disco no válido "{ $value }": se esperaba, por ejemplo, 256G o +64G
disk-resize-zero = el tamaño del disco se indica como cero; no se puede redimensionar
disk-resize-run = no se puede ejecutar qemu-img resize: { $error }
disk-resize-failed = qemu-img resize falló: { $detail }
disk-resize-verify = el tamaño del disco redimensionado no coincide: esperado { $expected }, encontrado { $actual }
disk-import-format = solo se pueden importar discos vmdk, raw o qcow2 (encontrado { $format })
disk-import-raw-device = no se puede importar un dispositivo sin formato; indica un archivo de imagen de disco
disk-import-backing = no se puede importar un disco vinculado a una imagen base; importa el disco base
disk-import-snapshots = elimina las instantáneas internas del disco antes de importar; la importación copia solo el estado actual
disk-import-source-is-destination = ese es el disco de esta VM (o un archivo de su carpeta); elige una imagen de disco en otro lugar
disk-import-donor-running = ese disco pertenece a una VM en ejecución; detenla primero o elige otro disco
disk-import-destination-exists = la VM ya tiene un disk.qcow2; importarlo lo sobrescribiría
disk-import-missing = disco de origen no encontrado: { $path }
disk-import-convert-failed = la importación del disco falló: { $detail }
disk-import-check-failed = el disco importado no pasó su comprobación de integridad: { $detail }
disk-import-verify = tamaño del disco importado no coincide: esperado { $expected }, encontrado { $actual }
disk-import-install = no se pudo instalar el disco importado: { $error }
disk-import-cancelled = importación del disco cancelada
img-no-binary = el paquete del motor no contiene el ejecutable qemu-img
img-no-disk = la VM no tiene disk.qcow2
vm-start-incoming = falló el arranque de la VM entrante: { $error }
vm-restore-args = falló la restauración de los argumentos de arranque de la VM: { $error }
vm-kexts-list = no se pueden listar los kexts del sistema invitado: { $error }
vm-util-opencore-failed = falló reims-util opencore: { $detail }
vm-firmware-missing = en el paquete del motor falta firmware/{ $name }
vm-disk-create-run = no se puede crear el disco del sistema: { $error }
vm-disk-create-failed = no se pudo crear el disco del sistema: { $detail }
clip-write-failed = la escritura del portapapeles del puente falló: { $error }
clip-read-failed = la lectura del portapapeles del puente falló: { $error }
clip-body-failed = falló el contenido del portapapeles transmitido por el puente: { $error }
clip-network-read-failed = falló la lectura de red del puente: { $error }
clip-network-body-failed = falló el contenido recibido por red a través del puente: { $error }
snap-op-failed = qemu-img snapshot { $flag } falló: { $detail }
# VM settings fields: clipboard limits, shared folders, target
# display, verbose boot, MAC address and USB passthrough.
settings-clipboard-limit-text = Tamaño máximo de texto (MiB)
settings-clipboard-limit-image = Tamaño máximo de imagen (MiB)
settings-clipboard-limit-files = Tamaño máximo de archivos (MiB)
settings-clipboard-limits-save = Guardar límites de tamaño
settings-clipboard-limits-max = Los límites se comprueban con los rangos de la política guardada al guardar (texto hasta { $text } MiB, imágenes hasta { $image } MiB, archivos hasta { $files } MiB) y se aplican de inmediato.
vm-invalid-clipboard-limit = límite de tamaño del portapapeles no válido: { $error }
vm-invalid-clipboard-limit-overflow = el límite de tamaño del portapapeles es demasiado grande
settings-shared-id = Id. de la carpeta
settings-shared-path = Ruta dentro de la carpeta portable
settings-shared-writable = Escribible para el invitado
settings-shared-add = Añadir carpeta
settings-shared-note = Las rutas son relativas a la carpeta portable y deben permanecer dentro de ella. Los cambios se aplican en el próximo inicio.
act-vm-shared-saved = Carpetas compartidas guardadas: se aplican en el próximo inicio.
act-vm-shared-saved-log = Carpetas compartidas guardadas en vm.toml.
act-vm-shared-not-saved = No se pudieron guardar las carpetas compartidas: { $error }
settings-display-target = Pantalla de destino (opcional)
settings-display-target-placeholder = Pantalla principal
settings-display-target-save = Guardar pantalla de destino
settings-display-target-note = Vacío sigue la pantalla principal; se usa con la resolución automática en el próximo inicio.
settings-vm-verbose = Arranque detallado
settings-vm-verbose-note = Añade -v al arranque del invitado para ver los mensajes iniciales. Se aplica en el próximo inicio.
act-vm-verbose-saved = Ajuste de arranque detallado guardado: se aplica en el próximo inicio.
act-vm-verbose-saved-log = Ajuste de arranque detallado guardado en vm.toml.
act-vm-verbose-not-saved = No se pudo guardar el ajuste de arranque detallado: { $error }
settings-vm-mac = Dirección MAC
settings-vm-mac-note = Seis pares de bytes hexadecimales, por ejemplo 52:54:00:11:22:33. Se aplica en el próximo inicio.
settings-vm-save-mac = Guardar dirección MAC
act-vm-mac-saved = Dirección MAC guardada: se aplica en el próximo inicio.
act-vm-mac-saved-log = Dirección MAC guardada en vm.toml.
act-vm-mac-not-saved = No se pudo guardar la dirección MAC: { $error }
settings-vm-usb-title = Dispositivos USB (paso directo)
settings-vm-usb-none = No se pasan dispositivos USB.
settings-vm-usb-device = Dispositivo USB (VID:PID)
settings-vm-usb-add = Añadir dispositivo
settings-vm-usb-note = Id. de fabricante y producto con cuatro dígitos hexadecimales cada uno, por ejemplo 1234:5678. Se aplica en el próximo inicio. En Linux, QEMU necesita una regla udev para abrir el dispositivo sin root; en Windows, instala UsbDk o vincula el dispositivo a WinUSB (por ejemplo con Zadig), de lo contrario QEMU no podrá abrirlo.
act-vm-usb-saved = Dispositivos USB guardados: se aplican en el próximo inicio.
act-vm-usb-saved-log = Dispositivos USB guardados en vm.toml.
act-vm-usb-not-saved = No se pudieron guardar los dispositivos USB: { $error }
cfg-disk-extended-l2 = Entradas L2 extendidas
cfg-disk-extended-l2-tip = Acceso más rápido en discos grandes; se aplica al crear o compactar el disco del sistema.
dash-snap-extended-l2 = Habilitar L2 extendida al compactar
dash-snap-extended-l2-note = Reescribe el disco con entradas L2 extendidas al compactar.
dash-raw-hint = Esta VM arranca desde un disco físico del host: las instantáneas, la compactación y el cambio de tamaño no están disponibles.
settings-vm-disk-cache = Caché del disco
cfg-disk-cache-default = Predeterminado
cfg-disk-cache-writeback = Writeback
cfg-disk-cache-none = Ninguno
cfg-disk-cache-unsafe = Inseguro
cfg-disk-cache-note = Modo de caché del disco del sistema. Inseguro omite los vaciados del host y puede dañar el sistema de archivos invitado si se pierde la energía; requiere confirmación. Los modos de caché pueden requerir un motor compatible.
settings-vm-disk-cache-windows = En Windows, con los motores actuales solo funciona Predeterminado: los demás modos de caché necesitan un motor con compatibilidad win32-native-aio.
act-vm-disk-cache-saved = Caché del disco guardada — se aplica en el próximo inicio.
act-vm-disk-cache-saved-log = Caché del disco guardada en vm.toml.
act-vm-disk-cache-not-saved = No se pudo guardar la caché del disco: { $error }
act-vm-disk-cache-unsafe-warn = La caché insegura requiere confirmación: los fallos del host pueden dañar el sistema de archivos invitado.
dash-disk-cache-unsafe-title = ¿Usar la caché de disco insegura?
dash-disk-cache-unsafe-desc = La caché insegura omite todos los vaciados del host. Si se pierde la energía, el sistema de archivos invitado puede dañarse. Úsala solo si aceptas ese riesgo.
dash-disk-cache-unsafe-action = Usar caché insegura
cfg-raw-disk-toggle = Paso directo de disco físico
cfg-raw-disk-tip = Arrancar esta VM desde un disco completo del host o una partición no montada (por ejemplo un volumen APFS de Boot Camp) en lugar de importar una imagen. El disco del host se usa tal cual.
cfg-raw-disk-path = Ruta del dispositivo
cfg-raw-disk-path-placeholder = <path>/to/device
cfg-raw-disk-probe = Buscar discos físicos
cfg-raw-disk-select = Discos físicos disponibles
cfg-raw-disk-note = Los discos del sistema y del portable, los volúmenes montados y las particiones EFI/MSR/WinRE nunca se ofrecen. La ruta del dispositivo también puede escribirse a mano.
act-raw-disks-found = Se encontraron { $count } candidatos a disco físico.
act-raw-disks-probe-failed = La búsqueda de discos físicos falló: { $error }
act-raw-disks-probe-failed-log = La búsqueda de discos físicos falló: { $error }
disk-raw-unsupported = Los discos físicos del host no tienen imagen qcow2: las instantáneas, la compactación y el cambio de tamaño no aplican.
act-compacted-l2-log = Las entradas L2 extendidas están habilitadas en el disco compactado.

# --- Instalación automática (solo Recovery) ---
cfg-autoinstall = Instalar macOS automáticamente en Recuperación
cfg-autoinstall-tip = Reims Studio inicia Recuperación, borra el disco e inicia el instalador desde la terminal sin conexión, y luego te cede el control en el Asistente de configuración para que lo termines a mano.
cfg-autoinstall-sla = Confirmo los términos de licencia de software de Apple para la instalación automática
cfg-autoinstall-sla-tip = Obligatorio: la instalación desatendida acepta los términos de licencia de Apple en tu nombre para ejecutar el instalador.
cfg-autoinstall-lang = Idioma del invitado (Recuperación)
cfg-autoinstall-lang-tip = Etiqueta de idioma elegida en Recuperación (predeterminado en-US). La entrada al invitado siempre usa el diseño de teclado de EE. UU., por lo que un script en otro idioma puede escribirse mal.
cfg-provision = Crear la cuenta de invitado sin conexión
cfg-provision-tip = Reims Studio genera una imagen de aprovisionamiento de un solo arranque que crea la cuenta de invitado durante la instalación y luego la borra. La contraseña nunca se guarda.
cfg-provision-note = La cuenta se crea sin conexión antes del Asistente de configuración; aquí eliges su nombre y contraseña.
cfg-provision-full-name = Nombre completo
cfg-provision-full-name-placeholder = p. ej. Alex Smith
cfg-provision-account = Nombre de la cuenta
cfg-provision-account-placeholder = p. ej. alex (minúsculas)
cfg-provision-password = Contraseña
cfg-provision-password-placeholder = Contraseña del invitado (al menos 4 caracteres)
cfg-provision-appearance = Apariencia
cfg-provision-appearance-auto = Automática
cfg-provision-appearance-light = Clara
cfg-provision-appearance-dark = Oscura
cfg-provision-appearance-tip = La apariencia que el script de aprovisionamiento aplica al crear la cuenta.
cfg-provision-sla = Confirmo los términos de licencia de software de Apple para la creación de cuentas sin conexión
cfg-provision-sla-tip = Obligatorio: el aprovisionamiento sin conexión crea la cuenta bajo los términos de licencia de Apple aceptados aquí.
dash-autoinstall-eyebrow = Instalación automática
dash-autoinstall-title = Instalación automática (Recuperación)
dash-autoinstall-not-configured = La instalación automática no está activada para esta VM. Actívala arriba (o en el asistente) y acepta los términos de licencia.
dash-autoinstall-not-started = Aún no iniciada.
dash-autoinstall-stage-label = Etapa
dash-autoinstall-updated-label = Actualizado
dash-autoinstall-pause-reason = En pausa: { $reason }
dash-autoinstall-start = Iniciar instalación
dash-autoinstall-pause = Pausar
dash-autoinstall-resume = Reanudar
dash-autoinstall-stop = Detener
dash-autoinstall-status-idle = Inactiva
dash-autoinstall-status-running = En curso
dash-autoinstall-status-paused = En pausa
dash-autoinstall-status-completed = Completada
dash-autoinstall-status-failed = Fallida
dash-autoinstall-status-stopped = Detenida
act-autoinstall-started = Instalación automática iniciada.
act-autoinstall-started-log = Worker de instalación automática iniciado para { $name }.
act-autoinstall-paused = Instalación automática en pausa.
act-autoinstall-resumed = Instalación automática reanudada.
act-autoinstall-stopped = Detención de la instalación automática solicitada.
act-autoinstall-no-config = La instalación automática no está activada para esta VM.
act-autoinstall-sla-required = Acepta primero los términos de licencia de Apple para la instalación automática.
act-autoinstall-vm-stopped = Inicia primero la VM: la instalación automática controla el invitado en ejecución.
act-autoinstall-no-worker = No hay ningún worker de instalación automática en ejecución.
act-autoinstall-saved = Ajustes de instalación automática guardados.
act-autoinstall-saved-log = Ajustes de instalación automática guardados.
act-autoinstall-not-saved = Los ajustes de instalación automática no se guardaron: { $error }
act-autoinstall-already-running = La instalación automática ya está en curso.
act-autoinstall-no-engine = No hay ningún motor seleccionado para la instalación automática.
act-autoinstall-suspended = Reanuda o descarta la VM suspendida antes de la instalación automática.
finding-data-paths-stale-warning = Algunos archivos de registro siguen apuntando a la carpeta de datos anterior ({ $count } archivo(s) afectado(s)). Reiniciar la aplicación los repara automáticamente, o ejecuta: reims-studio --cli data migrate --repair-only
finding-data-migrate-incomplete-warning = Esta carpeta de datos lleva la marca de migración incompleta. Una migración a esta carpeta no terminó; continúala o elimina la carpeta.
act-guest-window-fullscreen-unsupported = La pantalla completa no es compatible en esta sesión (por ejemplo, una sesión Wayland nativa no expone ninguna ventana para pantalla completa)
act-guest-window-borderless-unsupported = No se pudo aplicar el modo sin bordes en esta sesión (la plataforma rechazó el cambio de estilo de la ventana invitada)
act-boot-data-repaired-log = Rutas de la carpeta de datos reparadas al iniciar: { $count } archivo(s) actualizado(s).
act-boot-data-repair-failed-log = Se omitió la reparación de rutas de la carpeta de datos: { $error }
act-boot-migration-incomplete-log = Esta carpeta tiene la marca de migración incompleta; una migración hasta aquí no terminó. La carpeta sigue usándose como carpeta de datos.
set-data-eyebrow = Carpeta de datos
set-data-title = Ubicación de la carpeta de datos
set-data-meta = Raíz portable
set-data-current = Carpeta actual: { $path }
set-data-vms = Carpetas de VM en esta carpeta de datos: { $count }
set-data-note = Al mover se copia toda la carpeta portable (motores, VM, cachés y ajustes) a la nueva ubicación y se reparan allí las rutas absolutas guardadas. Nada se borra de la carpeta actual a menos que lo pida abajo.
set-data-dest-label = Carpeta nueva
set-data-dest-placeholder = Ruta a la nueva carpeta de datos
set-data-browse = Examinar…
set-data-move = Mover carpeta de datos…
set-data-running = Moviendo… { $done } de { $total } copiado.
set-data-cancel = Cancelar movimiento
set-data-delete-old = Borrar los datos de la carpeta antigua tras un movimiento correcto
set-data-delete-old-note = Desactivado por defecto. Cuando está activado, la carpeta actual conserva solo el ejecutable; sus datos se eliminan tras verificar el movimiento. Esta compilación no puede borrar el ejecutable en ejecución.
set-data-delete-old-confirm = ¿Borrar los datos de la carpeta antigua tras el movimiento? La copia en la carpeta nueva se verifica primero; las VM y ajustes de esta carpeta se eliminarán.
set-data-delete-old-yes = Borrar datos antiguos
set-data-delete-old-no = Conservar datos antiguos
set-data-done = Movimiento completado. Cierra Reims Studio e inícialo desde la carpeta nueva ({ $path }) para continuar allí.
set-data-done-cleaned = Los datos de la carpeta antigua se eliminaron.
set-data-done-warnings = Advertencias durante el movimiento: { $count }. Consulta el registro.
act-data-migrate-no-dest = Primero elige una carpeta de destino.
act-data-migrate-vm-running = Detén la VM en ejecución antes de mover la carpeta de datos.
act-data-migrate-started-log = Migración de la carpeta de datos iniciada: { $src } → { $dst }
act-data-migrate-done-log = Migración de la carpeta de datos terminada: { $files } archivo(s), { $bytes } byte(s) copiados a { $dst }.
act-data-migrate-failed = El movimiento de la carpeta de datos falló: { $error }
act-data-migrate-failed-log = La migración de la carpeta de datos falló: { $error }
act-data-migrate-cancelled = Movimiento de la carpeta de datos cancelado. El destino conserva su marca de migración incompleta y puede reanudarse.
act-data-migrate-cancelled-log = Migración de la carpeta de datos cancelada.
act-data-migrate-cancelling = Cancelando el movimiento de la carpeta de datos…
# Guest tools switch (per VM)
cfg-guest-tools = Herramientas del invitado
cfg-guest-tools-tip = Instala y mantiene actualizados el agente del portapapeles y sus ayudantes en el invitado. Desactívelo para detener la automatización; los archivos ya instalados permanecen.
settings-vm-guest-tools = Herramientas del invitado
settings-vm-guest-tools-note = Activado por defecto. Desactivado deja de servir las herramientas y sus actualizaciones; no se desinstala nada del invitado. Se aplica en el próximo inicio.
act-vm-guest-tools-saved = Ajuste de herramientas del invitado guardado: se aplica en el próximo inicio.
act-vm-guest-tools-saved-log = Ajuste de herramientas del invitado guardado en vm.toml.
act-vm-guest-tools-not-saved = No se guardó el ajuste de herramientas del invitado: { $error }
dash-guest-tools-off = Herramientas del invitado desactivadas
dash-guest-tools-off-hint = No se sirven herramientas ni actualizaciones para esta VM. El agente ya instalado en el invitado sigue funcionando; reactive las herramientas para gestionarlo.
act-guest-agent-reinstall-disabled = Las herramientas del invitado están desactivadas para esta VM; actívelas antes de reinstalar el agente.
act-bridge-folder-tools-overlap-log = La carpeta compartida { $id } se solapa con el directorio guest-tools y no se montó: el invitado nunca debe poder reemplazar las herramientas que ejecuta.

act-stream-failed = Error de la sesión Stream: { $error }
act-stream-waiting-login = Esperando el inicio de sesión de macOS: cambia a Mac mode e inicia sesión
act-stream-suspend-refused = La suspensión no está disponible mientras la sesión Stream está activa. Detén la VM primero.
# --- Host integration ---

set-host-integration-eyebrow = Integración con el sistema
set-host-integration-title = Cambios en el sistema
set-host-integration-meta = Cambios registrados fuera de la carpeta portátil
set-host-integration-note = Los cambios en el sistema hechos por Reims Studio (inicio automático, privilegios y similares) se registran en host-mutations.json para que la limpieza elimine solo lo que creó este lanzador.
set-host-integration-refresh = Actualizar
set-host-integration-loading = Comprobando la integración registrada con el sistema…
set-host-integration-empty = No hay integración con el sistema registrada.
set-host-integration-summary = Se pueden eliminar: { $removable }; omitidos: { $skipped }.
set-host-integration-cleanup-action = Limpiar integración con el sistema
set-host-integration-running = Limpiando la integración con el sistema…
set-host-integration-confirm-note = ¿Eliminar los cambios registrados en el sistema que se listan abajo? Solo se eliminan las entradas propiedad del manifiesto; esto no se puede deshacer. Detén las VM en ejecución antes de limpiar.
set-host-integration-confirm-cancel = Cancelar
set-host-integration-confirm-apply = Eliminar cambios registrados
set-host-integration-report = Limpieza terminada: eliminados { $removed }, ya ausentes { $already_absent }, omitidos { $skipped }, fallidos { $failed }.
set-host-integration-report-failed = No se pudieron eliminar algunas entradas. Consulta el registro para ver los detalles.
set-host-integration-status-applied = Aplicado
set-host-integration-status-present = Presente
set-host-integration-status-missing = Ausente
set-host-integration-status-stale = Desactualizado
set-host-integration-status-failed = Fallido
set-host-integration-error = Falló la comprobación de integración con el sistema: { $error }
act-host-integration-load-failed = No se pudo cargar la integración con el sistema: { $error }
act-host-integration-load-failed-log = no se pudo cargar la integración con el sistema: { $error }
act-host-integration-clean-failed = Falló la limpieza de la integración con el sistema: { $error }
act-host-integration-clean-failed-log = falló la limpieza de la integración con el sistema: { $error }
act-host-integration-nothing = No hay nada que limpiar.
act-host-integration-cleaned = Integración con el sistema limpiada: eliminados { $removed }, omitidos { $skipped }, ya ausentes { $already_absent }.
act-host-integration-cleaned-with-failures = La limpieza de la integración con el sistema terminó con fallos: eliminados { $removed }, omitidos { $skipped }, fallidos { $failed }.
act-host-integration-cleaned-log = integración con el sistema limpiada: eliminados { $removed }, omitidos { $skipped }, ya ausentes { $already_absent }
# --- Apps page and Stream views ---
page-apps = Aplicaciones
apps-title = Biblioteca de aplicaciones
apps-subtitle = Instala y abre aplicaciones en esta máquina virtual.
apps-refresh = Actualizar
apps-refresh-tooltip = Recargar la lista de aplicaciones desde el invitado
apps-install = Instalar…
apps-install-tooltip = Instalar un .dmg, .pkg o paquete .app en el invitado
apps-install-title = Instalar una aplicación
apps-install-busy = Otra tarea de aplicaciones está en curso. Inténtalo cuando termine.
apps-install-not-connected = Se seleccionó { $file }, pero la instalación de aplicaciones en el invitado aún no está conectada. No se envió nada a la VM.
apps-refresh-not-connected = Recargar aplicaciones desde el invitado aún no está conectado.
apps-refresh-failed = No se pudieron actualizar las aplicaciones: { $error }
apps-actions-not-connected = Abrir y gestionar aplicaciones estará disponible cuando se conecte el servicio de aplicaciones del invitado.
apps-count =
    { $count ->
        [one] { $count } aplicación
       *[other] { $count } aplicaciones
    }
apps-search-placeholder = Buscar aplicaciones
apps-search-empty = Ninguna aplicación coincide con «{ $query }».
apps-search-clear = Borrar búsqueda
apps-empty-title = No se encontraron aplicaciones
apps-empty-body = No se encontraron aplicaciones en /Applications ni en ~/Applications. Instala una aplicación con Instalar… o comprueba que las herramientas del invitado estén actualizadas.
apps-loading = Cargando aplicaciones del invitado…
apps-badge-running = En ejecución
apps-badge-installing = Instalando…
apps-badge-failed = Error
apps-action-open = Abrir
apps-action-show = Mostrar
apps-action-uninstall = Desinstalar…
apps-tile-window-count =
    { $count ->
        [one] { $count } ventana
       *[other] { $count } ventanas
    }
apps-tile-installing-name = Instalando { $name }…
apps-tile-removing-name = Desinstalando { $name }…
apps-error-inline = { $error }
apps-dismiss-error = Descartar
apps-view-label = Vista
apps-view-window-tooltip = Usar la ventana clásica del motor para la pantalla de macOS
apps-view-app-windows-tooltip = Cada ventana de aplicación del invitado aparece como su propia ventana del anfitrión
apps-view-mac-mode-tooltip = Mostrar todo el escritorio de macOS en una ventana
apps-gate-no-capability-title = Este motor no admite ventanas de aplicaciones
apps-gate-no-capability-body = El paquete de motor instalado no anuncia la capacidad window-stream. Instala un motor más nuevo para usar App windows.
apps-gate-open-engine = Abrir motores
apps-gate-start-stream-title = Iniciar en Stream
apps-gate-start-stream-body = Esta VM usa el perfil Window. Iniciarla en Stream habilita App windows y recuerda Stream como vista preferida.
apps-gate-start-stream = Iniciar en Stream
apps-gate-needs-stream-title = App windows necesita el perfil de pantalla Stream
apps-gate-needs-stream-body = Esta VM se ejecuta en el perfil Window. Cambiar a Stream reinicia la máquina virtual.
apps-gate-switch-stream = Cambiar a Stream…
apps-gate-vm-stopped-title = La máquina virtual no está en ejecución
apps-gate-vm-stopped-body = Inicia la VM en Stream para abrir y gestionar aplicaciones.
apps-gate-session-title = App windows no está conectado
apps-gate-session-body = Esta máquina virtual se ejecuta sin una sesión de ventanas de aplicaciones. Reiníciala para conectar una.
apps-gate-login-title = Esperando el inicio de sesión de macOS
apps-gate-login-body = App windows necesita un usuario de macOS con sesión iniciada y esta VM está en la pantalla de inicio. Cambia a Mac mode para iniciar sesión una vez o configura el inicio de sesión automático.
apps-gate-login-auto-note = El aprovisionamiento activa el inicio de sesión automático; para esta VM, inicia sesión una vez en Mac mode.
apps-gate-stream-failed-title = El flujo de pantalla no está conectado
apps-gate-stream-failed-body = Reinicia la máquina virtual para iniciar de nuevo el flujo de pantalla.
apps-gate-agent-title = El agente invitado no responde
apps-gate-agent-body = Comprueba que la VM terminó de arrancar, que las herramientas del invitado están activas y que el agente está actualizado. Luego pulsa Actualizar.
apps-gate-paused-note = La VM está en pausa. Abrir una aplicación o pulsar Actualizar la reanuda.
apps-gate-mac-mode-note = Estás en Mac mode. Cambia a App windows para ver cada aplicación como una ventana separada del anfitrión.
view-profile-label = Perfil de pantalla
view-profile-window = Window
view-profile-stream = Stream
view-preferred-label = Vista preferida al iniciar
view-preferred-window = Window
view-preferred-app-windows = App windows
view-preferred-mac-mode = Mac mode
view-pref-saved = Vista preferida guardada
view-pref-saved-log = Vista preferida guardada en vm.toml: { $mode }
view-preferred-note-running = Guardado. El nuevo perfil de pantalla se aplicará la próxima vez que se inicie la VM.
view-preferred-restart-now = Reiniciar ahora…
view-restart-required = Reinicia la VM para aplicar el nuevo perfil de pantalla.
view-switch-restart-title = ¿Reiniciar para cambiar el perfil de pantalla?
view-switch-restart-body = Cambiar entre Window y Stream reinicia la máquina virtual. Las aplicaciones en ejecución se cierran. El disco y los archivos se conservan.
view-switch-restart-to-stream = Reiniciar en Stream
view-switch-restart-to-window = Reiniciar en Window
view-mode-switched-app-windows = Cambiado a App windows
view-mode-switched-mac-mode = Cambiado a Mac mode
stream-status-session = Sesión de App windows
stream-status-stopped = Detenido
stream-status-connecting = Conectando…
stream-status-connected = Conectado
stream-status-paused = En pausa
stream-status-paused-idle = En pausa (inactivo)
stream-status-waking = Reanudando…
stream-status-hibernating = Hibernando…
stream-status-hibernated = Hibernado
stream-status-reconnecting = Reconectando…
stream-status-stale-windows = La lista de ventanas está obsoleta
stream-status-waiting-login = Esperando el inicio de sesión de macOS
stream-status-failed = El flujo de pantalla falló
stream-status-stopping = Deteniendo…
stream-status-fps = { $fps } fps
stream-status-windows =
    { $count ->
        [one] { $count } ventana
       *[other] { $count } ventanas
    }
stream-step-starting = Iniciando la VM…
stream-step-connecting = Conectando al flujo de pantalla…
stream-step-syncing = Esperando el primer fotograma…
stream-step-hibernating = Guardando la memoria de la VM en disco…
stream-step-resuming = Restaurando la memoria de la VM…
stream-step-waiting-login = Esperando el inicio de sesión de macOS…
stream-status-manual-pause = Pausar ahora
stream-status-resume = Reanudar
stream-pause-tooltip = Pausa el invitado con QMP stop; se reanuda con la entrada
stream-retry = Reintentar
stream-switch-mac-login = Cambiar a Mac mode
stream-capability-supported = compatible
stream-capability-absent = no compatible
stream-notice-no-aqua-session = macOS está en la pantalla de inicio. App windows necesita un usuario con sesión; cambia a Mac mode para iniciar sesión o activa el inicio automático.
stream-notice-aqua-session-ready = Sesión iniciada; las ventanas de aplicaciones están disponibles
stream-notice-paused-idle = VM pausada tras permanecer inactiva sin ventanas de aplicaciones.
stream-notice-reconnecting = Flujo de pantalla perdido; reconectando…
stream-notice-reconnected = Flujo de pantalla reconectado
stream-notice-windows-stale = El invitado dejó de enviar su lista de ventanas.
stream-notice-windows-fresh = La lista de ventanas vuelve a actualizarse.
stream-notice-hibernating = Hibernando la VM…
stream-notice-hibernated = VM hibernada
stream-notice-wake-by-input = Haz clic en una ventana de aplicación para reanudar la VM.
stream-notice-resumed = VM reanudada
power-paused-idle-hint = En pausa tras { $minutes } min sin ventanas de aplicaciones
stream-error-no-capability = Este motor no puede ejecutar el perfil Stream (falta la capacidad window-stream).
stream-error-vnc-auth = El flujo de pantalla no pudo autenticarse con la VM.
stream-error-vnc-protocol = Falló el protocolo del flujo de pantalla.
stream-error-vnc-connect = No se pudo conectar al flujo de pantalla de la VM.
stream-error-qmp = Falló la conexión al monitor de la VM.
stream-error-engine-start = No se pudo iniciar la VM en modo Stream.
stream-error-timeout = El flujo de pantalla no estuvo listo a tiempo.
stream-error-notice = Flujo de ventanas de aplicaciones: { $error }
set-stream-eyebrow = Pantalla
set-stream-title = App windows
set-stream-no-vm = Crea una máquina virtual para editar sus ajustes de ventanas de aplicaciones.
set-stream-headless-res = Resolución headless máxima
set-stream-headless-res-note = Límite superior de la pantalla de macOS en Stream. Las resoluciones mayores consumen más CPU y memoria. Se aplica en el próximo inicio.
set-stream-headless-res-option = { $width } × { $height }
set-stream-capability = Capacidad del motor window-stream: { $state }
act-stream-saved = Ajustes de ventanas de aplicaciones guardados
act-stream-saved-log = Ajustes de ventanas de aplicaciones guardados en vm.toml.
act-stream-save-failed = No se guardaron los ajustes de ventanas de aplicaciones: { $error }
set-power-eyebrow = Inactividad y energía
set-power-title = Energía
set-power-idle-pause = Pausar cuando esté inactiva
set-power-idle-pause-note = Pausa el invitado cuando no hay ventanas de aplicaciones abiertas, no llega entrada y no hay tareas de aplicaciones activas. Solo se aplica en la vista App windows.
set-power-delay = Pausar tras
set-power-delay-option = { $minutes } min
set-power-wake = Despertar con entrada
set-power-wake-note = Hacer clic o escribir en una ventana de aplicación reanuda una VM en pausa. Siempre está activado.
set-power-scope-note = La pausa por inactividad solo se aplica en la vista App windows; Mac mode nunca pausa automáticamente.
set-power-saved = Ajustes de energía guardados
set-power-saved-log = Ajustes de energía guardados en vm.toml.
set-power-save-failed = No se guardaron los ajustes de energía: { $error }
act-host-integration-cleaned-with-failures-log = la limpieza de la integración con el sistema terminó con fallos: eliminados { $removed }, omitidos { $skipped }, fallidos { $failed }
tray-state-attention = Acción requerida
stream-launch-needs-stream-profile = Esta VM se ejecuta en el perfil Window. Cámbiela a Stream para abrir aplicaciones en ventanas del host.
stream-launch-app-failed = No se pudo abrir { $target }: { $error }
stream-launch-app-not-found = Aplicación no encontrada en el invitado: { $target }
stream-launch-app-not-wired = Abrir { $target } se conectará con el registro de aplicaciones.
stream-launch-vm-not-found = No se encontró ninguna máquina virtual llamada { $vm }.
stream-launch-hibernated = { $vm } está hibernada. Reanúdela o descarte su estado guardado en Reims Studio antes de abrir aplicaciones.
stream-launch-vm-start-failed = No se pudo iniciar { $vm } en Stream: { $error }
stream-launch-timeout = La máquina virtual no estuvo lista para aplicaciones a tiempo.
stream-launch-busy = Hay demasiados lanzamientos de aplicaciones en cola. Inténtelo de nuevo en un momento.
stream-launch-invalid-target = No es un ID de paquete de app ni una ruta .app válida: { $target }
tray-notify-launch-failed-title = Reims Studio
tray-notify-launch-failed-body = { $error }
tray-notify-stream-profile-title = Las ventanas de apps necesitan Stream
tray-notify-stream-profile-body = { $vm } se ejecuta en el perfil Window. Abra Reims Studio para cambiarla.
tray-notify-no-capability-title = Las ventanas de apps necesitan un motor más nuevo
tray-notify-no-capability-body = Este motor no puede ejecutar el perfil de pantalla Stream (falta la capacidad window-stream).
tray-notify-login-required-title = Inicie sesión en macOS
tray-notify-login-required-body = { $vm } está esperando en la pantalla de inicio de sesión de macOS. Abra Reims Studio y cambie a Mac mode para iniciar sesión.
apps-toast-refreshed = Lista de apps actualizada
apps-toast-installed = Instalada: { $app }
apps-toast-uninstalled = Desinstalada: { $app }
apps-toast-launched = Abierta: { $app }
apps-toast-install-started = Instalando { $name }…
apps-toast-uninstall-started = Desinstalando { $app }…
apps-installer-staged-log = Instalador preparado en share/.apps-inbox para { $name } ({ $bytes } bytes)
apps-installer-cleanup-failed-log = No se pudo eliminar la carpeta de preparacion { $dir }: { $error }
apps-install-body = Los archivos se copian a la carpeta compartida del invitado, se instalan dentro del invitado y luego se eliminan de la carpeta compartida.
apps-install-from-file = Elegir archivo .dmg o .pkg…
apps-install-from-bundle = Elegir paquete .app…
apps-install-pkg-note = Instalar un .pkg ejecuta el instalador de Apple como administrador dentro del invitado mediante el ayudante de paquetes. Hagalo solo con paquetes de confianza.
apps-install-pkg-helper-off = Instalar paquetes .pkg requiere el ayudante de paquetes del invitado. Activel primero en Configuracion → App windows.
apps-goto-pkg-helper = Activar en Configuracion
apps-install-dmg-note = Las imagenes de disco y paquetes .app se instalan como su usuario invitado sin derechos de administrador; la imagen se monta en solo lectura y siempre se desmonta despues.
apps-install-start = Instalar
apps-uninstall-confirm-title = Desinstalar { $app }?
apps-uninstall-confirm = { $app } se movera a la Papelera dentro del invitado. Los datos de usuario en ~/Library se conservan.
apps-uninstall-confirm-action = Desinstalar
apps-tile-pkg-wait = Instalando con derechos de administrador en el invitado…
apps-action-open-tooltip = Abrir { $app } en el invitado
apps-action-show-tooltip = Traer al frente la ventana de { $app }
apps-action-uninstall-tooltip = Mover { $app } a la Papelera en el invitado
apps-updated-now = Actualizado ahora mismo
apps-last-refresh = Actualizado { $time }
apps-error-unsupported-arch = Esta app solo admite { $arch }; el invitado es { $guest_arch } y no puede ejecutarla.
apps-error-invalid-path = El archivo de instalacion fue rechazado porque su ruta no es segura.
apps-error-invalid-bundle = El archivo no contiene un paquete .app valido.
apps-error-not-found = La app no se encontro en el invitado.
apps-error-already-exists = Ya hay una app con el mismo nombre instalada en el invitado.
apps-error-not-managed = Solo se pueden desinstalar aqui las apps instaladas mediante Reims Studio.
apps-error-hash-mismatch = El archivo de instalacion cambio despues de prepararse para el invitado. Intente de nuevo.
apps-error-needs-elevation = Esta operacion necesita derechos de administrador mediante el ayudante de paquetes del invitado. Activel en Configuracion → App windows o revise los permisos en el invitado.
apps-error-needs-accessibility = El agente del invitado necesita permiso de Accesibilidad en el invitado para controlar esa ventana.
apps-error-no-aqua-session = Ningun usuario ha iniciado sesion en macOS en el invitado. Cambie a Mac mode para iniciar sesion o active el inicio automatico.
apps-error-timeout = La operacion en el invitado agoto el tiempo de espera.
apps-error-busy = El invitado esta ocupado con otra operacion. Intente de nuevo en un momento.
apps-error-too-large = El archivo es demasiado grande para instalarlo o el resultado supero el limite de tamano.
apps-error-unsupported = Este agente del invitado no admite esa operacion. Actualice las herramientas del invitado.
apps-error-failed = La operacion fallo en el invitado: { $error }
set-stream-pkg-helper = Permitir instalaciones .pkg como administrador en el invitado
set-stream-pkg-helper-note = Ejecuta solo el instalador de Apple para archivos .pkg preparados en la bandeja compartida del invitado, mediante el ayudante del demonio raiz de guest-tools. Requiere herramientas del invitado actuales. Desactivado por defecto.
set-stream-pkg-helper-status-on = Ayudante de paquetes activo
set-stream-pkg-helper-status-off = Ayudante de paquetes desactivado
set-stream-pkg-helper-outdated = Las herramientas del invitado son demasiado antiguas para el ayudante de paquetes. Reinstale primero las herramientas del invitado en la VM.
shortcuts-eyebrow = Integracion con el host
shortcuts-title = Accesos directos y tipos de archivo
shortcuts-meta = Accesos directos de aplicaciones y tipos de instalador en este equipo
shortcuts-note = Los accesos directos abren aplicaciones en la VM mediante Reims Studio. Los accesos y tipos de archivo se registran en host-mutations.json, asi la limpieza solo elimina lo creado por este lanzador.
shortcuts-unavailable = Los accesos directos del host no estan disponibles en este sistema.
shortcuts-loading = Comprobando accesos directos del host:
shortcuts-busy = Actualizando accesos directos del host:
shortcuts-failed = Error de accesos directos del host: { $error }
shortcuts-nothing = No hay accesos directos del host que eliminar.
shortcuts-status-none = Sin accesos directos del host
shortcuts-status-active = { $count } activos
shortcuts-status-needs-repair = Requiere reparacion
shortcuts-status-failed = Error
shortcuts-state-off = No creado
shortcuts-state-active = Activo
shortcuts-state-repair = Requiere reparacion
shortcuts-state-conflict = Conflicto
shortcuts-state-failed = Error
shortcuts-state-unsupported = No disponible
shortcuts-windows-start = Accesos directos de apps instaladas en el menu Inicio
shortcuts-windows-start-note = Crea un acceso directo en el menu Inicio para cada app instalada que la abre en Reims Studio.
shortcuts-windows-filetypes = Asociar .dmg y .pkg con Reims Studio
shortcuts-windows-filetypes-note = Hacer doble clic en una imagen de disco o paquete lo abre en Reims Studio para esta VM (solo el usuario actual).
shortcuts-windows-appverb = Anadir "Install in Reims Studio" para carpetas .app
shortcuts-windows-appverb-note = .app es una carpeta, no una extension: anade una accion al menu contextual clasico del Explorador y solo coincide con carpetas cuyo nombre termina en .app. Se registra junto con las asociaciones .dmg y .pkg.
shortcuts-linux-desktop = Entradas de escritorio para apps instaladas
shortcuts-linux-desktop-note = Escribe una entrada .desktop por cada app instalada que la abre en Reims Studio.
shortcuts-linux-mime = Abrir archivos .dmg y .pkg con Reims Studio
shortcuts-linux-mime-note = Registra tipos MIME XDG y manejadores predeterminados; se rechaza si ya hay otro manejador. Requiere xdg-mime y update-mime-database.
shortcuts-linux-launcher-note = Al ejecutarse como AppImage o desde un envoltorio de Nix, los accesos apuntan a ese archivo en lugar del ejecutable interno.
shortcuts-per-app-title = Accesos directos de apps en { $vm }
shortcuts-per-app-empty = Aun no hay apps registradas para esta VM. Actualice la pagina Apps tras instalarlas.
shortcuts-per-app-not-installed = No instalado en esta VM
shortcuts-per-app-create = Crear acceso directo
shortcuts-per-app-remove = Quitar
shortcuts-repair = Reparar accesos directos
shortcuts-remove = Quitar todos los accesos directos
shortcuts-remove-title = Quitar accesos directos del host?
shortcuts-remove-body = Esto elimina los accesos del menu Inicio, entradas de escritorio, asociaciones de archivo y entradas de menu contextual creadas por Reims Studio. No se toca nada creado por otras apps.
shortcuts-remove-confirm = Quitar accesos directos
shortcuts-applied = Accesos directos del host actualizados: { $count } activos.
shortcuts-removed = Accesos directos y entradas del host eliminados: { $count }.
shortcuts-repair-done = Accesos directos del host reparados.
shortcuts-saved-log = accesos directos del host: { $message }
stream-install-invalid = Instalador no valido: { $target }
stream-install-failed = No se pudo instalar { $target }: { $error }

dash-snap-compress = Comprimir clusters (zstd)
dash-snap-compress-note = Reescribe los clusters con compresion zstd; solo esta vez, no se guarda.
act-compacted-status-compressed = Disco compactado (comprimido con zstd): { $reclaimed } liberados ({ $before } -> { $after })
act-compacted-compressed-log = La compresion de clusters zstd esta activada en el disco compactado.
dash-snap-trim = Recuperar espacio libre en macOS
dash-snap-trim-hint = Limpia el espacio libre dentro del invitado en ejecucion. Despues deten la VM y compacta el disco para devolver el espacio al anfitrion.
dash-snap-trim-busy = Limpiando espacio libre en el invitado...
dash-snap-trim-unavailable = El servicio de aplicaciones del invitado aun no esta conectado.
dash-snap-trim-last = Ultima limpieza: { $trimmed } liberados ({ $free } libres antes, { $volume })
dash-snap-trim-last-unsupported = Ultima limpieza: { $volume } no se puede limpiar ({ $free } libres)
disk-trim-not-running = Inicia la VM antes de limpiar espacio libre en el invitado.
disk-trim-no-service = El servicio de aplicaciones del invitado no esta conectado; espera al puente del invitado e intentalo de nuevo.
disk-trim-busy = Ya hay una limpieza del invitado en curso.
disk-trim-done = Se liberaron { $trimmed } en el invitado en { $volume } ({ $free } libres antes de limpiar). Deten la VM y compacta el disco para devolver el espacio al anfitrion.
disk-trim-done-log = limpieza del invitado: { $trimmed } liberados en { $volume } (metodo { $method }, { $free } libres antes de limpiar)
disk-trim-not-apfs = { $volume } no es un volumen APFS; la limpieza solo se admite en APFS.
disk-trim-unsupported = El volumen del invitado { $volume } no admite trim; no se puede recuperar espacio con trimspace.
disk-trim-failed = La limpieza del invitado fallo: { $error }
disk-trim-failed-log = fallo la limpieza del invitado: { $error }
vms-remove-installer = Quitar imagen del instalador...
dash-remove-installer-title = Quitar imagen del instalador?
dash-remove-installer-desc = Esto elimina installer.img y libera { $size }. Para reinstalar macOS mas adelante hara falta de nuevo la imagen del instalador.
dash-remove-installer-action = Quitar imagen del instalador
act-remove-installer-missing = No hay imagen del instalador para quitar.
act-remove-installer-running = Deten la VM antes de quitar la imagen del instalador.
act-remove-installer-suspended = Reanuda o descarta el estado suspendido antes de quitar la imagen del instalador con la que se guardo.
act-remove-installer-detach-failed = No se pudo desconectar el instalador: { $error }
act-remove-installer-image-failed = No se pudo quitar la imagen del instalador: { $error }
act-remove-installer-failed-log = fallo al quitar la imagen del instalador: { $error }
act-remove-installer-done = Se quito installer.img y se liberaron { $size }.
act-remove-installer-already = La imagen del instalador ya se habia quitado.
act-remove-installer-done-log = imagen del instalador quitada de { $path } ({ $size } liberados)
