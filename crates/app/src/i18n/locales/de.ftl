# Reims Studio — Deutsch.
# Derselbe Schlüsselbestand wie en.ftl (Vollständigkeitstest erzwingt Parität).

# --- App chrome ---

nav-exit = Beenden
nav-exit-tooltip = Reims Studio schließen
page-setup = Einrichtung
page-dashboard = Virtuelle Maschine
page-engine = Engine
page-settings = Einstellungen
page-about = Über das Programm
page-vms = Maschinen
vms-summary = { $count } VMs · { $running } aktiv · { $disk } auf der Platte
vms-summary-empty = Noch keine VMs eingelesen
vms-loading = Lädt…
vms-refresh = Aktualisieren
vms-new-vm = Neue VM
vms-empty-title = Noch keine VMs
vms-empty-hint = Erstellen Sie Ihre erste VM, um loszulegen.
vms-create-first = VM erstellen
vms-only-active-hint = Das ist bisher Ihre einzige VM. Neue Maschinen erscheinen hier, nachdem die Einrichtung sie erstellt hat.
vms-scan-failed-title = Der VM-Ordner konnte nicht eingelesen werden
vms-scan-failed = Der VM-Ordner konnte nicht eingelesen werden: { $error }
vms-active = Aktiv
vms-state-broken = Defekt
vms-state-missing-config = Fehlende Konfiguration
vms-running-elsewhere = Läuft anderswo
vms-uptime = Laufzeit { $time }
vms-disk-line = Platte: { $actual } belegt
vms-disk-line-full = Platte: { $actual } von { $virtual } belegt · { $count } Momentaufnahmen
vms-warning-mac = Gleiche MAC-Adresse wie eine andere VM
vms-warning-port = Host-Port { $port } wird auch von einer anderen VM weitergeleitet
vms-warning-installer = Der Installer ist angehängt, aber installer.img fehlt
vms-warning-name-mismatch = Der Konfigurationsname passt nicht zu diesem Ordner
vms-warning-engine-missing = Das Engine-Paket ist nicht installiert
vms-warning-engine-garbage = Die gespeicherte Engine-ID ist ungültig
vms-engine-catalog-hint = Die Engine ist im Katalog — installieren Sie sie auf der Engine-Seite
vms-suspended-hint = Diese VM ist pausiert. Setzen Sie sie nach dem Wechsel zu ihr auf dem Dashboard fort (der Wechsel kommt in einer späteren Phase).
vms-images = Images
vms-settings = VM-Einstellungen
vms-more = Weitere Aktionen
vms-open-folder = Ordner öffnen
vms-create-snapshot = Momentaufnahme erstellen…
vms-active-delete-note = Die aktive VM wird auf dem Dashboard gelöscht, nicht hier.
vms-active-manage = Verwalten Sie die aktive VM über das Dashboard.
vms-img-system = Systemplatte
vms-img-installer = Installer
vms-img-boot = Boot (OpenCore)
vms-img-firmware = Firmware (OVMF)
vms-img-missing = Fehlt
vms-img-overlay = Overlay
vms-img-meta-only = Details nicht verfügbar — nur Dateigrößen werden gezeigt
vms-snapshots = Momentaufnahmen
vms-prepare-installer = Installer vorbereiten…
vms-delete-desc = Die VM { $name }, ihre Platte und ihr gespeicherter Zustand werden endgültig entfernt. Dies kann nicht rückgängig gemacht werden.
vms-clone = Klonen…
vms-clone-title = { $name } klonen
vms-clone-desc = Eine Kopie von { $name } wird als Overlay auf ihrer Platte erstellt. Die Quellplatte wird schreibgeschützt, solange der Klon existiert – halten Sie die Quell-VM daher angehalten. Der Klon erhält eine neue MAC-Adresse und Ports; im Gast müssen Sie sich möglicherweise erneut bei Diensten anmelden.
vms-clone-action = Klonen
vms-clone-name-label = Name der neuen VM
vms-clone-installer = Trennen Sie den Installer vor dem Klonen: Eine VM mit angeschlossenem Installer kann nicht geklont werden.
vms-cloned = VM { $name } wurde von { $source } geklont.
vms-storage-move-action = Speicher verschieben…
vms-storage-move-title = Speicher für { $name } verschieben
vms-storage-move-desc = Kopiert Systemdatenträger und Installationsabbild der VM in einen anderen Ordner, prüft die Kopien, stellt die VM auf den neuen Ordner um und entfernt die alten Kopien. Die VM bleibt währenddessen angehalten.
vms-storage-move-current = Aktueller Speicher: { $path }
vms-storage-move-use-default = Standard verwenden
vms-storage-move-target = Dateien werden nach { $path } kopiert
vms-storage-move-note = Nur disk.qcow2 und installer.img werden verschoben. vm.toml, OpenCore, Firmware, Tokens und das Bereitstellungsabbild bleiben im VM-Ordner; künftige Installer-Downloads nutzen den installers-Cache des neuen Ordners.
vms-storage-move-start = Dateien verschieben
vms-storage-move-running = Dateien werden kopiert: { $done } von { $total }
vms-storage-move-cancel = Verschieben abbrechen
vms-storage-move-cancelling = Speicherverschiebung wird abgebrochen…
vms-storage-move-cancelled = Speicherverschiebung abgebrochen; die VM nutzt weiterhin ihren alten Ordner.
vms-storage-move-done = Dateien von { $name } ({ $bytes }) nach { $path } verschoben.
vms-storage-move-failed = Speicherverschiebung fehlgeschlagen: { $error }
vms-storage-move-blocked-run = Halten Sie die VM an, bevor Sie ihren Speicher verschieben.
vms-storage-move-blocked-suspend = Setzen Sie den angehaltenen Zustand fort oder verwerfen Sie ihn, bevor Sie den Speicher verschieben.
vms-storage-move-blocked-raw = Eine Raw-Passthrough-VM hat kein Launcher-Datenträgerabbild zum Verschieben.
settings-vm-storage-change = Speicherordner ändern…
settings-vm-storage-note = Verschiebt disk.qcow2 und installer.img in einen anderen Ordner; Konfiguration und Firmware bleiben im VM-Ordner.
vms-started = VM { $name } gestartet.
vms-stopped = VM { $name } gestoppt.
vms-deleted = VM { $name } gelöscht.
vms-installer-prepared = Installer für { $name } vorbereitet.
vms-not-found = VM { $name } wurde nicht gefunden — aktualisieren Sie die Liste.
vms-already-running = VM { $name } läuft bereits.
vms-conflict = VM { $name } teilt einen Prozess mit der aktiven VM; Aktionen werden verweigert.
vms-not-running = VM { $name } läuft nicht.
vms-start-broken = { $name } kann nicht gestartet werden: { $reason }
vms-start-needs-engine = { $name } kann nicht gestartet werden: Das Engine-Paket ist nicht installiert.
vms-start-missing-files = { $name } kann nicht gestartet werden: Die Systemplatte oder das Boot-Image fehlt.
vms-start-blocked-installer = { $name } kann nicht gestartet werden: Der Installer ist angehängt, aber installer.img fehlt. Verwenden Sie „Installer vorbereiten…“ im Abschnitt „Images“.
action-kind-doctor = Wirtsystemprüfung
action-kind-catalog = Katalog-Aktualisierung
action-kind-install = Engine-Installation
action-kind-vm = VM-Erstellung
action-kind-launch = VM-Start
action-kind-restart = VM-Neustart

# --- Setup wizard frame ---

setup-title = Reims Studio einrichten
setup-subtitle = Tragbare macOS-VM
setup-step-of = Schritt { $current } von { $total }
step-welcome = Willkommen
step-doctor = Diesen PC prüfen
step-engine = Engine wählen
step-configure = Gast konfigurieren
step-install = macOS installieren
rail-done = Erledigt
rail-in-progress = Läuft
rail-pending = Ausstehend
action-back = Zurück
action-run-checks = Prüfungen ausführen
action-continue = Weiter
action-create-vm = VM erstellen und weiter
action-continue-installer = Weiter zum macOS-Installer
action-open-dashboard = Übersicht öffnen
action-skip-setup = Einrichtung überspringen

continue-doctor-running = Die Prüfungen des Wirtsystems laufen noch.
continue-doctor-first = Führen Sie zuerst die Prüfungen des Wirtsystems aus.
continue-doctor-blockers = Beheben Sie zuerst die blockierenden Probleme.
continue-doctor-ack = Bestätigen Sie die Warnhinweise, um fortzufahren.
continue-engine-first = Laden und installieren Sie zuerst die gewählte Engine.
continue-vm-creating = VM wird erstellt…
continue-guest-settings = Schließen Sie die Gast-Einstellungen ab, um fortzufahren.
continue-macos-unsupported = macOS { $version } kann vom mitgelieferten Installer nicht installiert werden; die neueste unterstützte Familie ist { $newest }.
continue-macos-too-new = macOS { $version } läuft nur auf Macs mit Apple Silicon und kann daher nicht in dieser Intel-VM laufen; die neueste unterstützte Familie ist { $newest }.
continue-macos-build-online = Build { $version } lässt sich nur aus einem Offline-Installer-Image installieren; die neueste unterstützte Familie ist { $newest }.
continue-installer-preparing = macOS-Installer wird vorbereitet…
continue-vm-starting = VM wird gestartet…
continue-installer-failed = Installer fehlgeschlagen. Drücken Sie „Installer erneut versuchen“.
continue-qemu-waiting = Warten auf QEMU-Start…
continue-vm-failed = Die VM ist nicht gestartet. Drücken Sie „VM starten“, um es erneut zu versuchen.

# --- Welcome step and the language picker ---

welcome-title = Willkommen bei Reims Studio
welcome-greeting = Hallo!
welcome-body-lead = Führen Sie macOS Tahoe auf Windows und Linux aus – ganz ohne Kompilieren.
welcome-body-detail = Das Programm prüft Ihren PC, lädt eine verifizierte Engine herunter, hängt den macOS-Installer an und startet die VM. Das Einzige, was Sie selbst herunterladen müssen, ist macOS.
welcome-body-note = Es wird nichts heruntergeladen, bis Sie eine Engine gewählt haben.
language-title = Sprache
language-subtitle = Wählen Sie eine Sprache. Sie können das später in den Einstellungen ändern.
language-search-placeholder = Sprachen suchen…
language-system = System
language-follow-system = Systemsprache
language-system-unsupported = Ihre Systemsprache ({ $tag }) ist noch nicht verfügbar.
language-no-match = Keine Sprache passt zu „{ $query }“.
language-saved = Sprache aktualisiert.
language-not-saved = Sprache nicht gespeichert: { $error }
appearance-not-saved = Aussehen nicht gespeichert: { $error }

# --- Floating update card ---

update-available = Aktualisierung verfügbar
update-pill = Aktualisierung v{ $version }
update-available-body = Version { $version } ist verfügbar. Sie haben v{ $current }.
update-download = Herunterladen
update-downloading = v{ $version } wird heruntergeladen
update-progress = { $done } / { $total } · { $rate }/s
update-progress-done = { $done } heruntergeladen · { $rate }/s
update-ready = Aktualisierung bereit
update-ready-body = Version { $version } ist heruntergeladen und verifiziert.
update-restart-install = Zum Installieren neu starten
update-failed = Aktualisierung fehlgeschlagen
update-retry = Erneut versuchen
update-cancel = Abbrechen
update-collapse = Aktualisierungskarte einklappen
update-dismiss = Aktualisierung verwerfen
github-star = Stern auf GitHub
github-starred = Mit Stern markiert ✓
github-star-title = Gefällt Ihnen Reims Studio?
github-star-body = Markieren Sie das Projekt auf GitHub mit einem Stern — so finden es andere leichter.
github-star-later = Später
github-star-dismiss = Schließen
engine-update-available = Engine-Aktualisierung verfügbar
engine-update-available-body = Ein neuerer { $channel }-Engine-Build, { $new }, ist verfügbar. Diese VM nutzt { $current }.
engine-update-ready-body = Der { $channel }-Engine-Build { $new } ist heruntergeladen und bereit zur Übernahme.
engine-update-install = Engine aktualisieren
engine-update-apply = Aktualisierung übernehmen
engine-update-view = Build ansehen
engine-update-dismiss = Engine-Aktualisierung verwerfen
engine-update-collapse = Banner zur Engine-Aktualisierung einklappen
engine-update-expand = Banner zur Engine-Aktualisierung ausklappen
engine-update-meta = Gebaut am { $date } · { $size }
engine-update-running-note = Die VM läuft: Der Download wird zuerst abgeschlossen, die Übernahme wartet auf das Stoppen.
engine-update-suspended-note = Diese VM hat einen Pausierungszustand: Setzen Sie ihn fort oder verwerfen Sie ihn, bevor Sie die neue Engine übernehmen.

# --- Doctor fix help modal ---

help-steps = Schritte
help-docs = Offizielle Dokumentation
help-close = Schließen

# --- Settings: appearance ---

settings-appearance-eyebrow = Präferenzen
settings-appearance-title = Aussehen
appearance-note = Dunkelmodus und Hellmodus teilen dieselben shadcn-Designvariablen, sodass die Anordnung niemals springt.
appearance-light = Helles Motiv
appearance-dark = Dunkles Motiv
appearance-system = Systemmotiv
appearance-following = Das aktuelle Motiv folgt Ihrem System ({ $mode }).
appearance-current = Aktuell: { $mode }.
appearance-mode-light = Hell
appearance-mode-dark = Dunkel
appearance-base-color = Basisfarbe
appearance-accent = Akzent: { $accent }
appearance-accent-label = Akzent
appearance-accent-none = keiner
appearance-radius = Eckenradius
appearance-autoupdate = Automatisch nach Aktualisierungen suchen
appearance-autoupdate-note = Aus GitHub Releases; bei der Installation wird das Programm neu gestartet.
appearance-update-channel = Aktualisierungskanal des Launchers
appearance-update-channel-note = Stable folgt veröffentlichten Releases; Alpha und Dev folgen den Vorabversionen von GitHub.
app-update-channel-stable = Stable
app-update-channel-alpha = Alpha
app-update-channel-dev = Dev
engine-updates-title = Engine-Aktualisierungen
engine-updates-note = Neuere Engine-Builds der ausgewählten Kanäle anbieten. Heute wird nur Master veröffentlicht; andere Kanäle wirken erst, wenn sie veröffentlichen. Alle Kanäle abzuwählen deaktiviert Engine-Aktualisierungsvorschläge.
engine-channel-master = Master
engine-channel-development = Development
engine-channel-patched = Patched
appearance-tray = Beim Schließen in den Infobereich ausblenden
appearance-tray-note = Das Schließen des Fensters blendet es in den Infobereich aus (wo echtes Ausblenden nicht verfügbar ist, wird es in die Taskleiste minimiert); das Programm läuft weiter.
cfg-shell-eyebrow = Shell
cfg-shell-title = Infobereich & Autostart
cfg-autostart-app = Beim Anmelden starten (ausgeblendet)
cfg-autostart-app-note = Erstellt einen Autostart-Eintrag (Windows: Verknüpfung, Linux: .desktop), der Reims Studio mit --background startet — ausgeblendet im Infobereich.
cfg-autostart-app-note-no-tray = Ohne Infobereich-Symbol oder wo echtes Ausblenden nicht verfügbar ist, bleibt das Fenster sichtbar, statt im Infobereich ausgeblendet zu werden.
cfg-autostart-vm = VM beim App-Start starten
cfg-autostart-vm-note = Einmal pro Start im Dashboard: startet die VM oder setzt eine pausierte fort.
appearance-on = Ein
appearance-off = Aus
appearance-saved = Aussehen gespeichert.

# --- Setup: Doctor step ---

doctor-eyebrow = Diagnose
doctor-title = Prüfung des Wirtsystems
doctor-meta = Echte Prüfungen des Wirtsystems
doctor-badge-complete = Prüfungen abgeschlossen
doctor-badge-not-run = Prüfungen nicht ausgeführt
doctor-checking = Dieser PC wird geprüft...
doctor-probes-hint = Die Prüfungen des Wirtsystems können einige Sekunden dauern.
doctor-not-run-title = Prüfungen wurden noch nicht ausgeführt.
doctor-not-run-hint = Drücken Sie im vorherigen Schritt „Prüfungen ausführen“.
doctor-blockers =
    { $count ->
        [one] { $count } blockierendes Problem
       *[other] { $count } blockierende Probleme
    }
doctor-warnings =
    { $count ->
        [one] { $count } Warnung
       *[other] { $count } Warnungen
    }
doctor-passed =
    { $count ->
        [one] 1 Prüfung bestanden
       *[other] { $count } Prüfungen bestanden
    }
doctor-apply-fix = Korrektur anwenden: { $title }
doctor-how-to-fix = So beheben Sie das
doctor-restart = PC neu starten
doctor-restart-confirm = Klicken Sie erneut, um den Neustart zu bestätigen
doctor-ack-body = Warnhinweise müssen bestätigt werden, um fortzufahren.
doctor-ack-label = Ich verstehe die Warnhinweise
doctor-best-effort = Einige Angaben zum Wirtsystem sind Näherungswerte; blockierende Probleme werden immer durchgesetzt.
doctor-rerun = Prüfungen erneut ausführen

# --- Setup: Engine step ---

engine-empty-title = Noch keine Engine-Versionen
engine-empty-hint = Laden Sie den veröffentlichten Index von GitHub herunter und wählen Sie dann eine Version für dieses Wirtsystem.
engine-empty-action = Von GitHub herunterladen
engine-none-channel = Für diesen Kanal sind noch keine Versionen veröffentlicht. Aktualisieren Sie von GitHub oder wählen Sie einen anderen Kanal.
engine-cancel-download = Herunterladen abbrechen
engine-download-failed = Herunterladen fehlgeschlagen
engine-retry-install = Installation wiederholen
engine-installed = Installiert
engine-download-install = Herunterladen und installieren
engine-ai-summary = KI-Zusammenfassung
engine-no-changelog = Noch kein Änderungsprotokoll veröffentlicht.
engine-meta-line = ABI { $abi } · macOS { $range } · { $size }
kv-channel = Kanal
kv-host = Wirtsystem
kv-built = Erstellt
kv-source-commit = Quell-Commit
kv-qemu-commit = QEMU-Commit
engine-history = Commit-Verlauf
engine-copy-url = URL zum Herunterladen kopieren
engine-open-release = Seite mit den GitHub-Releases öffnen
engine-select-hint = Wählen Sie eine Version, um ihre Details zu sehen.
engine-eyebrow = Engine-Auswahl
engine-title = Engine wählen
engine-meta = GitHub-Release
engine-refresh = Von GitHub aktualisieren
engine-source-remote = Quelle: GitHub-Release
engine-source-cached = Quelle: lokale Kopie
engine-source-none = Quelle: keine
action-copy = Kopieren
channel-help-master = Fixierte Revision des Quellprojekts — der Standard, konservative Kanal.
channel-help-development = Neueste fixierte Revisionen des Quellprojekts mit den neuesten Korrekturen für WHPX und iGPU (optional).
channel-help-patched = Fixiertes Quellprojekt plus Korrekturen des Projektbetreuers aus `patches/*.patch` (optional).

# --- Setup: Configure step ---

cfg-eyebrow = Gast
cfg-title = VM konfigurieren
cfg-meta = Standardwerte funktionieren
cfg-system-title = System
cfg-hardware-title = Hardware
cfg-guest-title = Gast-Tools und Automatisierung
cfg-name = Name
cfg-name-placeholder = VM-Name
cfg-version-question = Welche macOS-Version möchten Sie installieren?
cfg-installer-source = Installer-Quelle
cfg-kind-online = Mit Netzwerk
cfg-kind-offline = Ohne Netzwerk
cfg-kind-custom = Eigenes Abbild
cfg-kind-existing = Vorhandene Festplatte
cfg-online-note = Lädt Apples Wiederherstellungsabbild herunter (~1 GB). Die neueste macOS-Version wird während der Installation heruntergeladen.
cfg-offline-note = Lädt den vollständigen Installer für macOS { $version } (13–20 GB) herunter, damit die VM ohne Netzwerk installiert werden kann. Das Abbild bleibt im tragbaren Ordner.
cfg-custom-note = Verwendet ein Abbild, das Sie bereits haben. Es wird nichts heruntergeladen: Geben Sie unten den Pfad zu einem DMG-Abbild oder einem unverarbeiteten Abbild an.
cfg-existing-note = Verwendet ein Festplattenabbild, das Sie bereits haben (qcow2, raw oder VMDK). Es wird im VM-Ordner in qcow2 umgewandelt; Ihre ursprüngliche Datei bleibt unverändert und es wird nichts heruntergeladen.
cfg-existing-path = Pfad zur vorhandenen Festplatte
cfg-existing-path-placeholder = <path>/to/disk.qcow2
cfg-image-path = Abbildpfad
cfg-image-path-placeholder = <path>/to/installer.dmg
cfg-storage-label = Speicherordner
cfg-storage-placeholder = Standard (im Datenordner)
cfg-storage-browse = Ordner wählen…
cfg-storage-browse-failed = Hier ist keine Ordnerauswahl verfügbar; geben Sie den Ordnerpfad stattdessen in das Feld ein.
cfg-storage-note = Die großen Dateien der VM (Systemdatenträger, Installationsabbild und Installer-Downloads) landen in { $path }. Leer lassen, um sie im Datenordner zu behalten.
cfg-created-title = VM erstellt. Was in macOS Recovery zu tun ist:
recovery-steps = In macOS Recovery: Öffnen Sie das Festplattendienstprogramm, formatieren Sie das größte QEMU HARDDISK Media (~137 GB) als APFS, beenden Sie das Festplattendienstprogramm und wählen Sie dann „macOS neu installieren“ und die neue Macintosh HD.
recovery-note = Das gesperrte „macOS Base System“ mit 2,5 GB ist der Installer selbst, nicht das Installationsziel; die Platte mit ca. 134 MB ist OpenCore. Das Programm kann die Gastplatte nicht formatieren: macOS wurde noch nicht gestartet.
cfg-network-title = Von diesem PC und Ihrem Netzwerk aus erreichbar
cfg-fwd-ssh = SSH nur auf diesem PC (127.0.0.1:2222)
cfg-fwd-smb = Dateifreigabe in Ihrem Netzwerk (Port 1445)
cfg-fwd-screen = Screen Sharing in Ihrem Netzwerk (Port 5900)
cfg-keymap-title = Tastenkombinationen für den CLI-Befehl key
cfg-keymap-raw = Unverändert
cfg-keymap-mac = macOS-Tastenkombinationen
cfg-keymap-note = macOS-Tastenkombinationen sendet die Strg-Taste des Hosts als Cmd an den Gast, sodass key ctrl+c kopiert. Die Zuordnung je Modifikator steht in den Einstellungen.
cfg-network-note = Netzwerk-Weiterleitungen werden ab dem nächsten Start angewendet. Ein für Ihr Netzwerk geöffneter Dienst ist von jedem Gerät in diesem Netzwerk aus erreichbar.
cfg-version-placeholder = macOS-Version auswählen
cfg-version-label = Version
cfg-version-hint = Geben Sie eine beliebige Version ein, die der mitgelieferte Installer installieren kann: eine Versionsnummer (26.4), einen Marketingnamen (tahoe), latest oder einen Build für die Offline-Installation.
cfg-version-recommend = 26.4+ empfohlen für alle Apple-Apps
cfg-version-empty = Keine passenden Vorschläge – der eingegebene Wert bleibt erhalten.
cfg-version-latest = Neueste Version
cfg-ram = RAM
cfg-gib = { $n } GiB
cfg-ram-hint = Freier Speicher des Wirtsystems ≈ { $free } GiB · empfohlen { $rec } GiB
cfg-disk = Systemplatte
cfg-disk-hint = Freier Speicherplatz auf dem tragbaren Volume ≈ { $free } GiB · empfohlen { $rec } GiB
cfg-disk-low-space = Größer als der angezeigte freie Speicherplatz: Die dünne Platte wächst, während macOS sie füllt — behalten Sie den freien Speicherplatz im Blick.
cfg-vcpus = vCPUs
cfg-vcpus-hint = Wirtsystem: { $logical } logische / { $physical } physische · empfohlen { $rec }
cfg-resolution-placeholder = Auflösung auswählen
cfg-resolution-label = Auflösung
cfg-resolution-recommended = { $res } (empfohlen)
cfg-custom = Benutzerdefiniert
cfg-native-hint = Ihr Bildschirm ist { $res}; er ist als empfohlen markiert.
cfg-default-hint = 1920x1080 ist der empfohlene Standard.
cfg-recommended-badge = Empfohlen

# --- Setup: Install step ---

install-eyebrow = Einrichtung des Gasts
install-title = macOS installieren
install-meta = Checkliste
install-host-applied = Einstellungen des Wirtsystems automatisch angewendet
install-host-pending = Einstellungen des Wirtsystems ausstehend
install-auto-body = Alles Folgende wurde automatisch erledigt:
install-badge-vm = VM erstellt
install-badge-firmware = Firmware und Platte vorbereitet
install-badge-idle = Installer nicht gestartet
install-badge-preparing = Installer wird vorbereitet
install-badge-attached = Installer angehängt
install-badge-failed = Installer fehlgeschlagen
install-error = Installer-Fehler: { $error }
install-kind-online = Apples Wiederherstellungsabbild ist als installer.img angehängt.
install-kind-offline = Der heruntergeladene volle Installer ist als installer.img angehängt.
install-kind-custom = Ihr Abbild ist als installer.img angehängt.
install-kind-existing = Ihre vorhandene Festplatte wird als disk.qcow2 importiert.
install-qemu-running = QEMU läuft
install-qemu-failed = QEMU ist nicht gestartet
install-vm-not-started = VM noch nicht gestartet
install-launch-error = Startfehler: { $error }
install-running-note = Der macOS-Installer wird im VM-Fenster ausgeführt.
install-auto-start-note = Die VM startet automatisch, sobald der Installer bereit ist.
install-retry = Installer erneut versuchen
install-start-vm = VM starten
install-offline-note = Bei Installationen ohne Netzwerk startet die VM mit deaktiviertem Netzwerk; das Netzwerk wird beim Auswerfen des Installers wiederhergestellt.
install-clipboard-note = Um die Synchronisierung der Zwischenablage zu aktivieren, führen Sie den folgenden Befehl im Terminal aus, sobald macOS gestartet ist:
install-import-running = Vorhandene Festplatte wird importiert
install-import-ready = Festplatte importiert
install-import-progress = Festplatte wird importiert… { $pct }%
install-import-cancel = Import abbrechen
install-import-retry = Import erneut versuchen

# --- Doctor findings (re-rendered from code/variant/params) ---

finding-filesystem-fat = FAT32 kann keine VM-Platte aufnehmen; verwenden Sie NTFS, exFAT, ext4 oder APFS.
finding-filesystem-exfat = exFAT benötigt eine regelmäßige QCOW2-Komprimierung, um Speicherplatz freizugeben.
finding-filesystem-unknown = Unbekanntes Dateisystem { $fs}; Tragbarkeit ungeprüft.
finding-memory-warning = Nur { $mib } MiB verfügbar; unterhalb von 4096 MiB kann der Speicher für den Gast knapp werden.
finding-virtualization-blocker = Aktivieren Sie VT-x oder SVM im BIOS oder UEFI.
finding-virtualization-warning = Firmware-Virtualisierung konnte nicht bestätigt werden; prüfen Sie VT-x oder SVM im BIOS oder UEFI.
finding-whpx-pending-reboot = Starten Sie neu, um WHPX zu aktivieren, bevor die VM startet.
finding-whpx-disabled = Aktivieren Sie Windows Hypervisor Platform in den Windows-Funktionen und starten Sie neu.
finding-whpx-no-hypervisor = WHPX ist an, aber kein Hypervisor läuft: Aktivieren Sie VT-x oder AMD-V in der PC-Firmware.
finding-hyperv-hypervisor-blocker = Aktivieren Sie die Microsoft-Hyper-V-Hypervisor-Funktion und starten Sie neu (dism /online /enable-feature /featurename:Microsoft-Hyper-V-Hypervisor /all).
finding-whpx-reset-warning = Diese Windows-Version bietet kein WHvResetPartition: Ein Neustart von macOS startet deshalb die gesamte VM neu (Kaltstart als Notlösung).
finding-color-depth-warning = wgpu ist bei einer Farbtiefe unter 24 Bit deaktiviert.
finding-wgpu-warning = Die Benutzeroberfläche verwendet bei 16-Bit-Farbtiefe weiterhin tiny-skia.
finding-kernel-too-old = Linux { $version } ist zu alt: In Versionen vor 7.2 wird ein udmabuf über großen Seiten falsch gebildet, und eine AMD-GPU bindet an die falschen Gastseiten. Installieren Sie einen neueren Betriebssystemkern.
finding-kernel-unparseable = Die Version des Betriebssystemkerns kann nicht gelesen werden.
finding-kernel-unknown = Die Version des Betriebssystemkerns ist unbekannt.
finding-kvm-blocker = Fügen Sie den Benutzer zur kvm-Gruppe hinzu und prüfen Sie /dev/kvm.
finding-kvm-ignore-msrs-ok = kvm.ignore_msrs=Y: Nicht unterstützte MSR-Zugriffe werden ignoriert, wie es der USB-Durchgriff empfiehlt.
finding-kvm-ignore-msrs-off = kvm.ignore_msrs ist N: Der USB-Durchgriff kann fehlschlagen, wenn der Kernel auf einen MSR trifft, den er nicht behandelt. Aktivieren Sie den Kernel-Modulparameter (schreiben Sie Y nach /sys/module/kvm/parameters/ignore_msrs oder persistieren Sie options kvm ignore_msrs=Y), um sie zu ignorieren.
finding-kvm-ignore-msrs-unknown = kvm.ignore_msrs konnte nicht gelesen werden; die USB-Durchgriff-Unterstützung ist nicht verifiziert.
finding-xkbcommon-x11-ok = libxkbcommon-x11 ist vorhanden: die GUI kann starten.
finding-xkbcommon-x11-blocker = libxkbcommon-x11.so.0 fehlt: die GUI stürzt beim Start vor jedem Fenster ab. Installieren Sie libxkbcommon-x11-0 (unter Debian/Ubuntu: sudo apt install libxkbcommon-x11-0).
finding-udmabuf-blocker = Gewähren Sie Lese- und Schreibzugriff auf /dev/udmabuf für AMD-Gäste.
finding-udmabuf-group = Gewähren Sie Lese- und Schreibzugriff auf /dev/udmabuf für AMD-Gäste. Das Gerät gehört zur Gruppe { $group }.
finding-vulkan-no-loader = Kein Vulkan-Ladeprogramm gefunden; installieren Sie die Vulkan-Laufzeitumgebung für den Treiber Ihrer GPU.
finding-vulkan-no-vulkaninfo = vulkaninfo ist nicht installiert: Die GPU-Liste konnte nicht geprüft werden.
finding-vulkan-no-gpu = Keine GPU mit Vulkan-Unterstützung gefunden; der Gast kann kein Bild erzeugen.
finding-vulkan-ge-13-below-13 = Die GPU bietet Vulkan { $version}, unterhalb der von reims-vgpu benötigten Version 1.3; die VM fällt auf VMware SVGA zurück. Aktualisieren Sie den Treiber der GPU (z. B. Intel Graphics DCH), wenn die Hardware diese Version unterstützt.
finding-vulkan-ge-13-unknown-version = Die Vulkan-Version der GPUs konnte nicht gelesen werden; reims-vgpu könnte dadurch unbrauchbar sein.
finding-vm-max-map-count-unreadable = /proc/sys/vm/max_map_count kann nicht gelesen werden.
finding-vm-max-map-count-low = { $count }: Auf einer NVIDIA-GPU werden die Puffer einer neuen VM nach etwa { $uncopied } MiB der { $gib } GiB kopiert, was langsamer ist. Erhöhen Sie den Wert in den Anpassungen des Wirtsystems auf { $raise }.
finding-lru-gen-min-ttl-ms-guard-on = { $value }: Wenn der Betriebssystemkern die in den letzten { $value } ms verwendeten Seiten nicht im Speicher halten kann, beendet er einen Prozess – möglicherweise QEMU, selbst bei freiem RAM. Der Wert 0 deaktiviert dies; die Anpassungen des Wirtsystems wenden dies an.
finding-usb-warning = USB-Geräte außer Verteilern brauchen die udev-Regel des Quellprojekts und die kvm-Gruppe; die Anpassungen des Wirtsystems wenden beides an.
finding-bridge-linux-missing = { $count } VM(s) nutzen Bridge-Netzwerk, aber unter Linux fehlen Voraussetzungen für die TAP-Bridge: { $missing }. NAT- und Aus-Modus funktionieren; wenden Sie den Fix bridge-prepare an oder installieren Sie das Fehlende.
finding-audio-disabled = Audio ist deaktiviert; Safari und YouTube melden möglicherweise einen Fehler.
finding-audio-no-output = Kein Ausgabegerät: VMs laufen ohne Ton.
finding-audio-no-input = Kein Aufnahmegerät (Mikrofon): VMs zeichnen Stille auf.
finding-desktop-windowed =
    { $count ->
        [one] { $count } VM öffnet ein Fenster, aber dies ist keine Desktop-Sitzung: Starten Sie sie aus einer Desktop-Sitzung heraus oder betreiben Sie sie ohne grafische Konsole.
       *[other] { $count } VMs öffnen ein Fenster, aber dies ist keine Desktop-Sitzung: Starten Sie sie aus einer Desktop-Sitzung heraus oder betreiben Sie sie ohne grafische Konsole.
    }
finding-desktop-warning = Keine Desktop-Sitzung; VMs ohne grafische Konsole laufen trotzdem.
finding-gpu-fallback-layer = Identische GPU-IDs oder ein altes Vulkan-Ladeprogramm erfordern vk-gpu-select über VK_ADD_LAYER_PATH.
finding-gpu-blocked-elevation = Führen Sie das Programm ohne Administratorrechte aus: Das Vulkan-Ladeprogramm ignoriert Ebenen, wenn es mit UAC ausgeführt wird.
finding-gpu-icd-none = Die ICD-Prüfung fand keine physische GPU.
finding-engine-not-ready = Das Engine-Paket ist noch nicht bereit: { $error }
finding-guest-agent-ok = Der Gast-Agent meldet die aktuelle Version ({ $version }).
finding-guest-agent-outdated = Gast-Agent ist veraltet: Gast meldet { $reported }, Launcher hat { $expected }. Installieren Sie ihn über die Gast-Tools auf dem Dashboard neu.
finding-guest-agent-legacy = Der Gast-Agent ist der veraltete Shell-Build, nicht der aktuelle Rust-Agent dieses Launchers ({ $expected }). Installieren Sie ihn über die Gast-Tools auf dem Dashboard neu.
finding-reims-util-no-answer = Mitgeliefert, aber --version antwortete nicht.
finding-reims-util-missing = Fehlt: Der macOS-Installer kann nicht vorbereitet werden.
finding-ambrosia-warning = Die arm64-Firmware ist nicht zwischengespeichert; der erste Start einer arm64-VM lädt sie herunter.
finding-vm-suspend-ok = Das Pausieren ist bereit: Capture-Replay wird beim VM-Start empirisch geprüft und nur dort beibehalten, wo die Kopie exakt ist.
finding-vm-suspend-engine = Diese Engine unterstützt vm-suspend nicht; das Pausieren auf Datenträger ist nicht verfügbar.
finding-vm-suspend-opted-out = Das Pausieren ist durch METAL2VULKAN_CAPTURE_REPLAY=0 in der Umgebung deaktiviert.
finding-vm-suspend-forced = METAL2VULKAN_CAPTURE_REPLAY=1 erzwingt Capture-Replay ohne die Prüfung; ein abweichender Treiber kann Texturen beschädigen.
finding-vm-suspend-gpu-unknown = Noch wurde keine GPU geprüft: Ob das Pausieren exakt gelingt, entscheidet die empirische Prüfung der Engine beim VM-Start.
finding-vm-memory-warning = Der Speicher der VM „{ $ram }“ ist keine Zahl; die Empfehlungen gehen von { $default } MiB aus.
finding-clip-tool-missing-warning = Der gebündelte reims-clip-tool-Clipboard-Helfer wurde neben dem Launcher nicht gefunden (und es ist keine brauchbare REIMS_CLIP_TOOL-Überschreibung gesetzt): Die Clipboard-Synchronisierung fällt dann auf den Staging-Ordner zurück und erreicht den Gast-Desktop möglicherweise erst, wenn der Helfer vorhanden ist. Installieren Sie das Bundle neu, um den Helfer wiederherzustellen.
finding-usbdk-unverified-warning = Eine VM konfiguriert USB-Passthrough, aber ob WinUSB/UsbDk installiert ist, konnte nicht verifiziert werden. Wenn sich ein Gerät nicht verbinden lässt, installieren oder aktualisieren Sie UsbDk (oder den WinUSB-Treiber) und versuchen Sie es erneut.
finding-monitors-unknown-warning = Native Wayland-Sitzung erkannt (WAYLAND_DISPLAY ist gesetzt und DISPLAY nicht): Die Monitoraufzählung ist eine sysfs-Näherung, sodass Fensterplatzierung und Zielanzeige-Auswahl ungenau sein können.

# --- Doctor panel chrome ---

doctor-area-host = Wirtsystem
doctor-area-windows = Windows / WHPX
doctor-area-graphics = Grafik
doctor-area-linux = Linux-Betriebssystemkern und Geräte
doctor-area-audio = Audio
doctor-area-other = Weitere Prüfungen
doctor-panel-total = { $total } Prüfungen nach Bereich gruppiert; öffnen Sie einen Bereich für Details.
doctor-area-all-passed =
    { $count ->
        [one] Die 1 Prüfung war erfolgreich.
       *[other] Alle { $count } Prüfungen bestanden.
    }
doctor-area-more-passed =
    { $count ->
        [one] 1 weitere Prüfung bestanden.
       *[other] { $count } weitere Prüfungen bestanden.
    }

# --- Verdict / installer badges (ui/format) ---

verdict-not-run = Prüfungen nicht ausgeführt
verdict-ready = Wirtsystem bereit
verdict-blockers =
    { $count ->
        [one] Das Wirtsystem hat ein blockierendes Problem
       *[other] Das Wirtsystem hat { $count } blockierende Probleme
    }
verdict-ready-warnings =
    { $count ->
        [one] Wirtsystem bereit mit 1 Warnung
       *[other] Wirtsystem bereit mit { $count } Warnungen
    }
installer-badge-idle = Installer nicht vorbereitet
installer-badge-failed = Installer: { $error }

# --- Telemetry meters ---

tel-meter-memory = Speicher
tel-meter-processor = Prozessor
tel-meter-storage = Speicherplatz
tel-measuring = Das Wirtsystem wird gemessen…
tel-ram-rss = Gast-RSS { $rss } · { $res } reserviert · { $avail } verfügbar
tel-ram-running = { $guest } für den Gast reserviert · { $avail } für das Wirtsystem verfügbar
tel-ram-planned = { $avail } von { $total } verfügbar · { $res } für den Gast geplant
tel-cpu-guest = Gast { $pct }% eines Kerns · Last des Wirtsystems { $load }% auf { $n } logischen CPUs
tel-cpu-running = { $vcpus } Gast-vCPUs · { $load }% Gesamtlast auf { $n } logischen CPUs
tel-cpu-planned = { $n } logische CPUs · { $vcpus } vCPUs für Gast geplant
tel-storage-caption = { $guest } Gast-Platte · { $free } frei auf { $mount }
seg-vm-rss = VM-RSS
seg-guest = Gast
seg-system = System
seg-free = Frei
seg-vm = VM
seg-busy = Belegt
seg-idle = Leerlauf
seg-vm-disk = VM-Platte
seg-other = Andere
tel-eyebrow = Ressourcen
tel-title = Wirtsystem und Gast
tel-meta = Aktuelle Messwerte

# --- Dashboard ---

dash-state-failed = fehlgeschlagen: { $error }
dash-state-running = läuft
dash-state-suspended = pausiert
dash-state-stopped = gestoppt
dash-uptime-line = Laufzeit { $time }
dash-uptime-s = { $s } s
dash-uptime-m = { $m } Min. { $s } s
dash-uptime-h = { $h } Std. { $m } Min.
dash-unknown = unbekannt
snap-age-just-now = gerade eben
snap-age-min = vor { $n } Min.
snap-age-hours = vor { $n } Std.
snap-age-yesterday = gestern
snap-age-days = vor { $n } Tagen
snap-age-months = vor { $n } Mon.
snap-age-years = vor { $n } Jahren
dash-engine-recorded = { $id } (für diese VM erfasst)
dash-engine-none = Keine Engine gewählt — öffnen Sie die Engine-Seite.
dash-engine-channel = { $id }
kv-engine = Engine
dash-kv-display = Anzeige
dash-kv-suspend = Pausieren / Fortsetzen
dash-suspend-supported = unterstützt
dash-suspend-needs = braucht eine vm-suspend-Engine
dash-suspend-supported-engine = von dieser Engine-Version unterstützt
dash-suspend-needs-engine = braucht eine Engine mit vm-suspend (Engine-Seite)
dash-machine-eyebrow = Maschine
dash-machine-title = macOS-Gast
dash-installer-callout-title = macOS-Installer angehängt
dash-installer-callout-body = Diese VM startet den macOS-Installer (Recovery), nicht das installierte System. Werfen Sie den Installer aus, um Ihren Mac zu starten.
dash-eject-installer = Installer auswerfen
dash-suspended-title = VM pausiert
dash-suspended-body = Gespeichert { $when } · { $size } · { $ram } MiB RAM · { $vcpus } vCPUs · { $res }. Fahren Sie fort oder verwerfen Sie den gespeicherten Zustand.
dash-saved-line = Gespeichert { $when } · { $size } · fahren Sie fort, wo Sie aufgehört haben
dash-start-hint = Starten Sie die VM, um ihren Echtzeitbildschirm zu sehen.
dash-bridge-healthy = Brücke funktionsfähig
dash-bridge-unreachable = Brücke nicht erreichbar
act-start-vm = VM starten
act-stop-vm = VM stoppen
act-suspend-vm = VM pausieren
act-resume-vm = VM fortsetzen
act-restart-vm = VM neu starten
act-fullscreen-vm = VM im Vollbild
act-fullscreen-hotkey-unavailable = Der Vollbild-Hotkey konnte nicht registriert werden (er wird möglicherweise bereits verwendet).
act-force-stop-vm = VM Zwangsstopp
act-delete-vm = VM löschen
dash-stop = Stoppen
dash-tip-snapshot = Momentaufnahme (VM muss gestoppt sein)
dash-suspend = Pausieren
dash-tip-discard = Pausierungszustand verwerfen
dash-tip-qmp = QMP-Status aktualisieren
dash-tip-restart = VM neu starten
dash-tip-force-stop = VM Zwangsstopp (schaltet sofort aus)
dash-tip-prepare-installer = macOS-Installer vorbereiten
dash-boot-installer-title = Installer anstelle Ihres Macs starten?
dash-boot-installer-desc = Der Installer ist noch angehängt und Ihre Platte nutzt bereits { $usage }. Ein Start jetzt startet den macOS-Installer (Recovery), nicht das installierte System.
dash-not-now = Nicht jetzt
dash-boot-installer-action = Installer starten
dash-already-in-use = bereits belegt
dash-restore-title = Momentaufnahme { $name } wiederherstellen?
dash-restore-desc = Der aktuelle Zustand der Platte wird durch diese Momentaufnahme ersetzt. Seitdem vorgenommene Änderungen gehen verloren. Das lässt sich nicht rückgängig machen.
dash-restore-action = Platte wiederherstellen
dash-delete-title = Momentaufnahme { $name } löschen?
dash-delete-desc = Dieser Wiederherstellungspunkt wird dauerhaft entfernt. Die aktive Platte ändert sich nicht.
dash-delete-action = Momentaufnahme löschen
dash-create-title = Momentaufnahme { $name } erstellen?
dash-create-desc = Der aktuelle Zustand der Platte wird als Wiederherstellungspunkt gespeichert. Die aktive Platte ändert sich nicht.
dash-create-action = Momentaufnahme erstellen
dash-delete-vm = VM löschen…
dash-keep-files = Plattendateien behalten
dash-delete-vm-title = Diese VM löschen?
dash-delete-vm-desc = Die VM, ihre Festplatte und ihr gespeicherter Zustand werden endgültig entfernt. Dies kann nicht rückgängig gemacht werden.
dash-delete-vm-desc-keep = Die VM-Registrierung und der gespeicherte Zustand werden entfernt, die Plattendateien bleiben jedoch an Ort und Stelle. Dies kann nicht rückgängig gemacht werden.
dash-delete-vm-action = VM löschen
dash-force-stop-title = Diese VM zwangsweise stoppen?
dash-force-stop-desc = Die VM wird sofort ausgeschaltet, ohne ordnungsgemäßes Herunterfahren. Nicht gespeicherte Gastarbeit geht verloren.
dash-force-stop-action = Zwangsstopp
dash-snap-eyebrow = Momentaufnahmen
dash-snap-title = Wiederherstellungspunkte
dash-snap-intro = Durch das Wiederherstellen wird der aktuelle Zustand der Platte ersetzt. Momentaufnahmen decken nur disk.qcow2 ab.
dash-snap-not-loaded = Momentaufnahmen wurden nicht geladen
dash-snap-not-loaded-hint = Aktualisieren Sie, um die Wiederherstellungspunkte dieser VM aufzulisten.
dash-refresh-list = Liste aktualisieren
dash-snap-list-failed = Die Liste der Momentaufnahmen konnte nicht erstellt werden
dash-snap-summary =
    { $used } von { $total } belegt · { $count ->
        [one] { $count } Momentaufnahme
       *[other] { $count } Momentaufnahmen
    } · die Reihenfolge in der Kette entspricht der Erstellungsreihenfolge (#1 ist die älteste)
dash-snap-none = Noch keine Momentaufnahmen.
snap-col-name = Name
snap-col-created = Erstellt
snap-col-age = Alter
snap-col-vm-state = VM-Zustand
snap-col-actions = Aktionen
dash-snap-caption = Interne qcow2-Momentaufnahmen teilen sich Cluster mit der aktiven Platte.
dash-snap-latest = Neueste
dash-snap-with-state = mit VM-Zustand · { $size }
dash-snap-disk-only = nur Platte
dash-restore = Wiederherstellen
dash-delete = Löschen
dash-snap-compact-hint = Löschen Sie die Momentaufnahmen oben, um die Platte zu komprimieren.
dash-snap-name-ph = optionaler Name (Standard: automatisch)
dash-snap-take = Momentaufnahme erstellen
dash-snap-compact = Platte komprimieren
dash-resize-disk = Platte vergrößern
dash-resize-title = Platte vergrößern
dash-resize-current = Aktuelle Größe: { $size }
dash-resize-new-size = Neue Größe
dash-resize-warning = Das Vergrößern erweitert die Platte nur und lässt sich durch Verkleinern nicht rückgängig machen. Erstellen Sie vor dem Vergrößern eine Momentaufnahme.
dash-resize-confirm = Platte vergrößern
dash-resize-pending = APFS ist noch nicht erweitert: { $before } -> { $after }. Erweitern Sie es im Terminal des Gastes und markieren Sie es dann als erledigt.
dash-resize-copy-cmd = Erweiterungsbefehl kopieren
dash-resize-mark-done = Als erweitert markieren
dash-resize-preview = { $current } -> { $new } (+{ $delta })
dash-net-title = Netzwerk
dash-net-none = Keine weitergeleiteten Ports.
dash-fwd-file-sharing = Dateifreigabe
dash-fwd-custom-net = Benutzerdefiniert (Ihr Netzwerk)
dash-fwd-custom-pc = Benutzerdefiniert (dieser PC)
dash-fwd-line = { $label }: { $addr } → Gast: { $port }
dash-scope-pc = Nur dieser PC
dash-scope-net = Ihr Netzwerk
dash-remove = Entfernen
dash-add-ssh = SSH hinzufügen
dash-add-file-sharing = Dateifreigabe hinzufügen
dash-add-screen-sharing = Screen Sharing hinzufügen
dash-host-port = Port des Wirtsystems
dash-guest-port = Port des Gasts
dash-every-interface = Jede Schnittstelle
dash-add-forward = Weiterleitung hinzufügen
dash-net-note = Änderungen werden ab dem nächsten Start angewendet. Weiterleitungen über jede Schnittstelle sind von jedem Gerät in Ihrem Netzwerk aus erreichbar.
dash-net-firewall-note = Ihre Firewall fragt möglicherweise für diese Weiterleitungen nach einer Erlaubnis für QEMU in privaten Netzwerken. Erlauben Sie nur private Netzwerke: Keine Weiterleitung ist nötig, damit dieses Wirtsystem den Gast erreicht, und keine wird verlangt, solange dieser Abschnitt keine Weiterleitung für jede Schnittstelle enthält.
dash-net-mode-nat = Netzwerk: NAT (Benutzernetzwerk)
dash-net-mode-bridge = Netzwerk: gebrückt über { $uplink }
dash-net-mode-off = Netzwerk: aus (nur Management-Verbindung)
net-mode-title = Netzwerkmodus
net-mode-nat = NAT
net-mode-bridge = Bridge
net-mode-off = Aus
net-mode-bridge-note = Der Gast tritt über den gewählten Adapter dem Netzwerk dieses PCs bei und erhält eine eigene Adresse in Ihrem LAN.
net-mode-off-note = Der Gast hat kein Netzwerk: Er erreicht weder das Netzwerk dieses PCs noch das Internet. Zwischenablage und Dateiwerkzeuge funktionieren weiterhin über die Management-Verbindung.
net-uplink-label = Uplink-Adapter
net-uplink-pick = Uplink-Adapter wählen…
net-uplink-required = Wählen Sie zuerst einen kabelgebundenen Uplink-Adapter — der Bridge-Modus kann ohne ihn nicht starten.
net-uplink-none = Noch keine Adapter aufgeführt. Führen Sie die Hostprüfungen (Doctor) aus, um die Netzwerkadapter dieses PCs aufzulisten.
net-capture-missing = Bridge-Netzwerk braucht einen Capture-Treiber (TAP-Windows oder Npcap), um Frames vom physischen Adapter zu erfassen, und keiner ist installiert. Installieren Sie den TAP-Windows-Treiber und führen Sie die Hostprüfungen (Doctor) erneut aus.
net-bridge-linux-missing = Unter Linux fehlen Voraussetzungen für die TAP-Bridge: { $missing }. Installieren Sie iproute2 und laden Sie das tun-Modul, falls sie genannt sind, oder wenden Sie im Doctor den Fix bridge-prepare an, um die Bridge reimsbr0 zu erstellen. NAT- und Aus-Modus funktionieren.
net-wireless-unsupported = WLAN-Uplink noch nicht unterstützt
net-forwards-nat-only = Portweiterleitungen funktionieren nur mit NAT-Netzwerk und sind in diesem Modus aus.
net-bridge-stats = Bridge-Verkehr: { $sent } gesendet · { $received } empfangen · { $dropped } verworfen
net-tap-stats = TAP-Verkehr: { $sent } Bytes gesendet · { $received } Bytes empfangen · { $dropped } verworfen
act-vm-network-saved = Netzwerkmodus gespeichert — er gilt ab dem nächsten Start.
act-vm-network-saved-log = Netzwerkmodus in vm.toml gespeichert.
act-vm-network-not-saved = Netzwerkmodus konnte nicht gespeichert werden: { $error }
dash-dns-title = Host-DNS für den Gast
dash-dns-mode-off = Aus
dash-dns-mode-system = System
dash-dns-mode-doh = DoH
dash-dns-badge-active = DNS aktiv
dash-dns-badge-stale = DNS veraltet
dash-dns-badge-pending = DNS ausstehend
dash-dns-badge-off = DNS aus
dash-dns-badge-still-active = DNS noch aktiv
dash-dns-stale-hint = Der Gast-DNS-Proxy läuft, aber seine Binary oder Konfiguration ist älter als die aktuelle Anwendung — wenden Sie ihn im Gast erneut an.
dash-dns-still-active-hint = Host-DNS ist hier aus, aber der Gast-Proxy läuft noch — führen Sie den Deaktivierungsbefehl im Gast aus, um ihn zu stoppen.
dash-dns-pending-hint = Host-DNS ist ein, aber der Gast-Proxy hat sich noch nicht als aktiv gemeldet — wenden Sie ihn im Gast an, falls noch nicht geschehen.
dash-dns-off-hint = Der Gast löst Namen selbst auf; der Host wird nicht gefragt.
dash-dns-endpoint = DoH-Endpunkt
dash-dns-preset-cloudflare = Cloudflare
dash-dns-preset-google = Google
dash-dns-preset-alidns = AliDNS
dash-dns-preset-custom = Benutzerdefiniert
dash-dns-save-endpoint = Endpunkt speichern
dash-dns-test = Testabfrage
dash-dns-copy-apply = Befehl zum Anwenden kopieren
dash-dns-copy-disable = Befehl zum Deaktivieren kopieren
dash-dns-saved = DNS-Einstellungen gespeichert
dash-dns-saved-log = Host-DNS-Konfiguration in vm.toml gespeichert.
dash-dns-not-saved = DNS-Einstellungen konnten nicht gespeichert werden: { $error }
dash-dns-endpoint-invalid = DNS-Endpunkt nicht gespeichert: { $error }
dash-dns-test-failed = DNS-Testabfrage fehlgeschlagen: { $error }
dash-bridge-running = Brücke ist in Betrieb
dash-bridge-starts = Die Brücke startet mit der VM
dash-clip-active = Synchronisierung der Zwischenablage aktiv
dash-ime-active = IME-Brücke aktiv
dash-ime-active-hint = Windows-IME-Text geht direkt an den Gast.
dash-ime-needs-agent = IME-Brücke ein, aber der Gast-Agent ist noch nicht verbunden
dash-ime-hint = Tippen Sie mit einer IME auf Japanisch oder Russisch? Aktivieren Sie die IME-Brücke in den Einstellungen (Anzeige).
dash-clip-active-hint = Kopieren Sie auf einer Seite: Der Text erscheint auf der anderen.
dash-clip-needs-setup = Die Zwischenablage benötigt eine einmalige Einrichtung auf dem Gast
dash-clip-setup-hint = Führen Sie den folgenden Befehl einmal im Terminal des Gasts aus. Danach synchronisieren sich Kopieren und Einfügen automatisch in beide Richtungen.
dash-clip-stopped-hint = Die Synchronisierung der Zwischenablage startet mit der VM; der Befehl für die einmalige Einrichtung auf dem Gast steht unten.
dash-clip-off = Zwischenablage aus
dash-agent-outdated = Gast-Agent veraltet: Gast meldet { $reported }, Launcher enthält { $expected }
dash-agent-legacy = Gast-Agent ist der veraltete Shell-Build
dash-agent-reinstall = Gast-Agent neu installieren
dash-clip-summary = Zwischenablage: { $detail }
dash-tools-intro = Synchronisierung der Zwischenablage und Dateiübertragung über das private Netzwerk des Gasts.
dash-tools-clipboard = Zwischenablage
dash-copy-command = Befehl kopieren
dash-guest-network = Netzwerk des Gasts
dash-kv-frontmost = Vorderste App
dash-kv-guest-windows = Fenster des Gasts
dash-tools-share-title = Gemeinsamer Ordner
dash-kv-on-this-pc = Auf diesem PC
dash-share-mount-note = Unter macOS in ~/ReimsShare eingehängt.
dash-kv-incoming = Eingehend
dash-share-incoming-note = Unter macOS erscheinen sie in ~/ReimsShare/incoming.
dash-open-share = Gemeinsamen Ordner öffnen
dash-open-incoming = Eingangsordner öffnen
dash-send-to-guest = An die Gast-App im Vordergrund senden
dash-send-to-guest-picker = Dateien zum Senden auswählen
dash-kv-guest-url = URL des Gasts
dash-bridge-portal-note = Brückenportal unter macOS (Zwischenablage und Dateien).
dash-kv-dav = WebDAV-Adresse unter macOS
dash-dav-note = Adresse des gemeinsamen Ordners unter macOS; der Agent des Gasts hängt ihn automatisch ein.
dash-tools-eyebrow = Gastwerkzeuge
dash-tools-title = Dateien und Zwischenablage
dash-insp-no-vm-toml = kein vm.toml gefunden
dash-insp-cpu = { $l } logische / { $p } physische
dash-insp-not-sampled = noch nicht gemessen
dash-insp-qmp-no-reply = noch keine Antwort
dash-insp-qmp-not-queried = noch nicht abgefragt
act-yes = ja
act-no = nein
dash-kv-graphics = Grafik
dash-kv-disk = Platte
dash-kv-cpu = CPU
dash-kv-qmp = QMP
dash-kv-suspended = Pausiert
dash-insp-eyebrow = Inspektor
dash-insp-title = Sitzungsdetails
dash-log-hide = Programmprotokoll ausblenden
dash-log-show = Programmprotokoll anzeigen
dash-log-empty = Noch keine Einträge.
dash-log-pause = Pausieren
dash-log-resume = Fortsetzen
dash-log-latest = Neueste
dash-log-title = Programmprotokoll
dash-log-tab-app = App
dash-log-tab-qemu = QEMU
dash-log-tab-serial = Seriell
dash-log-search-placeholder = Protokolle durchsuchen…
dash-log-errors-only = Nur Fehler
dash-log-matches =
    { $count ->
        [one] { $count } Treffer
       *[other] { $count } Treffer
    }
dash-log-match-prev = Vorheriger Treffer
dash-log-match-next = Nächster Treffer
dash-log-copy-visible = Sichtbares kopieren
dash-log-copy-all = Alles kopieren
dash-log-refresh = Aktualisieren
dash-log-export = Diagnose exportieren
dash-log-empty-app = Noch keine Protokolleinträge.
dash-log-empty-qemu = Noch kein QEMU-Protokoll.
dash-log-empty-serial = Noch kein serielles Protokoll.
dash-log-truncated = Protokoll gekürzt — ältere Zeilen wurden verworfen.
dash-log-showing-last = Zeigt die letzten { $shown } von { $total } Zeilen.
dash-log-vm-launch = VM-Start
dash-log-unseen =
    { $count ->
        [one] 1 ungesehener Fehler
       *[other] { $count } ungesehene Fehler
    }
dash-log-large-copy-title = Großes Protokoll kopieren?
dash-log-large-copy-body =
    { $count ->
        [one] Dieser Protokolltext ist groß (1 Zeile). Beim Kopieren landet der gesamte Text in der Zwischenablage.
       *[other] Dieser Protokolltext ist groß ({ $count } Zeilen). Beim Kopieren landet der gesamte Text in der Zwischenablage.
    }
dash-log-large-copy-anyway = Trotzdem kopieren
dash-log-resize-hint = Ziehen zum Ändern der Höhe; Doppelklick für die Standardhöhe.
diag-export-title = Diagnose-Paket exportiert
diag-export-running = Diagnose wird exportiert…
diag-export-host = Host-Prüfungen (Doctor)
diag-export-log = Log-Funde
diag-export-files = Enthaltene Dateien
diag-export-summary = Zusammenfassung
diag-export-checklist = Vor dem Senden
diag-export-check-attach = Hängen Sie das exportierte .zip-Archiv unverändert an.
diag-export-check-steps = Beschreiben Sie die Schritte, mit denen sich das Problem reproduzieren lässt.
diag-export-check-vmjson = Die vm.json im Archiv ist bereits bereinigt (Geheimnisse entfernt).
diag-export-check-secrets = Hängen Sie settings.toml und Tokens nicht separat an.
diagfinding-gpu-device-lost-title = Grafikgerät verloren
diagfinding-gpu-device-lost-desc = Das Grafikgerät meldete einen Device-Lost-Fehler und reagierte nicht mehr. Ein Neustart der VM behebt einen einmaligen Geräteverlust oft.
diagfinding-gpu-vulkan-floor-title = Kein geeignetes Grafikgerät
diagfinding-gpu-vulkan-floor-desc = Kein physisches GPU-Gerät oder Treiber erfüllte die Mindestanforderungen an Vulkan, sodass die Anzeige nicht ordnungsgemäß starten konnte.
diagfinding-whpx-unavailable-title = Hardwarebeschleunigung nicht verfügbar
diagfinding-whpx-unavailable-desc = Windows meldete, dass der WHPX-Hypervisor nicht verfügbar ist, sodass die Hardware-Virtualisierungsbeschleunigung nicht verwendet werden kann.
diagfinding-qmp-closed-title = Steuerkanal geschlossen
diagfinding-qmp-closed-desc = Der QMP-Steuerkanal wurde während des Betriebs der VM geschlossen, was Start-, Stopp- oder Vorschauvorgänge unterbrechen kann.
diagfinding-host-memory-limit-title = Limit für Host-Speicher erreicht
diagfinding-host-memory-limit-desc = Eine Speicherzuweisung wurde über dem Host-Speicherlimit der VM abgelehnt, das sich aus dem Gast-RAM ergibt. Mehr Gast-RAM erhöht das Limit.
diagfinding-low-memory-hint-title = Speichermangel in den Logs
diagfinding-low-memory-hint-desc = Die Logs erwähnen Speicherknappheit oder fehlgeschlagene Zuweisungen. Das Schließen speicherhungriger Apps auf dem Host oder mehr Gast-RAM kann helfen.
diag-export-copy-summary = Zusammenfassung kopieren
diag-export-copy-path = Archivpfad kopieren
diag-export-show-folder = Berichteordner anzeigen
diag-export-no-log-findings = Keine bekannten Log-Signaturen gefunden.
diag-export-host-ok = Host-Prüfungen sind in Ordnung — keine Blocker oder Warnungen.
dash-preview-waiting = Warten auf das erste Echtzeitbild…
dash-preview-stopped-tip = VM ist gestoppt
dash-preview-no-frame = Noch kein Echtzeitbild
dash-preview-error = Vorschau nicht verfügbar: { $error }
dash-preview-live = Echtzeitvorschau · QMP-Bildschirmaufnahme
dash-preview-last = Letztes Bild · bleibt erhalten, während die VM gestoppt ist
dash-preview-starts = Letztes Bild · wird beim Start der VM angezeigt
dash-preview-title = Echtzeitvorschau

# --- Catalog line ---

catalog-line = { $id } · { $size } · macOS { $range }
engine-built-label = { $name } vom { $date }
cfg-image-browse = Durchsuchen…
cfg-fwd-ssh-tip = Sicher: nur von diesem PC über 127.0.0.1 erreichbar — nichts wird im Netzwerk veröffentlicht. Verbinden Sie sich vom Host aus per SSH mit dem Gast.
cfg-fwd-smb-tip = Ermöglicht anderen Geräten in Ihrem Netzwerk den Zugriff auf die freigegebenen ReimsShare-Ordner (Dateifreigabe).
cfg-fwd-screen-tip = Ermöglicht anderen Geräten in Ihrem Netzwerk, den Gastbildschirm zu sehen und zu steuern (Bildschirmfreigabe).
doctor-engine-after-choice = Engine-Paket: wird im nächsten Schritt nach der Engine-Auswahl erneut geprüft — bei einer frischen Installation noch nichts zu beheben.
month-1 = Jan.
month-2 = Feb.
month-3 = März
month-4 = Apr.
month-5 = Mai
month-6 = Juni
month-7 = Juli
month-8 = Aug.
month-9 = Sept.
month-10 = Okt.
month-11 = Nov.
month-12 = Dez.

# --- Host fixes (localized at display by code/variant/params) ---

fix-whpx-title = Windows Hypervisor Platform
fix-whpx-done = Bereits aktiviert. VMs arbeiten mit WHPX.
fix-whpx-pending = Windows fragt nach Administratorrechten; nach dem Aktivieren neu starten.
fix-tap-windows-title = TAP-Windows-Pakettreiber
fix-tap-windows-done = Ein Capture-Treiber ist bereits installiert. Bridge-Netzwerk kann Frames erfassen.
fix-tap-windows-pending = Installiert den TAP-Windows-Treiber still (Treiber-Bereitstellung, Adaptererstellung und Verbindung mit dem physischen Adapter; Administratorrechte einmalig erfragt); kein Installationsassistent.
help-tap-windows-title = TAP-Windows-Pakettreiber installieren
help-tap-windows-description = Der Bridge-Netzwerkmodus erfasst Frames vom physischen Adapter über einen Pakettreiber (Npcap oder TAP-Windows). Ohne ihn verweigern Bridge-VMs den Start (NAT- und Aus-Modus sind nicht betroffen). Die Korrektur installiert den TAP-Windows-Treiber still aus der mitgelieferten Kopie und verbindet den Adapter automatisch mit Ihrem physischen Adapter (spätestens beim ersten Start im Bridge-Modus, eine Administratoraufforderung).
help-tap-windows-step-1 = Drücken Sie auf „TAP-Windows installieren“ (im Doctor oder im Bridge-Abschnitt des Einrichtungsassistenten) und bestätigen Sie die Windows-Administratoraufforderung.
help-tap-windows-step-2 = Führen Sie nach Abschluss die Prüfungen erneut aus. Bridge-VMs mit TAP-Adapter erreichen das LAN dann direkt mit Kabelgeschwindigkeit — gemessen ≈4× schnellere Installations-Downloads als mit NAT.
help-tap-windows-doc-1 = TAP-Windows-Upstream (OpenVPN)
net-tap-install = TAP-Windows-Treiber installieren
net-tap-speed-note = Direkter TAP: auf dem Referenzhost gemessen ≈4× schnellere macOS-Installer-Downloads als mit NAT (~210 MB/min vs. ~50 MB/min Diskwachstum beim Payload-Kopieren).
fix-hyperv-hypervisor-title = Microsoft Hyper-V Hypervisor
fix-hyperv-hypervisor-done = Bereits aktiviert. WHPX verfügt über seinen Hypervisor.
fix-hyperv-hypervisor-pending = Windows fragt nach Administratorrechten; nach dem Aktivieren neu starten.
fix-udmabuf-title = Modul udmabuf laden
fix-udmabuf-detail = Der Speicher des Gasts erreicht die GPU über /dev/udmabuf; ohne das Modul kann der Gast bei 4K abstürzen.
fix-kvm-title = Diesen Benutzer zu kvm hinzufügen
fix-kvm-detail = Melden Sie sich nach dieser Änderung erneut an, um auf /dev/kvm zuzugreifen.
fix-kvm-ignore-msrs-title = kvm.ignore_msrs aktivieren
fix-kvm-ignore-msrs-detail = kvm.ignore_msrs ist ausgeschaltet: Der USB-Durchgriff kann fehlschlagen, wenn der Kernel auf einen MSR trifft, den er nicht behandelt. Der Fix schreibt Y in den Modulparameter und persistiert options kvm ignore_msrs=Y in modprobe.d.
fix-vm-max-map-count-title = vm.max_map_count erhöhen
fix-vm-max-map-count-detail = Aktueller Wert { $current }; mindestens { $want } erforderlich: Auf einer NVIDIA-GPU werden die Ansichten des Gasts sonst kopiert.
fix-lru-gen-min-ttl-ms-title = MGLRU-Schutz deaktivieren
fix-lru-gen-min-ttl-ms-detail = min_ttl_ms ist { $value }: Der Betriebssystemkern kann QEMU selbst bei freiem RAM beenden. Der Wert 0 deaktiviert den Schutz.
fix-usb-title = Regel für direkten USB-Zugriff
fix-usb-detail = Ermöglicht QEMU, USB-Geräte des Wirtsystems ohne Root-Rechte zu öffnen; erforderlich ist eine erneute Anmeldung oder ein erneutes Einstecken.
fix-raw-disks-title = Zugriffsregel für Rohdatenträger
fix-raw-disks-detail = Ermöglicht QEMU, Rohdatenträger ohne root zu öffnen: fügt Ihr Konto zur Gruppe disk hinzu und installiert eine udev-Regel für Datenträgergeräte. Melden Sie sich danach erneut an.
fix-bridge-prepare-title = Bridge reimsbr0 erstellen
fix-bridge-prepare-detail = Erstellt die leere Kernel-Bridge reimsbr0, an die Linux-VMs im Bridge-Modus ihr TAP-Gerät hängen. Beim ersten Start verbindet die VM ihren gewählten Uplink einmalig mit dieser Bridge. Benötigt iproute2 (der ip-Befehl).
fix-restart-title = PC neu starten
fix-restart-detail = Starten Sie neu, damit die neuen Einstellungen des Wirtsystems greifen.

# --- Toast finish ---

toast-done = { $label } — erledigt
toast-failed = { $label } — fehlgeschlagen
toast-action-review = Prüfen
toast-action-reinstall = Neu installieren
toast-dismiss = Benachrichtigung schließen
act-completed-in = In { $ms } ms abgeschlossen

# --- Tray ---

tray-open = Reims Studio öffnen
tray-quit = Beenden
tray-state-running = Läuft
tray-state-stopped = Gestoppt
tray-state-suspended = Pausiert
tray-state-busy = Beschäftigt
tray-screenshot = Screenshot

# --- Fix-help modal entries ---

help-generic-title = So beheben Sie diesen Befund
help-generic-description = Diese Prüfung braucht eine Änderung außerhalb des Programms. Folgen Sie der Beschreibung beim Befund.
help-generic-step-1 = Lesen Sie den Befundtext oben sorgfältig.
help-generic-step-2 = Wenden Sie die empfohlene Änderung auf dem Wirtsystem an.
help-generic-step-3 = Drücken Sie „Prüfungen erneut ausführen“ in Doctor, um das Ergebnis zu prüfen.
help-generic-doc-1 = Installationsskripte des Quellprojekts
help-virtualization-title = Hardware-Virtualisierung aktivieren
help-virtualization-description = VT-x (Intel) oder AMD-V/SVM muss in der PC-Firmware eingeschaltet sein. Reims Studio kann Firmwareeinstellungen nicht für Sie ändern.
help-virtualization-step-1 = Speichern Sie Ihre Arbeit und starten Sie dann den PC neu.
help-virtualization-step-2 = Rufen Sie die Firmwareeinstellungen mit Entf, F2, F10 oder Esc beim ersten Startbildschirm auf.
help-virtualization-step-3 = Finden Sie Advanced / CPU Configuration / Northbridge und aktivieren Sie Intel Virtualization Technology (VT-x) oder AMD-V / SVM.
help-virtualization-step-4 = Speichern und beenden. Lassen Sie den PC normal starten.
help-virtualization-step-5 = Öffnen Sie Reims Studio erneut und drücken Sie „Prüfungen erneut ausführen“ in Doctor.
help-virtualization-doc-1 = Microsoft: Virtualisierung aktivieren
help-virtualization-doc-2 = Intel: VT-x-Supportartikel
help-virtualization-doc-3 = AMD: AMD-V
help-whpx-title = Windows Hypervisor Platform aktivieren
help-whpx-description = WHPX ist die Funktion, mit der Windows QEMU-VMs ausführt. Das Programm kann sie aktivieren, aber Windows fragt nach Administratorrechten und ein Neustart ist nötig.
help-whpx-step-1 = Drücken Sie „Korrektur anwenden“ unter diesem Befund.
help-whpx-step-2 = Bestätigen Sie die Windows-Administratoraufforderung (UAC). Reims Studio fordert niemals still Administratorrechte an.
help-whpx-step-3 = Wenn das Programm „PC neu starten“ anbietet, klicken Sie zweimal zur Bestätigung, oder starten Sie Windows selbst neu.
help-whpx-step-4 = Öffnen Sie nach dem Neustart Reims Studio und drücken Sie „Prüfungen erneut ausführen“.
help-whpx-doc-1 = Microsoft: WHPX-API-Übersicht
help-whpx-doc-2 = Microsoft: Hyper-V aktivieren
help-whpx-doc-3 = install.ps1 des Quellprojekts (Referenz)
help-hyperv-hypervisor-title = Microsoft Hyper-V Hypervisor aktivieren
help-hyperv-hypervisor-description = WHPX läuft auf dem Microsoft Hyper-V Hypervisor selbst, daher reicht Windows Hypervisor Platform allein nicht aus. Das Programm kann beide aktivieren, aber Windows fragt nach Administratorrechten und ein Neustart ist nötig.
help-hyperv-hypervisor-step-1 = Drücken Sie „Korrektur anwenden“ unter diesem Befund.
help-hyperv-hypervisor-step-2 = Bestätigen Sie die Windows-Administratoraufforderung (UAC). Reims Studio fordert niemals still Administratorrechte an.
help-hyperv-hypervisor-step-3 = Wenn das Programm „PC neu starten“ anbietet, klicken Sie zweimal zur Bestätigung, oder starten Sie Windows selbst neu.
help-hyperv-hypervisor-step-4 = Öffnen Sie nach dem Neustart Reims Studio und drücken Sie „Prüfungen erneut ausführen“.
help-hyperv-hypervisor-doc-1 = Microsoft: WHPX-API-Übersicht
help-hyperv-hypervisor-doc-2 = Microsoft: Hyper-V aktivieren
help-vulkan-title = Vulkanfähigen GPU-Treiber installieren
help-vulkan-description = Der Gast erzeugt das Bild über den Vulkan-Treiber Ihrer GPU. Ohne ihn hat die VM nichts, womit sie zeichnen kann.
help-vulkan-step-1 = Installieren Sie den neuesten Treiber von NVIDIA, AMD oder Intel für Ihre GPU.
help-vulkan-step-2 = Starten Sie neu, wenn der Installer es verlangt.
help-vulkan-step-3 = Nach Wunsch: Installieren Sie das Vulkan-SDK für vulkaninfo, mit dem Doctor Ihre GPUs auflisten kann.
help-vulkan-step-4 = Drücken Sie „Prüfungen erneut ausführen“ in Doctor. Wenn allein das Werkzeug vulkaninfo fehlt, ist das kein Fehler mehr.
help-vulkan-doc-1 = Khronos: Vulkan-SDK
help-vulkan-doc-2 = Datenbank zur Vulkan-Hardware
help-vulkan-doc-3 = install-ctl.sh des Quellprojekts (Referenz)
help-udmabuf-title = udmabuf-Kernelmodul laden
help-udmabuf-description = Der Speicher des Gasts erreicht die GPU über /dev/udmabuf. Ohne das Modul kann der Gast bei 4K-Auflösungen abstürzen.
help-udmabuf-step-1 = Drücken Sie unter diesem Befund auf „Korrektur anwenden“.
help-udmabuf-step-2 = Fehlt /dev/udmabuf danach weiterhin, starten Sie den PC neu und drücken Sie auf „Prüfungen erneut ausführen“.
help-kvm-title = Zugriff auf /dev/kvm herstellen
help-kvm-description = Die Gruppe kvm gewährt Zugriff auf das Hardware-Virtualisierungsgerät. Ohne sie startet die VM nicht oder läuft sehr langsam.
help-kvm-step-1 = Drücken Sie auf „Korrektur anwenden“, um Ihren Benutzer zur Gruppe kvm hinzuzufügen.
help-kvm-step-2 = Melden Sie sich ab und wieder an (oder starten Sie neu) und drücken Sie dann auf „Prüfungen erneut ausführen“.
help-vm-max-map-count-title = vm.max_map_count erhöhen
help-vm-max-map-count-description = Die Speicherzuordnungen des Gasts brauchen einen höheren Map-Count, besonders bei NVIDIA-GPUs.
help-vm-max-map-count-step-1 = Drücken Sie auf „Korrektur anwenden“: Der Wert wird sofort erhöht und für den nächsten Start in /etc/sysctl.d dauerhaft gespeichert.
help-vm-max-map-count-step-2 = Drücken Sie im Doctor auf „Prüfungen erneut ausführen“, um den neuen Wert zu prüfen.
help-lru-gen-min-ttl-ms-title = MGLRU-Schutz gegen Thrashing deaktivieren
help-lru-gen-min-ttl-ms-description = Ein min_ttl_ms ungleich 0 erlaubt dem Kernel, QEMU-Speicher zurückzugewinnen, obwohl noch freier RAM da ist - das kann die VM beenden.
help-lru-gen-min-ttl-ms-step-1 = Drücken Sie auf „Korrektur anwenden“, um den Wert auf 0 zu setzen und per tmpfiles dauerhaft zu speichern.
help-lru-gen-min-ttl-ms-step-2 = Drücken Sie im Doctor auf „Prüfungen erneut ausführen“, um die Änderung zu prüfen.
help-kvm-ignore-msrs-title = kvm.ignore_msrs aktivieren
help-kvm-ignore-msrs-description = Bei ausgeschaltetem kvm.ignore_msrs verweigert der Kernel MSR-Zugriffe, die er nicht behandelt, was den USB-Durchgriff fehlschlagen lassen kann.
help-kvm-ignore-msrs-step-1 = Drücken Sie auf „Korrektur anwenden“, um Y nach /sys/module/kvm/parameters/ignore_msrs zu schreiben und options kvm ignore_msrs=Y in /etc/modprobe.d/reims-studio-kvm-ignore-msrs.conf dauerhaft zu speichern.
help-kvm-ignore-msrs-step-2 = Drücken Sie im Doctor auf „Prüfungen erneut ausführen“, um die Änderung zu prüfen.
help-usb-title = USB-Passthrough auf dem Host einrichten
help-usb-description = Unter Linux erlaubt eine udev-Regel QEMU, die USB-Geräte des Hosts ohne Root zu öffnen. Unter Windows installieren Sie UsbDk oder binden Sie das Gerät an den WinUSB-Treiber (zum Beispiel mit Zadig); ohne eines davon kann QEMU das Gerät nicht öffnen.
help-usb-step-1 = Unter Linux drücken Sie auf „Korrektur anwenden“, um die udev-Regel zu schreiben und udev neu zu laden. Unter Windows installieren Sie UsbDk oder binden Sie das Gerät mit Zadig an WinUSB.
help-usb-step-2 = Stecken Sie das Gerät neu an oder melden Sie sich neu an und drücken Sie dann auf „Prüfungen erneut ausführen“.
help-raw-disks-title = Rohdatenträger für Passthrough unter Linux öffnen
help-raw-disks-description = QEMU benötigt Lese- und Schreibzugriff auf das Rohdatenträgergerät. Unter Linux kommt dieser Zugriff aus der Gruppe disk plus einer udev-Regel; ohne sie bleibt das Gerät geschlossen und kein Rohdatenträger kann angeboten werden.
help-raw-disks-step-1 = Drücken Sie „Korrektur anwenden“: Ihr Konto wird zur Gruppe disk hinzugefügt und die udev-Regel für Datenträgergeräte wird installiert und neu geladen.
help-raw-disks-step-2 = Melden Sie sich erneut an (oder starten Sie neu) und drücken Sie dann „Prüfungen erneut ausführen“ im Doctor.
help-bridge-prepare-title = Linux-Bridge-Netzwerk vorbereiten
help-bridge-prepare-description = Im Bridge-Modus unter Linux hängt die Gast-NIC an einem Kernel-TAP-Gerät auf einer Host-Bridge, daher braucht der Host iproute2, /dev/net/tun und eine Bridge-Schnittstelle. Ohne sie startet eine Bridge-VM nicht (NAT und Aus funktionieren weiterhin).
help-bridge-prepare-step-1 = Drücken Sie „Korrektur anwenden“: Die leere Bridge reimsbr0 wird erstellt und hochgefahren (eine Administratorabfrage).
help-bridge-prepare-step-2 = Starten Sie dann die Bridge-VM: Ihr TAP-Gerät und der gewählte Uplink verbinden sich beim ersten Start automatisch mit reimsbr0.
help-restart-title = PC neu starten
help-restart-description = Manche Host-Änderungen wirken erst nach einem Neustart.
help-restart-step-1 = Speichern Sie Ihre Arbeit und schließen Sie offene Programme.
help-restart-step-2 = Drücken Sie auf „PC neu starten“ (zweimal zur Bestätigung) und öffnen Sie Reims Studio danach erneut.
guest-window-wayland-unavailable = Gastfenster-Optionen funktionieren in einer nativen Wayland-Sitzung nicht: Wayland gibt die Fenster anderer Anwendungen nicht preis. Melden Sie sich mit X11 oder XWayland an, um randlosen Modus oder Seitenverhältnis-Sperre zu nutzen.

# --- About page ---

about-title = macOS auf Windows und Linux
about-body = Ein tragbares Programm, um macOS in QEMU mit OpenCore, einer Brücke für die Zwischenablage des Gasts und einer Echtzeitvorschau des Bildschirms auszuführen. Ohne Installer und ohne Registrierungsschlüssel: Alles befindet sich in dem Ordner neben der ausführbaren Datei.
about-install-eyebrow = Installation
about-install-title = Dieser tragbare Ordner
about-meta-paths = Pfade
about-kv-root = Basisordner
about-kv-settings = Einstellungen
about-kv-vm-state = VM-Zustand
about-kv-bridge = Brücke
about-bridge-healthy = funktionsfähig
about-bridge-unreachable = nicht erreichbar
about-bridge-not-running = ist nicht in Betrieb
about-kv-suspend = Pausieren
about-suspend-supported = von dieser Engine unterstützt
about-suspend-not-supported = von dieser Engine nicht unterstützt
about-kv-theme = Motiv
about-open-folder = Tragbaren Ordner öffnen
about-copy-diagnostics = Diagnose kopieren
about-export-diagnostics = Diagnose-Paket exportieren
act-export-diagnostics-done = Diagnose-Paket gespeichert unter { $path }
act-export-diagnostics-failed = Diagnose konnte nicht exportiert werden: { $error }
act-drop-too-many = Der abgelegte Ordner enthält zu viele Dateien (höchstens { $limit })
act-drop-too-large = Die abgelegte Datei ist zu groß, um sie an den Gast zu senden: { $path }
act-guest-files-delivered-log = Gastdateien nach { $path } geliefert
act-clipboard-files-applied-log =
    Dateien aus der Zwischenablage des Gasts wurden in die Zwischenablage des Wirtsystems übernommen ({ $count ->
        [one] { $count } Datei in { $path }
        *[other] { $count } Dateien in { $path }
    })
act-clipboard-files-staged = Dateien des Gasts gespeichert unter { $path }
act-clipboard-files-not-applied = Die Dateien des Gasts konnten nicht in die Zwischenablage des Wirtssystems übernommen werden; es wird erneut versucht (gespeichert unter { $path })
act-clipboard-text-not-applied = Der Text des Gasts konnte nicht in die Zwischenablage des Wirtssystems übernommen werden; es wird erneut versucht ({ $error })
act-clipboard-text-skipped = Der Text des Gasts konnte nach { $attempts } Versuchen nicht in die Zwischenablage des Wirtssystems übernommen werden; er wird übersprungen, damit die nächste Nutzlast weiterkommt
act-clipboard-image-applied-log = Das Bild aus der Zwischenablage des Gasts wurde in die Zwischenablage des Wirtsystems übernommen
act-clipboard-image-not-applied = Das Bild des Gasts konnte nicht in die Zwischenablage des Wirtsystems übernommen werden
act-clipboard-image-staged = Gastbild gespeichert unter { $path } (Bilder können hier nicht in die Zwischenablage des Wirtsystems übernommen werden)
settings-display-eyebrow = Anzeige & Freigabe
settings-display-title = Anzeige des Gasts und Zwischenablage
cfg-display-title = Anzeige und Zwischenablage
cfg-display-lock-aspect = Seitenverhältnis des Fensters sperren
cfg-display-lock-aspect-note = Das Gastfenster behält die Form der Gastauflösung in ganzen Schritten; es öffnet höchstens 1080px hoch, sodass ein gesperrtes 3840x2160 oder 2560x1440 mit 1920x1080 öffnet; wirksam ab dem nächsten Start.
cfg-display-lock-aspect-fallback = Die Form dieser Auflösung braucht größere Schritte, als die Engine erlaubt, sodass die Sperre auf das Einrasten des Fensters zurückfällt; die nächstgelegene funktionierende Form ist { $shape }.
cfg-resolution-shape-note = Mit aktiviertem „Seitenverhältnis des Fensters sperren“ öffnet sich das Fenster in dieser Form in ganzen Schritten, höchstens 1080px hoch – ein gesperrtes 3840x2160 oder 2560x1440 öffnet sich mit 1920x1080. Ohne Sperre wird die gewählte Größe genau verwendet.
cfg-display-count = Anzeigen
cfg-display-count-note = Jede Anzeige nutzt vorerst dieselbe Auflösung; die Anzahl gilt ab dem nächsten Start.
cfg-display-auto-res = Automatische Auflösung nach dem Zielbildschirm
cfg-display-auto-res-note = Stellt die Auflösung des Gasts bei jedem Start nach dem gewählten Bildschirm ein; die Auswahl der Auflösung bleibt als Rückfalloption bestehen.
cfg-display-borderless = Gastfenster ohne Rahmen
cfg-display-borderless-note = Blendet den Fensterrahmen des Gastfensters aus, während die VM läuft; der Fensterrahmen wird beim Beenden der VM wiederhergestellt.
cfg-display-host-drop = Dateien, die auf das Gastfenster gezogen werden, an den Gast senden
cfg-display-host-drop-note = Auf das Engine-Fenster gezogene Dateien werden am Zeiger als nativer Drag an den Gast übergeben; gilt ab dem nächsten Start.
cfg-display-host-drop-unsupported = Die installierte Engine unterstützt kein Host-Drag-in — aktualisieren Sie die Engine, um dies zu nutzen.
cfg-display-ime-bridge = Windows-IME-Brücke
cfg-display-ime-bridge-note = Sendet Text aus einer Windows-IME (CJK, Emoji, Sprache) direkt an den Gast statt ans QEMU-Fenster. Erfordert den Gast-Agenten; während die VM läuft ist ein Low-Level-Tastatur-Hook installiert.
cfg-display-ime-bridge-windows-only = Nur Windows.
cfg-fullscreen-hotkey = Vollbild-Hotkey
cfg-fullscreen-hotkey-note = Solange das Gastfenster den Fokus hat, schaltet diese Tastenkombination den Vollbildmodus um (nur Windows; unter Linux wird noch kein globaler Hotkey registriert). Sie sendet nie Tasten an den Gast. Esc beendet den Vollbildmodus ebenfalls, solange das Gastfenster den Fokus hat (nur Windows), sodass ein Vollbild-Gast auf einem einzigen Monitor nie zur Falle wird.
cfg-fullscreen-hotkey-invalid = Diese Tastenkombination ist ungültig oder von Windows reserviert (eine Modifikatortaste ist erforderlich, außer bei F1-F12).
cfg-fullscreen-hotkey-windows-only = Die Vollbild-Tastenkombination funktioniert nur unter Windows.
settings-clipboard-eyebrow = Zwischenablage
settings-clipboard-title = Richtlinie zur Zwischenablage-Synchronisierung
cfg-clipboard-enabled = Synchronisierung der Zwischenablage aktiviert
cfg-clipboard-enabled-note = Aus bedeutet: Zwischen Wirtsystem und Gast werden in keiner Richtung Inhalte übertragen.
cfg-clipboard-direction = Richtung
cfg-clipboard-direction-bidirectional = Beide Richtungen
cfg-clipboard-direction-host-to-guest = Wirt → Gast
cfg-clipboard-direction-guest-to-host = Gast → Wirt
cfg-clipboard-text = Text synchronisieren
cfg-clipboard-text-note = Kopiert Klartext zwischen den Zwischenablagen von Wirt und Gast.
cfg-clipboard-files = Dateien synchronisieren
cfg-clipboard-files-note = Kopiert Dateien zwischen den Zwischenablagen von Wirt und Gast, nicht nur Text.
cfg-clipboard-images = Bilder synchronisieren
cfg-clipboard-images-note = Kopiert PNG-Bilder zwischen den Zwischenablagen von Wirt und Gast, nicht nur Text.
settings-shared-title = Zusätzliche freigegebene Ordner
settings-vm-eyebrow = Maschine
settings-vm-title = Größe und Geräte der VM
settings-vm-ram = RAM (MiB)
settings-vm-vcpus = vCPUs
settings-vm-save-sizing = Größe speichern
settings-vm-disk-controller = Festplattencontroller
cfg-disk-controller-nvme = NVMe
cfg-disk-controller-ahci = SATA (AHCI)
settings-vm-graphics = Grafik
settings-vm-graphics-reims = reims-vgpu (beschleunigt)
settings-vm-graphics-svga = VMware SVGA (Abgesicherter Modus)
settings-vm-graphics-lavapipe = Lavapipe (Diagnose)
settings-vm-graphics-lavapipe-note = Lavapipe ist ein Diagnosemodus, der in vm.toml gespeichert ist. Er kann hier nicht ausgewählt werden: reims-ctl hat keinen Graphics-Wert dafür, daher startet die VM mit dem Standardgerät der Engine. Wählen Sie Reims oder den abgesicherten Modus, um den gespeicherten Modus zu ändern.
settings-vm-resolution = Auflösung
settings-vm-audio = Audio (Soundgeräte)
settings-vm-audio-note = Zwei virtio-Soundgeräte: ein Lautsprecher und ein Mikrofon. Gilt ab dem nächsten Start.
settings-vm-next-start = Änderungen gelten ab dem nächsten Start. Der Festplattencontroller kann nur bei nicht angehängtem Installer geändert werden.
settings-shared-default = Nur der Standardordner ReimsShare ist freigegeben.
settings-shared-readonly = schreibgeschützt
act-display-saved = Anzeigeeinstellungen gespeichert
act-display-saved-log = Anzeigeeinstellungen in vm.toml gespeichert.
act-ime-hook-started-log = Windows-IME-Hook installiert.
act-ime-hook-failed-log = Windows-IME-Hook konnte nicht installiert werden: { $error }
act-ime-dispatch-dropped-log = IME-Brücke hat { $count } Phrase(n) verworfen: Gast-Transport war nicht verfügbar.
act-display-not-saved = Anzeigeeinstellungen konnten nicht gespeichert werden: { $error }
act-display-save-failed-log = Das Speichern der Anzeigeeinstellungen ist fehlgeschlagen.
act-clipboard-policy-saved = Richtlinie für die Zwischenablage gespeichert
act-clipboard-policy-saved-log = Richtlinie für die Zwischenablage in vm.toml gespeichert.
act-clipboard-policy-not-saved = Richtlinie für die Zwischenablage konnte nicht gespeichert werden: { $error }
act-vm-sizing-saved = VM-Größe gespeichert — sie gilt ab dem nächsten Start.
act-vm-sizing-saved-log = VM-Größe in vm.toml gespeichert.
act-vm-sizing-not-saved = VM-Größe konnte nicht gespeichert werden: { $error }
act-vm-disk-bus-saved = Festplattencontroller gespeichert — er gilt ab dem nächsten Start.
act-vm-disk-bus-saved-log = Festplattencontroller in vm.toml gespeichert.
act-vm-disk-bus-not-saved = Festplattencontroller konnte nicht gespeichert werden: { $error }
act-vm-disk-bus-installer = Werfen Sie den Installer aus, bevor Sie den Festplattencontroller wechseln.
act-vm-graphics-saved = Grafikmodus gespeichert — er gilt ab dem nächsten Start.
act-vm-graphics-saved-log = Grafikmodus in vm.toml gespeichert.
act-vm-graphics-not-saved = Grafikmodus konnte nicht gespeichert werden: { $error }
act-vm-audio-saved = Audioeinstellung gespeichert — sie gilt ab dem nächsten Start.
act-vm-audio-saved-log = Audioeinstellung in vm.toml gespeichert.
act-vm-audio-not-saved = Audioeinstellung konnte nicht gespeichert werden: { $error }
act-vm-resolution-saved = Auflösung gespeichert — sie gilt ab dem nächsten Start.
act-vm-resolution-saved-log = Auflösung in vm.toml gespeichert.
act-vm-resolution-not-saved = Auflösung konnte nicht gespeichert werden: { $error }
act-applies-next-start = Gilt ab dem nächsten VM-Start
act-importing-disk = Vorhandene Festplatte wird importiert…
act-importing-disk-desc = Die Festplatte wird im VM-Ordner in qcow2 umgewandelt.
act-cancelling-import = Der Festplattenimport wird abgebrochen…
act-disk-import-failed = Der Festplattenimport wurde nicht beendet
act-disk-import-failed-status = Festplattenimport fehlgeschlagen: { $error }
act-disk-import-failed-log = Festplattenimport fehlgeschlagen: { $error }
act-bridge-agent-prepare-failed-log = Die Dateien des Gast-Agenten konnten nicht aktualisiert werden: { $error }
act-bridge-folders-log = Die Manifestdatei der freigegebenen Ordner für den Gast-Agenten konnte nicht aktualisiert werden: { $error }
about-no-engine = Keine Engine gewählt
about-diagnostics =
    Reims Studio { $version }
    Wirtsystem: { $host } ({ $arch })
    Basisordner: { $root }
    Engine: { $engine }
    VM: { $vm }
    RAM: { $ram } MiB · vCPUs: { $vcpus }
    Pausieren möglich: { $suspend }
about-hl-eyebrow = Was Sie tun können
about-hl-title = Höhepunkte
about-meta-features = Funktionen
about-hl-lifecycle = VM-Lebenszyklus
about-hl-lifecycle-desc = Starten, Stoppen, Pausieren und Fortsetzen über das mitgelieferte reims-ctl; das Programm erstellt niemals seine eigene QEMU-Befehlszeile.
about-hl-snapshots = Momentaufnahmen
about-hl-snapshots-desc = Interne Momentaufnahmen der Platte mit einer Tabelle mit Datumsangaben, einer Bestätigung für die Wiederherstellung und einer QCOW2-Komprimierung an Ort und Stelle.
about-hl-guest-tools = Gastwerkzeuge
about-hl-guest-tools-desc = Bidirektionale Synchronisierung der Zwischenablage und ein WebDAV-Freigabeordner, unter macOS in ~/ReimsShare eingehängt; ziehen Sie Dateien auf dieses Fenster, um sie zu senden.
about-hl-diagnostics = Diagnose
about-hl-diagnostics-desc = Echtzeit-Bildschirmvorschau über QMP, Prüfungen des Wirtsystems mit geführten Korrekturen und eine kopierbare Diagnose für Fehlerberichte.
about-hl-portable = Tragbar
about-hl-portable-desc = Ohne Installer und ohne Registrierungsschlüssel: Engines, VMs, Einstellungen und Zwischenspeicher befinden sich in diesem Ordner und werden mit ihm verschoben.
about-docs-eyebrow = Dokumentation
about-docs-title = Anleitungen in diesem Repository
about-meta-docs = docs
about-docs-body = Schnellstart, Architektur, Engine-Versionen und Fehlerbehebung: dieselben Seiten, auf die die anderen Bildschirme verweisen, an einem Ort.
about-doc-quick-start = Schnellstart
about-doc-architecture = Architektur
about-doc-engine-builds = Engine-Versionen
about-doc-troubleshooting = Fehlerbehebung
about-doc-ui-style = Stil der Benutzeroberfläche
about-doc-changelog = Änderungsprotokoll
about-project-eyebrow = Projekt
about-project-title = Links und Unterstützung
about-project-body = Quellcode, Versionshinweise und das System zur Fehlerverfolgung sind auf GitHub zu finden.
about-repository = Quellcode
about-releases = Releases
about-report-issue = Problem melden
about-credits-eyebrow = Anerkennung
about-credits-title = Auf freier Software aufgebaut
about-meta-upstream = Quellprojekt
about-credits-body = iced und shadcn-iced für die Oberfläche, QEMU für den Emulator, OpenCore für das Startprogramm und die Abzweigung reims-vgpu für die virtuelle GPU.
about-credits-body2 = Die CI dieses Projekts erstellt die Engines aus steelbrain/reims-vgpu (Treiber des Gasts und GPU) und steelbrain/qemu-reims-vgpu (mit Anpassungen versehenes QEMU). Das Programm selbst kompiliert niemals eine Engine.
about-credit-vgpu = reims-vgpu (Treiber)
about-credit-qemu = qemu-reims-vgpu (Abzweigung von QEMU)
about-credit-pins = Fixierte Engine-Versionen und Dokumentation zur Erstellung
about-trademark = macOS ist eine Marke von Apple Inc. Reims Studio enthält keine Software von Apple.

# --- Engine page ---

ep-summary-title = Aktive Version und Herkunft
ep-summary-meta = Woher stammt diese Version?
ep-kv-active = Aktiv für die VM
ep-kv-installed-here = Hier installiert
ep-kv-catalog = Katalog
ep-no-engine = noch keine Engine installiert
ep-src-remote = GitHub-Release (aktuell)
ep-src-cached = lokale Kopie (ohne Netzwerk)
ep-src-empty = noch nicht heruntergeladen
ep-summary-body = Eine Engine ist ein von der CI erstelltes Paket: die Gasttreiber von reims-vgpu und die virtuelle GPU (steelbrain/reims-vgpu) sowie mit Anpassungen versehenes QEMU (steelbrain/qemu-reims-vgpu). Das Programm kompiliert niemals eine Engine; es lädt sie herunter, prüft sie und wählt sie aus.
ep-build-docs = Dokumentation zur Erstellung
ep-builds-title = Veröffentlichte Versionen
ep-badge-active = Aktiv
ep-badge-newer = Neuer verfügbar
ep-row-meta = { $size } · macOS { $range }
ep-undated = undatiert
ep-none-title = Keine Version gewählt
ep-detail-empty-title = Noch nichts zu zeigen
ep-detail-empty-hint = Aktualisieren Sie den Katalog von GitHub und wählen Sie dann links eine Version.
ep-active-vm = Aktiv für die VM
ep-not-installed = Nicht installiert
ep-ready = Bereit zur Nutzung
ep-use-for-vm = Für die VM verwenden
ep-detail-title = Gewählte Version
ep-detail-meta = Details und Versionshinweise
ep-provenance = Herkunft — fixierte Revisionen des Quellprojekts, aus denen dieses Paket erstellt wurde:
ep-kv-archive = Archiv
ep-kv-qemu-fork = Abzweigung von QEMU
ep-release-page = Seite der GitHub-Releases

# --- Settings: remaining cards ---

set-engine-title = Aktive Version
set-engine-meta = Auf der Engine-Seite durchsuchen und installieren
set-engine-none-line = Noch keine Engine gewählt.
set-ready-vm = Bereit für die VM
set-manage-engines = Engines verwalten
set-checks-meta = Sie werden bei jedem Start automatisch ausgeführt
set-no-report = Noch kein Bericht.
set-probes-busy = Die Prüfungen des Wirtsystems werden im Hintergrund ausgeführt; das Fenster bleibt verfügbar.
set-probes-pending = Die Prüfungen des Wirtsystems werden im Hintergrund ausgeführt und erscheinen hier nach ihrem Abschluss.
set-last-run = Letzte Ausführung: { $when }
ago-not-run = noch nicht ausgeführt
set-checking = Prüfung läuft…
set-run-checks = Prüfungen des Wirtsystems ausführen
set-blockers-note = Blockierende Probleme werden immer durchgesetzt; Warnungen sind unverbindlich.
set-tuning-eyebrow = Anpassungen des Wirtsystems
set-tuning-title = Freiwillige Änderungen am System
set-tuning-meta = Administratorrechte erforderlich
set-no-tweaks = Die letzte Prüfung schlug keine Anpassungen des Wirtsystems vor.
set-fix-all = Alle möglichen Korrekturen anwenden
set-fix-all-note = Wendet jede Schnellkorrektur nacheinander an; Ihr Betriebssystem fragt bei jedem Schritt nach Administratorrechten.
set-applied = Angewendet
set-needs-attention = Braucht Aufmerksamkeit
set-apply-elevation = Mit Administratorrechten anwenden
set-ports-eyebrow = Erweitert
set-ports-title = Ports und GPU
set-bridge-port = Port der Brücke
set-qmp-port = QMP-Port
set-vulkan-gpu = GPU mit Vulkan-Unterstützung
set-gpu-placeholder = 10de:2204 (leer = Standard des Wirtsystems)
set-ports-note = Ändern Sie die Ports nur, wenn ein anderes Programm den Standardport bereits belegt.
settings-keymap-eyebrow = Gasteingabe
settings-keymap-title = Tastaturkürzel
settings-keymap-preset = Vorlage
settings-keymap-preset-raw = Unverändert
settings-keymap-preset-mac = macOS-Tastenkombinationen
settings-keymap-preset-custom = Benutzerdefiniert
settings-keymap-ctrl = Strg
settings-keymap-alt = Alt / Option
settings-keymap-super = Windows-/Super-Taste
settings-keymap-shift = Umschalt
settings-keymap-target-ctrl = Strg
settings-keymap-target-alt = Option (Alt)
settings-keymap-target-meta = ⌘ Cmd
settings-keymap-target-none = Ignorieren
settings-keymap-preview = { $from } → { $to } im Gast
settings-keymap-note = Zuerst gelten die exakten Kombinationen, dann die Modifikatorzeilen oben. Gilt nur für den CLI-Befehl key — die Gasteinrichtung und das QEMU-Fenster bleiben unberührt.
settings-keymap-target-shift = Umschalt
settings-keymap-bindings-vm = Eigene Kombinationen — diese VM
settings-keymap-bindings-empty-vm = Noch keine Kombinationen für diese VM — fügen Sie unten eine hinzu.
settings-keymap-binding-host = Host-Kombination
settings-keymap-binding-guest = Gast-Kombination
settings-keymap-binding-add = Regel hinzufügen
settings-keymap-binding-delete = Regel löschen
settings-keymap-binding-error = Diese Kombination kann so nicht gesendet werden — korrigieren oder Zeile löschen.
settings-keymap-chip-alt-space = Alt+Space → Cmd+Space
settings-keymap-chip-alt-tab = Alt+Tab → Cmd+Tab
set-save-settings = Einstellungen speichern
set-render-command = QEMU-Befehl erzeugen
set-maint-eyebrow = Wartung
set-maint-title = Einrichtung und Ordner
set-maint-meta = Selten nötig
set-maint-body = Wenn Sie die Einrichtung erneut ausführen, wird der Assistent erneut angezeigt, ohne dass die VM gelöscht wird.
set-rerun-setup = Einrichtung erneut ausführen
set-create-arm = arm64-VM erstellen

# --- Actions: shell / tray / settings form ---

act-setup-incomplete = Die Einrichtung ist noch nicht abgeschlossen: Die VM muss erfolgreich starten.
act-setup-complete = Einrichtung abgeschlossen. Sie können jetzt die Übersicht verwenden.
act-setup-skipped = Einrichtung übersprungen — vorhandene VMs im Dashboard geöffnet
act-setup-flag-written = setup_done.flag konnte nicht geschrieben werden: { $error }
act-setup-complete-log = Einrichtung abgeschlossen
act-setup-flag-removed = setup_done.flag konnte nicht entfernt werden: { $error }
act-opened-doc = Dokumentation geöffnet: { $url }
act-browser-failed = Browser konnte nicht starten: { $error }
act-copied = In die Zwischenablage kopiert.
act-opened-path = Geöffnet: { $path }
act-could-not-open = { $path } konnte nicht geöffnet werden: { $error }
act-log-paused = Protokollierung pausiert
act-log-resumed = Protokollierung fortgesetzt
act-cancelling-update = Das Herunterladen der Aktualisierung wird abgebrochen…
act-window-minimized-log = Schließen des Fensters angefordert; in den Infobereich minimiert statt beendet
act-tray-hidden-log = Schließen des Fensters angefordert; in den Infobereich ausgeblendet statt beendet
act-tray-hide-failed-log = echtes Ausblenden nicht verfügbar; in den Infobereich minimiert statt beendet
act-tray-start-hidden-unavailable-log = mit --background gestartet, aber kein Infobereich-Symbol verfügbar; das Fenster bleibt sichtbar
act-tray-hide-on = Das Schließen des Fensters blendet es in den Infobereich aus (oder minimiert es, wo Ausblenden nicht verfügbar ist).
act-tray-hide-off = Das Schließen des Fensters beendet das Programm.
act-tray-screenshot-copied = Screenshot in die Zwischenablage kopiert.
act-tray-screenshot-failed = Screenshot fehlgeschlagen: { $error }
act-tray-autostart-on = Reims Studio startet künftig ausgeblendet bei der Anmeldung.
act-tray-autostart-off = Reims Studio startet nicht mehr bei der Anmeldung.
act-tray-autostart-vm-on = Die VM startet beim App-Start.
act-tray-autostart-vm-off = Die VM startet nicht mehr automatisch beim App-Start.
act-tray-autostart-failed = Autostart-Eintrag konnte nicht geschrieben werden: { $error }
act-settings-tray-unavailable-hint = Kein Infobereich-Host auf diesem Desktop erkannt; das Fenster wird statt in den Infobereich in die Taskleiste minimiert (ein StatusNotifier-Host, z. B. ein Panel-Plugin oder die GNOME-Erweiterung AppIndicator, stellt das Symbol bereit).
act-settings-tray-unavailable-hint-generic = Auf diesem System ist kein Infobereich-Symbol verfügbar; das Fenster wird statt in den Infobereich in die Taskleiste minimiert.
act-tray-not-saved = Die Einstellung für den Infobereich wurde nicht gespeichert: { $error }
act-creating-vm = VM wird erstellt
act-writing-vm = { $name } und das zugehörige OpenCore-Abbild werden geschrieben
act-vm-not-created = VM nicht erstellt
act-forward-saved = Weiterleitung gespeichert — sie wird ab dem nächsten Start angewendet.
act-forwards-saved-log = VM-Weiterleitungen gespeichert
act-forward-not-saved = Weiterleitung nicht gespeichert: { $error }
act-forwards-save-failed-log = Das Speichern der Weiterleitungen ist fehlgeschlagen: { $error }
act-keymap-saved = Tastenzuordnung gespeichert — CLI-key-Befehle verwenden sie ab dem nächsten Befehl.
act-keymap-saved-log = VM-Tastenzuordnung gespeichert
act-keymap-not-saved = Tastenzuordnung nicht gespeichert: { $error }
act-keymap-save-failed-log = Das Speichern der VM-Tastenzuordnung ist fehlgeschlagen: { $error }
act-forward-exists = Diese Weiterleitung existiert bereits.
act-remove-forward-log = Weiterleitung entfernt: { $hostfwd }
act-forward-ports-invalid = Weiterleitungs-Ports sind Zahlen von 1 bis 65535.
act-settings-saved-status = Einstellungen in settings.toml gespeichert.
act-settings-saved-log = Einstellungen gespeichert
act-settings-saved-title = Einstellungen gespeichert
act-settings-not-saved-status = Einstellungen nicht gespeichert: { $error }
act-settings-not-saved-title = Einstellungen nicht gespeichert

# --- Actions: Doctor ---

act-doctor-fresh = Die Prüfungen des Wirtsystems sind noch aktuell; kein erneuter Durchlauf ist nötig.
act-applying-fix = { $title } wird angewendet…
act-fix-queue-restart-left = Alle Schnellkorrekturen sind angewendet; Änderungen mit Neustart bleiben manuell anzuwenden.
act-no-quick-fixes = Keine Schnellkorrekturen ausstehend.
act-fix-applied-status = { $label } angewendet. { $output }
act-done-word = Erledigt.
act-fix-applied-log = Korrektur für das Wirtsystem angewendet: { $label }
act-restart-required-log = ein Neustart ist erforderlich, um die neuen Einstellungen des Wirtsystems anzuwenden
act-fix-rerunning = Korrektur angewendet. Die Prüfungen des Wirtsystems werden erneut ausgeführt…
act-no-restart-pending = Kein Neustart ausstehend.
act-restart-confirm = Klicken Sie erneut auf „PC neu starten“, um den Neustart zu bestätigen.
act-restart-requested = Neustart angefordert. Der PC wird neu starten.
act-all-quick-applied = Alle Schnellkorrekturen angewendet.
act-applying-fix-elevation = { $title } wird angewendet — Ihr Betriebssystem fragt nach Administratorrechten.
act-checking-title = Dieser PC wird geprüft
act-checking-desc = Wirtsystem, GPU und installierte Werkzeuge werden geprüft
act-doctor-done-log = Die Pre-Flight-Prüfungen mit den Wirtsystemdaten sind abgeschlossen
act-doctor-complete = Die Prüfungen des Wirtsystems sind abgeschlossen. Prüfen Sie die Ergebnisse unten.
act-doctor-new-first =
    { $count ->
        [one] 1 neuer Befund: { $cause }
       *[other] { $count } neue Befunde. Erster: { $cause }
    }
act-no-autofix-virtualization = Aktivieren Sie VT-x oder AMD-V in der PC-Firmware (BIOS/UEFI), speichern und starten Sie neu. Das lässt sich nicht aus dem Launcher ändern.
act-no-autofix-vulkan = Installieren Sie die Vulkan-Laufzeitumgebung für den Treiber Ihrer GPU (oder die Werkzeuge des Vulkan-SDK zur Diagnose). Eine GPU ist für das Fenster des Gasts nötig.
act-no-autofix-generic = Dieser Befund hat keine automatische Korrektur; folgen Sie seiner Beschreibung.
act-guest-network-not-restored = Das Netzwerk des Gasts wurde nicht wiederhergestellt: { $error }

# --- Actions: catalog & install ---

act-catalog-downloading = Engine-Katalog wird von GitHub heruntergeladen…
act-refreshing-engines = Engines werden aktualisiert
act-downloading-index = Der Index der veröffentlichten Version wird heruntergeladen
act-catalog-refreshed-log =
    { $count ->
        [one] Katalog im Hintergrund aktualisiert: 1 Version
       *[other] Katalog im Hintergrund aktualisiert: { $count } Versionen
    }
act-catalog-refresh-failed-log = Die Hintergrundaktualisierung des Katalogs ist fehlgeschlagen (der Zwischenspeicher bleibt erhalten): { $error }
act-engine-selected = Engine gewählt { $id }
act-engine-selected-log = Engine gewählt { $id }
act-stop-vm-engine = Stoppen Sie die VM, bevor Sie ihre Engine-Version wechseln.
act-select-engine-first = Wählen Sie zuerst eine Engine.
act-no-vm-to-update = Keine VM zu aktualisieren: { $error }
act-vm-now-uses = Die VM nutzt jetzt { $id }
act-vm-reprovisioned-log = VM wurde mit { $id } neu konfiguriert
act-channel-cached = Engine-Kanal: { $channel } (lokale Kopie)
act-select-engine-url = Wählen Sie eine Engine, bevor Sie ihre URL kopieren.
act-opened-release = Seite der GitHub-Releases geöffnet: { $url }
act-no-release-url = Diese Engine besitzt keine URL für die Seite der GitHub-Releases.
act-catalog-loaded =
    { $count ->
        [one] 1 Engine-Version von GitHub geladen.
       *[other] { $count } Engine-Versionen von GitHub geladen.
    }
act-catalog-log =
    { $count ->
        [one] Katalog: 1 Version
       *[other] Katalog: { $count } Versionen
    }
act-offline-cached = Ohne Netzwerk: Anzeige des zwischengespeicherten Katalogs. { $error }
act-catalog-unavailable = Katalog nicht verfügbar: { $error }
act-catalog-refresh-failed = Katalog-Aktualisierung fehlgeschlagen: { $error }
act-select-engine-install = Wählen Sie eine Engine, bevor Sie sie installieren.
act-downloading-engine = { $id } wird heruntergeladen…
act-installing-engine = Engine wird installiert
act-downloading = Herunterladen von { $id }
act-remove-installer-failed = Alter Installer konnte nicht entfernt werden: { $error }
act-vm-registered-starting = VM in reims-ctl registriert; sie wird gestartet…
act-starting-vm = VM wird gestartet
act-restarting-vm = VM wird neu gestartet
act-deleting-vm = VM wird gelöscht
act-registering-launching = QEMU wird registriert und gestartet
act-installer-failed-status = Installer fehlgeschlagen: { $error }
act-installer-failed = Installer fehlgeschlagen
act-installer-prep-failed-log = Installer-Vorbereitung fehlgeschlagen: { $error }
act-cancelling-download = Herunterladen wird abgebrochen…
act-engine-installed-status = Engine heruntergeladen, verifiziert und installiert.
act-engine-installed-log = Engine installiert
act-engine-install-failed = Engine-Installation fehlgeschlagen: { $error }
act-engine-install-failed-log = Engine-Installation fehlgeschlagen: { $error }
act-engine-installed-title = Engine installiert
act-engine-install-failed-title = Engine-Installation fehlgeschlagen
act-downloading-installer = macOS-{ $version }-Installer wird heruntergeladen…
act-preparing-installer = macOS-Installer wird vorbereitet
act-starting-download = Das Herunterladen beginnt…

# --- Actions: VM lifecycle ---

act-vm-saved-log = VM { $name } gespeichert: { $ram } MiB, { $vcpus } vCPUs
act-host-settings-applied-log = OpenCore-Einstellungen des Wirtsystems automatisch angewendet
act-host-settings-failed-log = Die OpenCore-Einstellungen des Wirtsystems sind fehlgeschlagen: { $error }
act-vm-created-title = VM erstellt
act-vm-created-desc = { $name } · { $ram } MiB, { $vcpus } vCPUs
act-vm-not-created-status = VM nicht erstellt: { $error }
act-eject-suspended-first = Setzen Sie den Pausierungszustand fort oder verwerfen Sie ihn, bevor Sie den Installer auswerfen.
act-installer-ejected = Installer für den nächsten VM-Start ausgeworfen.
act-installer-ejected-log = Installer aus der VM ausgeworfen
act-eject-failed = Installer konnte nicht ausgeworfen werden: { $error }
act-command-rendered = QEMU-Befehl erzeugt; siehe Protokolle.
act-command-failed = Befehl fehlgeschlagen: { $error }
act-vm-started-title = VM gestartet
act-qemu-running-installer = QEMU läuft mit angehängtem macOS-Installer.
act-vm-resumed-msg = VM aus ihrem gespeicherten Zustand fortgesetzt
act-vm-did-not-start-status = Die VM ist nicht gestartet: { $error }
act-vm-did-not-start = Die VM ist nicht gestartet
act-snap-list-failed-log = Die Liste der Momentaufnahmen konnte nicht erstellt werden: { $error }
act-suspended-status = VM pausiert · { $size } gespeichert
act-suspend-failed = Pausieren fehlgeschlagen: { $error }
act-resume-failed = Fortsetzen fehlgeschlagen: { $error }
act-compacted-status = Platte komprimiert: { $reclaimed } freigegeben ({ $before } -> { $after })
act-compaction-failed = Platten-Kompaktierung fehlgeschlagen: { $error }
act-snap-failed = Die Momentaufnahme ({ $verb }) ist fehlgeschlagen: { $error }
act-snap-verb-create = Erstellung
act-snap-verb-restore = Wiederherstellung
act-snap-verb-delete = Löschung
act-snap-working-create = Die Momentaufnahme wird erstellt
act-snap-working-restore = Die Momentaufnahme wird wiederhergestellt
act-snap-working-delete = Die Momentaufnahme wird gelöscht
snap-op-create = Die Momentaufnahme { $tag } wurde erstellt
snap-op-restore = Die Momentaufnahme { $tag } wurde wiederhergestellt
snap-op-delete = Die Momentaufnahme { $tag } wurde gelöscht
act-snap-name-required = Der Name der Momentaufnahme ist erforderlich
act-snap-name-too-long = Der Name der Momentaufnahme darf höchstens 64 Zeichen lang sein
act-snap-name-invalid = Der Name der Momentaufnahme enthält ungültige Zeichen
act-arm-created = arm64-VM erstellt; siehe Protokolle für ihren Status.
ctl-label-stop = VM-Stopp
ctl-label-status = VM-Status
ctl-label-arm = arm64-VM
ctl-label-force-stop = VM-Notstopp
ctl-success-stop = VM gestoppt
ctl-success-status = VM-Status
ctl-success-arm = arm64-VM
ctl-success-force-stop = VM notgestoppt
act-ctl-reply = { $label }: { $reply }
act-ctl-failed = { $label } fehlgeschlagen: { $error }
act-arm-needs-host = arm64-VMs benötigen einen arm64-Mac oder ein Linux-Wirtsystem.
act-install-engine-first = Installieren Sie zuerst eine Engine.
act-no-arm-ctl = Dieses Engine-Paket enthält kein reims-ctl für arm64-VMs.
act-creating-arm = arm64-VM wird mit reims-ctl erstellt…
act-qemu-not-found = QEMU-Prozess noch nicht gefunden; die Anpassung des Wirtsystems wurde übersprungen
act-host-tuning-failed-log = Die Anpassung des Wirtsystems ist fehlgeschlagen: { $error }
act-screen-blank-log = Die Bildschirmaufnahme war leer; das letzte Vorschaubild bleibt erhalten
act-flag-cleared-log = ui_booting.flag nach 3 s gelöscht
act-flag-not-cleared-log = ui_booting.flag konnte nicht gelöscht werden: { $error }
act-qemu-stopped-unexpectedly = QEMU wurde unerwartet gestoppt; die Vorschau behält das letzte Bild.
act-qemu-gone-log = Der QEMU-Prozess ist verschwunden; die VM läuft nicht mehr
act-vm-adopted-log = Bereits laufende VM übernommen

# --- Actions: snapshots / suspend ---

act-no-engine-snapshots = Keine Engine für Momentaufnahmen gewählt.
act-resume-first-snapshots = Setzen Sie den Pausierungszustand fort oder verwerfen Sie ihn, bevor Sie Momentaufnahmen ändern.
act-stop-vm-snapshots = Stoppen Sie die VM, bevor Sie Momentaufnahmen ändern.
act-stop-vm-delete = Stoppen Sie die VM, bevor Sie sie löschen.
act-resume-first-restart = Setzen Sie den Pausierungszustand fort oder verwerfen Sie ihn, bevor Sie neu starten.
act-vm-deleted-log = VM gelöscht
act-delete-vm-failed = VM konnte nicht gelöscht werden: { $error }
act-suspend-unsupported = Diese Engine-Version kann den Gast nicht pausieren: Sie meldet keine vm-suspend-Fähigkeit.
act-suspend-space = Nicht genug freier Platz zum Pausieren: etwa { $need } freier Platz erforderlich, nur { $free } verfügbar.
act-suspending-vm = VM wird pausiert
act-saving-guest-state = Der Zustand des Gasts wird auf der Platte gespeichert
act-no-engine-resume = Keine Engine gewählt, um die VM fortzusetzen.
act-resuming-vm = VM wird fortgesetzt
act-restoring-state = Der gespeicherte Zustand des Gasts wird wiederhergestellt
act-suspend-discarded = Pausierungszustand verworfen.
act-suspend-discarded-log = Pausierungszustand verworfen
act-discard-failed = Pausierungszustand konnte nicht verworfen werden: { $error }
act-discard-failed-log = Das Verwerfen des Pausierungszustands ist fehlgeschlagen: { $error }
act-resume-first-compact = Setzen Sie den Pausierungszustand fort oder verwerfen Sie ihn, bevor Sie die Platte komprimieren.
act-stop-vm-compact = Stoppen Sie die VM, bevor Sie ihre Platte komprimieren.
act-no-engine-compact = Keine Engine für die Komprimierung der Platte gewählt.
act-compacting-disk = Platte wird komprimiert
act-compacting-desc = disk.qcow2 wird ohne gelöschte Blöcke neu aufgebaut
act-resume-first-resize = Setzen Sie den Pausierungszustand fort oder verwerfen Sie ihn, bevor Sie die Platte vergrößern.
act-stop-vm-resize = Stoppen Sie die VM, bevor Sie ihre Platte vergrößern.
act-no-engine-resize = Keine Engine für das Vergrößern der Platte gewählt.
act-resizing-disk = Platte wird vergrößert
act-resized-status = Platte vergrößert: { $before } -> { $after }
act-resize-expanded-marked = APFS-Erweiterung des Gastes als erledigt markiert.

# --- Actions: bridge ---

act-bridge-stopped-log = Der Brückendienst für den Gast wurde gestoppt
act-bridge-failed-status = Die Brücke zum Gast ist fehlgeschlagen: { $error }
act-bridge-failed-log = die Brücke zum Gast ist fehlgeschlagen: { $error }
act-clipboard-pushed-log = Die Zwischenablage des Wirtsystems wurde an den Gast gesendet
act-clipboard-push-failed-log = Das Senden der Zwischenablage ist fehlgeschlagen: { $error }
act-paste-failed-log = Das Einfügen in den Gast ist fehlgeschlagen: { $error }
act-guest-frontmost-log = vorderste App im Gast: { $app }
act-clipboard-applied-log = Übernahme von { $count } Bytes der Zwischenablage vom Gast
act-guest-agent-reinstall-copied = Installationsbefehl für den Gast-Agenten in die Zwischenablage kopiert. Im Gast: Terminal fokussieren, einfügen (Cmd+V), Enter drücken — und bei macOS-Berechtigungsanfragen auf Erlauben klicken.
act-guest-agent-reinstall-failed = Die Dateien des Gast-Agenten konnten für die Neuinstallation nicht vorbereitet werden: { $error }
act-guest-agent-reinstall-no-port = Die Brücken-Portnummer ist ungültig — stellen Sie in den Einstellungen eine numerische Brücken-Portnummer ein und versuchen Sie die Neuinstallation erneut.
act-drop-copy-failed = Die abgelegte Datei konnte nicht kopiert werden: { $error }
act-drop-copy-failed-log = Das Kopieren der abgelegten Datei ist fehlgeschlagen: { $error }
act-drop-stage-partial =
    { $count ->
        [one] 1 abgelegte Datei wurde nicht zugestellt
       *[other] { $count } abgelegte Dateien wurden nicht zugestellt
    }
act-bridge-port-invalid-log = Die Brücke zum Gast wurde nicht gestartet: Der Port der Brücke ist ungültig
act-bridge-port-agent-stale = Gast-Agent verwendet weiterhin Port { $old }, bis die Gast-Tools neu installiert werden
act-bridge-started-log = Der Brückendienst für den Gast wurde im Prozess des Programms gestartet
act-files-copied =
    { $count ->
        [one] 1 Datei nach ReimsShare/incoming kopiert
       *[other] { $count } Dateien nach ReimsShare/incoming kopiert
    }
act-drop-gone = { $path } existiert nicht mehr
act-drop-create-folder = Eingangsordner kann nicht erstellt werden: { $error }
act-drop-read = { $path } kann nicht gelesen werden: { $error }
act-drop-create = { $path } kann nicht erstellt werden: { $error }
act-drop-list = { $path } kann nicht aufgelistet werden: { $error }
act-drop-list-folder = Abgelegter Ordner kann nicht aufgelistet werden: { $error }
act-drop-copy = { $path } kann nicht kopiert werden: { $error }
act-frontmost-vm-off = Starten Sie zuerst die VM — die Dateien gehen an den laufenden Gast.
act-frontmost-agent-off = Der Gast-Agent ist noch nicht verbunden — führen Sie die einmalige Einrichtung unter Gast-Tools aus.
act-frontmost-clipboard-off = Die Datei-Synchronisation der Zwischenablage ist für diese VM deaktiviert — aktivieren Sie zuerst Dateien in der Zwischenablagen-Richtlinie.
act-frontmost-no-files = Noch keine Dateien im Eingangsordner — legen Sie Dateien dort ab oder nutzen Sie die Dateiauswahl.
act-frontmost-sending = Dateien werden in die Zwischenablage des Gastes gesendet…
act-frontmost-sent =
    { $count ->
        [one] 1 Datei in die Zwischenablage des Gastes gesendet
       *[other] { $count } Dateien in die Zwischenablage des Gastes gesendet
    }
act-frontmost-clip-write-failed = Die Dateien konnten nicht in die Zwischenablage dieses PCs gelegt werden: { $error }
act-frontmost-paste-failed = Cmd+V konnte im Gast nicht gedrückt werden: { $error }
act-frontmost-paste-timeout = Die Dateien haben die Zwischenablage des Gastes nie erreicht — prüfen Sie die Zwischenablagen-Synchronisation und fügen Sie dann selbst mit Cmd+V im Gast ein.
act-frontmost-not-syncable = Keine dieser Dateien passt in die Größenlimits der Gast-Zwischenablage — senden Sie stattdessen kleinere Dateien.
act-frontmost-pick-unavailable = Auf diesem System ist keine Dateiauswahl verfügbar — kopieren Sie die Dateien stattdessen in den Eingangsordner.

# --- Actions: self-update ---

act-update-dismissed-log = Aktualisierung v{ $version } verworfen; bleibt still
act-update-available-log = Aktualisierung verfügbar: v{ $version }
act-update-check-none-log = Prüfung auf Aktualisierungen: keine neuere Version für dieses System
act-update-check-failed-log = Die Prüfung auf Aktualisierungen ist fehlgeschlagen: { $error }
act-downloading-update-log = Aktualisierung v{ $version } wird heruntergeladen
act-update-downloaded-log = Aktualisierung v{ $version } heruntergeladen und verifiziert: { $path }
act-update-no-candidate = Das Herunterladen der Aktualisierung hatte keinen Kandidaten
act-update-downloaded-status = Aktualisierung heruntergeladen und verifiziert.
act-update-cancelled-log = Das Herunterladen der Aktualisierung wurde abgebrochen
act-update-download-failed-log = Das Herunterladen der Aktualisierung ist fehlgeschlagen: { $error }
act-update-download-failed-status = Das Herunterladen der Aktualisierung ist fehlgeschlagen: { $error }
act-update-staged-log = Aktualisierung bereit ({ $script }); Neustart zur Installation
act-update-install-failed-status = Die Installation der Aktualisierung ist fehlgeschlagen: { $error }
act-update-install-failed-log = Die Installation der Aktualisierung ist fehlgeschlagen: { $error }
act-autoupdate-on = Automatische Prüfungen auf Aktualisierungen sind aktiviert.
act-autoupdate-off = Automatische Prüfungen auf Aktualisierungen sind deaktiviert.
act-autoupdate-not-saved = Die Einstellung für die automatischen Aktualisierungsprüfungen wurde nicht gespeichert: { $error }
act-update-channel = Aktualisierungskanal des Launchers: { $channel }.
act-update-ready-discarded-log = bereite Aktualisierung v{ $version } nach dem Kanalwechsel verworfen
act-engine-update-available-log = Engine-Aktualisierung verfügbar: { $new } (aktuell: { $current })
act-engine-update-skipped-incompatible-log = Engine-Aktualisierung { $id } übersprungen: inkompatibel mit dieser Launcher-Version
act-engine-incompatible = Engine ist mit diesem Launcher inkompatibel: { $error }
act-engine-update-check-failed-log = Engine-Katalogprüfung fehlgeschlagen: { $error }
act-engine-autoupdate-not-saved = Das Engine-Aktualisierungsabonnement wurde nicht gespeichert: { $error }
act-engine-channel-subscribed = Engine-Aktualisierungen von { $channel } sind aktiviert.
act-engine-channel-unsubscribed = Engine-Aktualisierungen von { $channel } sind deaktiviert.

# --- Boot ---

boot-settings-recreated-failed = settings.toml konnte nicht neu erstellt werden: { $error }
boot-settings-invalid-backup = settings.toml war ungültig; eine Sicherungskopie wurde unter { $path } gespeichert
boot-folder-unavailable = tragbarer Ordner nicht verfügbar: { $error }
boot-settings-not-written = settings.toml konnte nicht geschrieben werden: { $error }
act-boot-started-log = Reims Studio wurde mit { $backend } gestartet
act-boot-channel-log = Engine-Kanal: { $channel }
act-boot-settings-present-log = Die Standarddatei settings.toml ist vorhanden
act-boot-catalog-count-log =
    { $count ->
        [one] 1 Engine-Version lokal verfügbar
       *[other] { $count } Engine-Versionen lokal verfügbar
    }
act-boot-catalog-unavailable-log = lokaler Katalog nicht verfügbar: { $error }
act-boot-catalog-loaded = Lokaler Engine-Katalog geladen.
act-boot-no-catalog = Noch kein lokaler Katalog. Wählen Sie eine Engine aus, um sie herunterzuladen.
act-boot-language-log = Sprache: { $tag } (System: { $system })
act-boot-pipe-unavailable-log = Einzelinstanz-Pipe nicht verfügbar: Übergabekanal nicht gebunden (Befehle werden weiterhin direkt ausgeführt)
act-boot-tray-watcher-absent-log = Kein System-Tray-Host gefunden (StatusNotifierWatcher fehlt): Das Tray-Symbol bleibt ausgeblendet, bis eines erscheint (z. B. die GNOME-Erweiterung AppIndicator). Das Schließen des Fensters minimiert dann in die Taskleiste statt in den Infobereich.
act-boot-tray-unverified-log = System-Tray-Host konnte beim Start nicht überprüft werden; wird im Hintergrund erneut versucht.
act-boot-tray-ready-log = Der System-Tray-Host ist erschienen; das Tray-Symbol ist jetzt verfügbar.

# --- Progress detail ---

act-progress-downloaded = { $done } heruntergeladen
act-progress-line = { $pct }% · { $done } / { $total }

# --- Installer worker errors ---

inst-no-engine = keine Engine für den Installer gewählt
inst-cannot-run-util = reims-util kann nicht ausgeführt werden: { $error }
inst-cannot-read-progress = reims-util-Fortschritt kann nicht gelesen werden
inst-cannot-read-output = reims-util-Ausgabe kann nicht gelesen werden: { $error }
inst-cannot-wait = auf reims-util kann nicht gewartet werden: { $error }
inst-exited = reims-util endete mit { $status }
inst-no-image = reims-util hat kein Installer-Abbild erzeugt
inst-no-binary = Das Engine-Paket enthält die ausführbare Datei reims-util nicht
inst-image-not-found = Das Installer-Abbild wurde nicht gefunden: { $path }
inst-convert-cannot = Der Installer kann nicht umgewandelt werden: { $error }
inst-convert-failed = Die Umwandlung des Installers ist fehlgeschlagen: { $error }
act-vm-start-task-failed = Die Aufgabe zum Starten der VM ist fehlgeschlagen: { $error }
vm-invalid-ram = ungültiger RAM: { $error }
vm-invalid-disk-size = ungültige Plattengröße: { $error }
vm-invalid-vcpus = ungültige vCPU-Anzahl: { $error }
vm-resolution-format = Die Auflösung muss im Format BREITE×HÖHE angegeben werden
vm-invalid-width = ungültige Breite
vm-invalid-height = ungültige Höhe
vm-no-engine-selected = Keine installierte Engine ist gewählt

# --- Sync worker errors (vm/disk/snapshot/bridge) ---

disk-only-qcow2 = nur qcow2-Platten können komprimiert werden (gefundenes Format: { $format })
disk-unknown-format = unbekanntes Format
disk-overlay = Eine mit einem Basisabbild verknüpfte Platte kann nicht komprimiert werden; komprimieren Sie die Basis-VM
disk-snapshots-first =
    { $count ->
        [one] Löschen Sie zuerst die Momentaufnahme; die Komprimierung würde sie verwerfen
       *[other] Löschen Sie zuerst die { $count } Momentaufnahmen; die Komprimierung würde sie verwerfen
    }
disk-space = nicht genug freier Platz zum sicheren Komprimieren: etwa { $need } freier Platz erforderlich, nur { $free } verfügbar
disk-img-run = qemu-img kann nicht ausgeführt werden: { $error }
disk-img-info = qemu-img info ist fehlgeschlagen: { $error }
disk-convert-run = qemu-img convert kann nicht ausgeführt werden: { $error }
disk-convert-no-pipe = qemu-img convert lieferte keinen Ausgabekanal
disk-convert-output = Das Lesen der Ausgabe von qemu-img convert ist fehlgeschlagen: { $error }
disk-convert-wait = qemu-img convert ist fehlgeschlagen: { $error }
disk-convert-failed = qemu-img convert (Komprimierung) ist fehlgeschlagen: { $detail }
disk-check-run = qemu-img check kann nicht ausgeführt werden: { $error }
disk-check-failed = die komprimierte Abbildung hat ihre Integritätsprüfung nicht bestanden: { $detail }
disk-aside = die Originalplatte kann nicht beiseitegelegt werden: { $error }
disk-install = die komprimierte Platte kann nicht installiert werden: { $error }
disk-resize-only-qcow2 = nur qcow2-Platten können vergrößert werden (gefundenes Format: { $format })
disk-resize-overlay = Eine mit einem Basisabbild verknüpfte Platte kann nicht vergrößert werden; vergrößern Sie die Platte der Basis-VM
disk-resize-shrink = die neue Größe { $new } muss größer sein als die aktuelle Größe { $current }
disk-resize-too-large = die neue Größe überschreitet das Maximum von 16 TiB
disk-resize-invalid = ungültige Plattengröße „{ $value }“: erwartet z. B. 256G oder +64G
disk-resize-zero = die Plattengröße wird als null angegeben; Vergrößern nicht möglich
disk-resize-run = qemu-img resize kann nicht ausgeführt werden: { $error }
disk-resize-failed = qemu-img resize ist fehlgeschlagen: { $detail }
disk-resize-verify = Größe der vergrößerten Platte stimmt nicht überein: erwartet { $expected }, gefunden { $actual }
disk-import-format = nur vmdk-, raw- oder qcow2-Festplatten können importiert werden (gefunden: { $format })
disk-import-raw-device = ein Raw-Gerät kann nicht importiert werden; geben Sie stattdessen eine Abbilddatei an
disk-import-backing = eine verknüpfte Overlay-Festplatte kann nicht importiert werden; importieren Sie die Basis-Festplatte
disk-import-snapshots = löschen Sie die internen Momentaufnahmen der Festplatte vor dem Import; der Import kopiert nur den aktuellen Zustand
disk-import-source-is-destination = das ist die eigene Festplatte dieser VM (oder eine Datei in ihrem Ordner); wählen Sie ein Abbild anderswo
disk-import-donor-running = diese Festplatte gehört zu einer laufenden VM; stoppen Sie sie zuerst oder wählen Sie eine andere Festplatte
disk-import-destination-exists = die VM hat bereits eine disk.qcow2; der Import würde sie überschreiben
disk-import-missing = Quellfestplatte nicht gefunden: { $path }
disk-import-convert-failed = Festplattenimport fehlgeschlagen: { $detail }
disk-import-check-failed = importierte Festplatte hat ihre Integritätsprüfung nicht bestanden: { $detail }
disk-import-verify = Größenabweichung der importierten Festplatte: erwartet { $expected }, gefunden { $actual }
disk-import-install = importierte Festplatte konnte nicht installiert werden: { $error }
disk-import-cancelled = Festplattenimport abgebrochen
img-no-binary = Das Engine-Paket enthält die ausführbare Datei qemu-img nicht
img-no-disk = Die VM besitzt keine Datei disk.qcow2
vm-start-incoming = Der Start der eingehenden VM ist fehlgeschlagen: { $error }
vm-restore-args = Das Wiederherstellen der Startargumente der VM ist fehlgeschlagen: { $error }
vm-kexts-list = Die Kexts des Gasts können nicht aufgelistet werden: { $error }
vm-util-opencore-failed = reims-util opencore ist fehlgeschlagen: { $detail }
vm-firmware-missing = Dem Engine-Paket fehlt firmware/{ $name }
vm-disk-create-run = Die Systemplatte kann nicht erstellt werden: { $error }
vm-disk-create-failed = Die Systemplatte konnte nicht erstellt werden: { $detail }
clip-write-failed = Das Schreiben in die Zwischenablage über die Brücke ist fehlgeschlagen: { $error }
clip-read-failed = Das Lesen der Zwischenablage über die Brücke ist fehlgeschlagen: { $error }
clip-body-failed = Der Inhalt der über die Brücke übertragenen Zwischenablage konnte nicht gelesen werden: { $error }
clip-network-read-failed = Das Lesen über das Brückennetzwerk ist fehlgeschlagen: { $error }
clip-network-body-failed = Der über das Brückennetzwerk übertragene Inhalt konnte nicht gelesen werden: { $error }
snap-op-failed = qemu-img snapshot { $flag } ist fehlgeschlagen: { $detail }
# VM settings fields: clipboard limits, shared folders, target
# display, verbose boot, MAC address and USB passthrough.
settings-clipboard-limit-text = Maximale Textgröße (MiB)
settings-clipboard-limit-image = Maximale Bildgröße (MiB)
settings-clipboard-limit-files = Maximale Größe für Dateien (MiB)
settings-clipboard-limits-save = Größenlimits speichern
settings-clipboard-limits-max = Die Limits werden beim Speichern gegen die Bereiche der gespeicherten Richtlinie geprüft (Text bis { $text } MiB, Bilder bis { $image } MiB, Dateien bis { $files } MiB) und gelten sofort.
vm-invalid-clipboard-limit = ungültiges Größenlimit der Zwischenablage: { $error }
vm-invalid-clipboard-limit-overflow = Das Größenlimit der Zwischenablage ist zu groß
settings-shared-id = Ordner-ID
settings-shared-path = Pfad innerhalb des tragbaren Ordners
settings-shared-writable = Für den Gast beschreibbar
settings-shared-add = Ordner hinzufügen
settings-shared-note = Pfade sind relativ zum tragbaren Ordner und müssen darin bleiben. Änderungen gelten ab dem nächsten Start.
act-vm-shared-saved = Freigegebene Ordner gespeichert — sie gelten ab dem nächsten Start.
act-vm-shared-saved-log = Freigegebene Ordner in vm.toml gespeichert.
act-vm-shared-not-saved = Freigegebene Ordner konnten nicht gespeichert werden: { $error }
settings-display-target = Zielanzeige (optional)
settings-display-target-placeholder = Primäranzeige
settings-display-target-save = Zielanzeige speichern
settings-display-target-note = Leer folgt der Primäranzeige; wird mit der automatischen Auflösung ab dem nächsten Start verwendet.
settings-vm-verbose = Ausführlicher Boot
settings-vm-verbose-note = Fügt -v zum Gast-Boot hinzu, sodass frühe Boot-Meldungen sichtbar sind. Gilt ab dem nächsten Start.
act-vm-verbose-saved = Einstellung für ausführlichen Boot gespeichert — sie gilt ab dem nächsten Start.
act-vm-verbose-saved-log = Einstellung für ausführlichen Boot in vm.toml gespeichert.
act-vm-verbose-not-saved = Die Einstellung für ausführlichen Boot konnte nicht gespeichert werden: { $error }
settings-vm-mac = MAC-Adresse
settings-vm-mac-note = Sechs hexadezimale Bytepaare, zum Beispiel 52:54:00:11:22:33. Gilt ab dem nächsten Start.
settings-vm-save-mac = MAC-Adresse speichern
act-vm-mac-saved = MAC-Adresse gespeichert — sie gilt ab dem nächsten Start.
act-vm-mac-saved-log = MAC-Adresse in vm.toml gespeichert.
act-vm-mac-not-saved = Die MAC-Adresse konnte nicht gespeichert werden: { $error }
settings-vm-usb-title = USB-Geräte (Durchreichung)
settings-vm-usb-none = Es werden keine USB-Geräte durchgereicht.
settings-vm-usb-device = USB-Gerät (VID:PID)
settings-vm-usb-add = Gerät hinzufügen
settings-vm-usb-note = Hersteller- und Produkt-IDs mit je vier Hexadezimalziffern, zum Beispiel 1234:5678. Gilt ab dem nächsten Start. Unter Linux braucht QEMU eine udev-Regel, um das Gerät ohne Root zu öffnen; unter Windows installieren Sie UsbDk oder binden Sie das Gerät an WinUSB (zum Beispiel mit Zadig), sonst kann QEMU es nicht öffnen.
act-vm-usb-saved = USB-Geräte gespeichert — sie gelten ab dem nächsten Start.
act-vm-usb-saved-log = USB-Geräte in vm.toml gespeichert.
act-vm-usb-not-saved = USB-Geräte konnten nicht gespeichert werden: { $error }
cfg-disk-extended-l2 = Erweiterte L2-Einträge
cfg-disk-extended-l2-tip = Schnellerer Zugriff bei großen Platten; gilt beim Erstellen oder Komprimieren der Systemplatte.
dash-snap-extended-l2 = Erweiterte L2 beim Komprimieren aktivieren
dash-snap-extended-l2-note = Schreibt die Platte beim Komprimieren mit erweiterten L2-Einträgen neu.
dash-raw-hint = Diese VM startet von einer rohen Host-Disk: Momentaufnahmen, Komprimierung und Größenänderung sind nicht verfügbar.
settings-vm-disk-cache = Disk-Cache
cfg-disk-cache-default = Standard
cfg-disk-cache-writeback = Writeback
cfg-disk-cache-none = Keiner
cfg-disk-cache-unsafe = Unsicher
cfg-disk-cache-note = Cache-Modus der Systemplatte. Unsicher überspringt Host-Flushes und kann das Gast-Dateisystem bei Stromausfall beschädigen; es braucht eine Bestätigung. Cache-Modi können eine unterstützende Engine erfordern.
settings-vm-disk-cache-windows = Unter Windows funktioniert mit den aktuellen Engines nur Standard — die anderen Cache-Modi benötigen eine Engine mit win32-native-aio-Unterstützung.
act-vm-disk-cache-saved = Disk-Cache gespeichert — gilt ab dem nächsten Start.
act-vm-disk-cache-saved-log = Disk-Cache in vm.toml gespeichert.
act-vm-disk-cache-not-saved = Disk-Cache konnte nicht gespeichert werden: { $error }
act-vm-disk-cache-unsafe-warn = Unsicherer Disk-Cache braucht eine Bestätigung: Host-Abstürze können das Gast-Dateisystem beschädigen.
dash-disk-cache-unsafe-title = Unsicheren Disk-Cache verwenden?
dash-disk-cache-unsafe-desc = Unsicheres Caching überspringt jeden Host-Flush. Bei Stromausfall kann das Gast-Dateisystem beschädigt werden. Nur verwenden, wenn Sie dieses Risiko akzeptieren.
dash-disk-cache-unsafe-action = Unsicheren Cache verwenden
cfg-raw-disk-toggle = Rohe Disk durchreichen
cfg-raw-disk-tip = Diese VM von einer ganzen Host-Disk oder einer nicht eingehängten Partition (z. B. einem Boot-Camp-APFS-Volume) starten statt ein Image zu importieren. Die Host-Disk wird unverändert verwendet.
cfg-raw-disk-path = Gerätepfad
cfg-raw-disk-path-placeholder = <path>/to/device
cfg-raw-disk-probe = Rohe Disks suchen
cfg-raw-disk-select = Verfügbare rohe Disks
cfg-raw-disk-note = System- und tragbare Disks, eingehängte Volumes und EFI/MSR/WinRE-Partitionen werden nie angeboten. Der Gerätepfad kann auch manuell eingegeben werden.
act-raw-disks-found = { $count } Kandidat(en) für rohe Disks gefunden.
act-raw-disks-probe-failed = Suche nach rohen Disks fehlgeschlagen: { $error }
act-raw-disks-probe-failed-log = Suche nach rohen Disks fehlgeschlagen: { $error }
disk-raw-unsupported = Rohe Host-Disks haben kein qcow2-Image: Momentaufnahmen, Komprimierung und Größenänderung gelten nicht.
act-compacted-l2-log = Erweiterte L2-Einträge sind auf der komprimierten Platte aktiviert.

# --- Automatische Installation (nur Recovery) ---
cfg-autoinstall = macOS in Recovery automatisch installieren
cfg-autoinstall-tip = Reims Studio startet Recovery, löscht die Disk und startet die Installation aus dem Offline-Terminal. Danach übernehmen Sie im Setup-Assistenten.
cfg-autoinstall-sla = Ich bestätige die Lizenzbedingungen von Apple für die automatische Installation
cfg-autoinstall-sla-tip = Erforderlich: Die automatische Installation akzeptiert die Lizenzbedingungen von Apple in Ihrem Namen, um den Installer zu starten.
cfg-autoinstall-lang = Gastsprache (Recovery)
cfg-autoinstall-lang-tip = Sprach-Tag in Recovery (Standard en-US). Die Eingabe in den Gast nutzt immer das US-Tastaturlayout, daher kann ein nicht-englisches Installationsskript Tippfehler erzeugen.
cfg-provision = Gastkonto offline erstellen
cfg-provision-tip = Reims Studio erzeugt ein Bereitstellungsimage für einen Start, das während der Installation das Gastkonto erstellt und es danach löscht. Das Passwort wird nie gespeichert.
cfg-provision-note = Das Konto wird vor dem Setup-Assistenten offline erstellt; Name und Passwort wählen Sie hier.
cfg-provision-full-name = Vollständiger Name
cfg-provision-full-name-placeholder = z. B. Alex Smith
cfg-provision-account = Kontoname
cfg-provision-account-placeholder = z. B. alex (Kleinbuchstaben)
cfg-provision-password = Passwort
cfg-provision-password-placeholder = Gastpasswort (mindestens 4 Zeichen)
cfg-provision-appearance = Erscheinungsbild
cfg-provision-appearance-auto = Automatisch
cfg-provision-appearance-light = Hell
cfg-provision-appearance-dark = Dunkel
cfg-provision-appearance-tip = Das Erscheinungsbild, das das Bereitstellungsskript bei der Kontoerstellung anwendet.
cfg-provision-sla = Ich bestätige die Lizenzbedingungen von Apple für die Offline-Kontoerstellung
cfg-provision-sla-tip = Erforderlich: Die Offline-Bereitstellung erstellt das Konto zu den hier akzeptierten Lizenzbedingungen von Apple.
dash-autoinstall-eyebrow = Automatische Installation
dash-autoinstall-title = Automatische Installation (Recovery)
dash-autoinstall-not-configured = Die automatische Installation ist für diese VM nicht aktiviert. Schalten Sie sie oben (oder im Setup-Assistenten) ein und akzeptieren Sie die Lizenzbedingungen.
dash-autoinstall-not-started = Noch nicht gestartet.
dash-autoinstall-stage-label = Phase
dash-autoinstall-updated-label = Aktualisiert
dash-autoinstall-pause-reason = Pausiert: { $reason }
dash-autoinstall-start = Installation starten
dash-autoinstall-pause = Pausieren
dash-autoinstall-resume = Fortsetzen
dash-autoinstall-stop = Stoppen
dash-autoinstall-status-idle = Inaktiv
dash-autoinstall-status-running = Läuft
dash-autoinstall-status-paused = Pausiert
dash-autoinstall-status-completed = Abgeschlossen
dash-autoinstall-status-failed = Fehlgeschlagen
dash-autoinstall-status-stopped = Gestoppt
act-autoinstall-started = Automatische Installation gestartet.
act-autoinstall-started-log = Worker für die automatische Installation für { $name } gestartet.
act-autoinstall-paused = Automatische Installation pausiert.
act-autoinstall-resumed = Automatische Installation fortgesetzt.
act-autoinstall-stopped = Stopp der automatischen Installation angefordert.
act-autoinstall-no-config = Die automatische Installation ist für diese VM nicht aktiviert.
act-autoinstall-sla-required = Akzeptieren Sie zuerst die Lizenzbedingungen von Apple für die automatische Installation.
act-autoinstall-vm-stopped = Starten Sie zuerst die VM: Die automatische Installation steuert den laufenden Gast.
act-autoinstall-no-worker = Kein Worker für die automatische Installation läuft.
act-autoinstall-saved = Einstellungen für die automatische Installation gespeichert.
act-autoinstall-saved-log = Einstellungen für die automatische Installation gespeichert.
act-autoinstall-not-saved = Einstellungen für die automatische Installation wurden nicht gespeichert: { $error }
act-autoinstall-already-running = Die automatische Installation läuft bereits.
act-autoinstall-no-engine = Für die automatische Installation ist keine Engine ausgewählt.
act-autoinstall-suspended = Setzen Sie die pausierte VM fort oder verwerfen Sie sie vor der automatischen Installation.
finding-data-paths-stale-warning = Einige Registrierungsdateien verweisen noch auf den vorherigen Datenordner ({ $count } Datei(en) betroffen). Ein Neustart der App repariert sie automatisch, oder führen Sie aus: reims-studio --cli data migrate --repair-only
finding-data-migrate-incomplete-warning = Dieser Datenordner trägt die Markierung einer unvollständigen Migration. Eine Migration in diesen Ordner wurde nicht abgeschlossen; setzen Sie sie fort oder entfernen Sie den Ordner.
act-guest-window-fullscreen-unsupported = Vollbild wird in dieser Sitzung nicht unterstützt (z. B. bietet eine native Wayland-Sitzung kein Fenster für Vollbild)
act-guest-window-borderless-unsupported = Der randlose Modus konnte in dieser Sitzung nicht angewendet werden (die Plattform hat das Neugestalten des Gastfensters verweigert)
act-boot-data-repaired-log = Datenordnerpfade beim Start repariert: { $count } Datei(en) aktualisiert.
act-boot-data-repair-failed-log = Die Reparatur der Datenordnerpfade wurde übersprungen: { $error }
act-boot-migration-incomplete-log = Dieser Ordner trägt die Markierung einer unvollständigen Migration; eine Migration hierher wurde nicht abgeschlossen. Der Ordner wird weiterhin als Datenordner verwendet.
set-data-eyebrow = Datenordner
set-data-title = Speicherort des Datenordners
set-data-meta = Tragbarer Basisordner
set-data-current = Aktueller Ordner: { $path }
set-data-vms = VM-Ordner in diesem Datenordner: { $count }
set-data-note = Beim Verschieben wird der gesamte tragbare Ordner (Engines, VMs, Caches und Einstellungen) an den neuen Ort kopiert und die dort gespeicherten absoluten Pfade repariert. Aus dem aktuellen Ordner wird nichts gelöscht, außer Sie fordern es unten an.
set-data-dest-label = Neuer Ordner
set-data-dest-placeholder = Pfad zum neuen Datenordner
set-data-browse = Durchsuchen…
set-data-move = Datenordner verschieben…
set-data-running = Verschieben… { $done } von { $total } kopiert.
set-data-cancel = Verschieben abbrechen
set-data-delete-old = Daten des alten Ordners nach erfolgreichem Verschieben löschen
set-data-delete-old-note = Standardmäßig aus. Wenn aktiviert, behält der aktuelle Ordner nur die ausführbare Datei; seine Daten werden nach erfolgreicher Prüfung des Umzugs entfernt. Dieser Launcher-Build kann die laufende ausführbare Datei nicht selbst löschen.
set-data-delete-old-confirm = Daten des alten Ordners nach dem Verschieben löschen? Die Kopie im neuen Ordner wird zuerst geprüft; die VMs und Einstellungen dieses Ordners werden entfernt.
set-data-delete-old-yes = Alte Daten löschen
set-data-delete-old-no = Alte Daten behalten
set-data-done = Verschieben abgeschlossen. Schließen Sie Reims Studio und starten Sie es aus dem neuen Ordner ({ $path }), um dort fortzufahren.
set-data-done-cleaned = Die Daten des alten Ordners wurden entfernt.
set-data-done-warnings = Warnungen während des Verschiebens: { $count }. Siehe das Protokoll.
act-data-migrate-no-dest = Wählen Sie zuerst einen Zielordner.
act-data-migrate-vm-running = Stoppen Sie die laufende VM, bevor Sie den Datenordner verschieben.
act-data-migrate-started-log = Migration des Datenordners gestartet: { $src } → { $dst }
act-data-migrate-done-log = Migration des Datenordners abgeschlossen: { $files } Datei(en), { $bytes } Byte(s) nach { $dst } kopiert.
act-data-migrate-failed = Verschieben des Datenordners fehlgeschlagen: { $error }
act-data-migrate-failed-log = Migration des Datenordners fehlgeschlagen: { $error }
act-data-migrate-cancelled = Verschieben des Datenordners abgebrochen. Das Ziel behält seine Markierung für unvollständige Migration und kann fortgesetzt werden.
act-data-migrate-cancelled-log = Migration des Datenordners abgebrochen.
act-data-migrate-cancelling = Verschieben des Datenordners wird abgebrochen…
# Guest tools switch (per VM)
cfg-guest-tools = Gastwerkzeuge
cfg-guest-tools-tip = Installiert den Zwischenablage-Agenten und die Hilfsprogramme im Gast und hält sie aktuell. Ausschalten stoppt die Automatik; bereits installierte Dateien bleiben.
settings-vm-guest-tools = Gastwerkzeuge
settings-vm-guest-tools-note = Standardmäßig an. Aus liefert keine Werkzeuge und Updates mehr; im Gast wird nichts deinstalliert. Gilt ab dem nächsten Start.
act-vm-guest-tools-saved = Gastwerkzeug-Einstellung gespeichert - sie gilt ab dem nächsten Start.
act-vm-guest-tools-saved-log = Gastwerkzeug-Einstellung in vm.toml gespeichert.
act-vm-guest-tools-not-saved = Gastwerkzeug-Einstellung wurde nicht gespeichert: { $error }
dash-guest-tools-off = Gastwerkzeuge aus
dash-guest-tools-off-hint = Für diese VM werden keine Werkzeuge oder Updates geliefert. Der bereits installierte Agent läuft weiter; schalten Sie die Gastwerkzeuge wieder ein, um ihn zu verwalten.
act-guest-agent-reinstall-disabled = Gastwerkzeuge sind für diese VM aus; schalten Sie sie vor einer Neuinstallation des Agenten ein.
act-bridge-folder-tools-overlap-log = Der freigegebene Ordner { $id } überschneidet sich mit dem guest-tools-Verzeichnis und wurde nicht eingebunden: der Gast darf die Werkzeuge, die er ausführt, niemals ersetzen können.

act-stream-failed = Stream-Sitzung fehlgeschlagen: { $error }
act-stream-waiting-login = Warten auf die macOS-Anmeldung: zu Mac mode wechseln und anmelden
act-stream-suspend-refused = Suspendieren ist nicht verfügbar, solange die Stream-Sitzung aktiv ist. VM zuerst stoppen.
# --- Host integration ---

set-host-integration-eyebrow = Systemintegration
set-host-integration-title = Änderungen am System
set-host-integration-meta = Änderungen außerhalb des portablen Ordners
set-host-integration-note = Von Reims Studio vorgenommene Änderungen am System (Autostart, Berechtigungen und Ähnliches) werden in host-mutations.json aufgezeichnet, damit die Bereinigung nur entfernt, was dieser Launcher angelegt hat.
set-host-integration-refresh = Aktualisieren
set-host-integration-loading = Aufgezeichnete Systemintegration wird geprüft…
set-host-integration-empty = Keine Systemintegration aufgezeichnet.
set-host-integration-summary = Entfernbar: { $removable }; übersprungen: { $skipped }.
set-host-integration-cleanup-action = Systemintegration bereinigen
set-host-integration-running = Systemintegration wird bereinigt…
set-host-integration-confirm-note = Die unten aufgeführten aufgezeichneten Änderungen am System entfernen? Nur Einträge im Besitz des Manifests werden entfernt; dies kann nicht rückgängig gemacht werden. Beende laufende VMs vor der Bereinigung.
set-host-integration-confirm-cancel = Abbrechen
set-host-integration-confirm-apply = Aufgezeichnete Änderungen entfernen
set-host-integration-report = Bereinigung abgeschlossen: entfernt { $removed }, bereits fehlend { $already_absent }, übersprungen { $skipped }, fehlgeschlagen { $failed }.
set-host-integration-report-failed = Einige Einträge konnten nicht entfernt werden. Details stehen im Protokoll.
set-host-integration-status-applied = Angewendet
set-host-integration-status-present = Vorhanden
set-host-integration-status-missing = Fehlend
set-host-integration-status-stale = Veraltet
set-host-integration-status-failed = Fehlgeschlagen
set-host-integration-error = Prüfung der Systemintegration fehlgeschlagen: { $error }
act-host-integration-load-failed = Systemintegration konnte nicht geladen werden: { $error }
act-host-integration-load-failed-log = Laden der Systemintegration fehlgeschlagen: { $error }
act-host-integration-clean-failed = Bereinigung der Systemintegration fehlgeschlagen: { $error }
act-host-integration-clean-failed-log = Bereinigung der Systemintegration fehlgeschlagen: { $error }
act-host-integration-nothing = Es gibt nichts zu bereinigen.
act-host-integration-cleaned = Systemintegration bereinigt: entfernt { $removed }, übersprungen { $skipped }, bereits fehlend { $already_absent }.
act-host-integration-cleaned-with-failures = Bereinigung der Systemintegration mit Fehlern abgeschlossen: entfernt { $removed }, übersprungen { $skipped }, fehlgeschlagen { $failed }.
act-host-integration-cleaned-log = Systemintegration bereinigt: entfernt { $removed }, übersprungen { $skipped }, bereits fehlend { $already_absent }
# --- Apps page and Stream views ---
page-apps = Apps
apps-title = App-Bibliothek
apps-subtitle = Installiere und öffne Apps in dieser virtuellen Maschine.
apps-refresh = Aktualisieren
apps-refresh-tooltip = App-Liste aus dem Gast neu laden
apps-install = Installieren…
apps-install-tooltip = Ein .dmg, .pkg oder .app-Paket im Gast installieren
apps-install-title = App installieren
apps-install-busy = Eine andere App-Aufgabe läuft. Versuche es erneut, wenn sie fertig ist.
apps-install-not-connected = { $file } wurde ausgewählt, aber die App-Installation im Gast ist noch nicht verbunden. Es wurde nichts an die VM gesendet.
apps-refresh-not-connected = Das Neuladen der Apps aus dem Gast ist noch nicht verbunden.
apps-refresh-failed = Apps konnten nicht aktualisiert werden: { $error }
apps-actions-not-connected = Öffnen und Verwalten von Apps ist verfügbar, sobald der Gast-App-Dienst verbunden ist.
apps-count =
    { $count ->
        [one] { $count } App
       *[other] { $count } Apps
    }
apps-search-placeholder = Apps suchen
apps-search-empty = Keine Apps entsprechen „{ $query }“.
apps-search-clear = Suche löschen
apps-empty-title = Keine Apps gefunden
apps-empty-body = In /Applications oder ~/Applications wurden keine Apps gefunden. Installiere eine App mit Installieren… oder prüfe, ob die Gasttools aktuell sind.
apps-loading = Apps werden aus dem Gast geladen…
apps-badge-running = Läuft
apps-badge-installing = Wird installiert…
apps-badge-failed = Fehlgeschlagen
apps-action-open = Öffnen
apps-action-show = Anzeigen
apps-action-uninstall = Deinstallieren…
apps-tile-window-count =
    { $count ->
        [one] { $count } Fenster
       *[other] { $count } Fenster
    }
apps-tile-installing-name = { $name } wird installiert…
apps-tile-removing-name = { $name } wird entfernt…
apps-error-inline = { $error }
apps-dismiss-error = Schließen
apps-view-label = Ansicht
apps-view-window-tooltip = Das klassische Engine-Fenster für die macOS-Anzeige verwenden
apps-view-app-windows-tooltip = Jedes Gast-App-Fenster erscheint als eigenes Host-Fenster
apps-view-mac-mode-tooltip = Den gesamten macOS-Schreibtisch in einem Fenster anzeigen
apps-gate-no-capability-title = Diese Engine unterstützt keine App-Fenster
apps-gate-no-capability-body = Das installierte Engine-Paket bewirbt die Funktion window-stream nicht. Installiere eine neuere Engine, um App windows zu nutzen.
apps-gate-open-engine = Engines öffnen
apps-gate-start-stream-title = In Stream starten
apps-gate-start-stream-body = Diese VM nutzt das Profil Window. Ein Start in Stream macht App windows verfügbar und merkt sich Stream als bevorzugte Ansicht.
apps-gate-start-stream = In Stream starten
apps-gate-needs-stream-title = App windows benötigt das Anzeigeprofil Stream
apps-gate-needs-stream-body = Diese VM läuft im Profil Window. Der Wechsel zu Stream startet die virtuelle Maschine neu.
apps-gate-switch-stream = Zu Stream wechseln…
apps-gate-vm-stopped-title = Die virtuelle Maschine läuft nicht
apps-gate-vm-stopped-body = Starte die VM in Stream, um Apps zu öffnen und zu verwalten.
apps-gate-session-title = App windows ist nicht verbunden
apps-gate-session-body = Diese virtuelle Maschine läuft ohne App-Fenster-Sitzung. Starte sie neu, um eine zu verbinden.
apps-gate-login-title = Warte auf macOS-Anmeldung
apps-gate-login-body = App windows benötigt einen angemeldeten macOS-Benutzer, und diese VM steht am Anmeldebildschirm. Wechsle in den Mac mode, um dich einmal anzumelden, oder richte die automatische Anmeldung ein.
apps-gate-login-auto-note = Die Bereitstellung aktiviert die automatische Anmeldung; für diese VM melde dich einmal im Mac mode an.
apps-gate-stream-failed-title = Der Anzeigestream ist nicht verbunden
apps-gate-stream-failed-body = Starte die virtuelle Maschine neu, um den Anzeigestream wieder zu starten.
apps-gate-agent-title = Der Gast-Agent meldet sich nicht
apps-gate-agent-body = Stelle sicher, dass die VM fertig gebootet hat, die Gasttools aktiv und der Gast-Agent aktuell sind. Drücke dann Aktualisieren.
apps-gate-paused-note = Die VM ist pausiert. Das Öffnen einer App oder Aktualisieren weckt sie.
apps-gate-mac-mode-note = Du bist im Mac mode. Wechsle zu App windows, um jede App als eigenes Host-Fenster zu sehen.
view-profile-label = Anzeigeprofil
view-profile-window = Window
view-profile-stream = Stream
view-preferred-label = Bevorzugte Ansicht beim Start
view-preferred-window = Window
view-preferred-app-windows = App windows
view-preferred-mac-mode = Mac mode
view-pref-saved = Bevorzugte Ansicht gespeichert
view-pref-saved-log = Bevorzugte Ansicht in vm.toml gespeichert: { $mode }
view-preferred-note-running = Gespeichert. Das neue Anzeigeprofil gilt beim nächsten Start der VM.
view-preferred-restart-now = Jetzt neu starten…
view-restart-required = Starte die VM neu, um das neue Anzeigeprofil anzuwenden.
view-switch-restart-title = Zum Wechseln des Anzeigeprofils neu starten?
view-switch-restart-body = Der Wechsel zwischen Window und Stream startet die virtuelle Maschine neu. Laufende Apps werden beendet. Datenträger und Dateien bleiben erhalten.
view-switch-restart-to-stream = In Stream neu starten
view-switch-restart-to-window = In Window neu starten
view-mode-switched-app-windows = Zu App windows gewechselt
view-mode-switched-mac-mode = Zu Mac mode gewechselt
stream-status-session = App-windows-Sitzung
stream-status-stopped = Gestoppt
stream-status-connecting = Verbinden…
stream-status-connected = Verbunden
stream-status-paused = Pausiert
stream-status-paused-idle = Pausiert (Leerlauf)
stream-status-waking = Aufwachen…
stream-status-hibernating = Wird hiberniert…
stream-status-hibernated = Hiberniert
stream-status-reconnecting = Verbinde neu…
stream-status-stale-windows = Fensterliste ist veraltet
stream-status-waiting-login = Warte auf macOS-Anmeldung
stream-status-failed = Anzeigestream fehlgeschlagen
stream-status-stopping = Wird gestoppt…
stream-status-fps = { $fps } fps
stream-status-windows =
    { $count ->
        [one] { $count } Fenster
       *[other] { $count } Fenster
    }
stream-step-starting = VM wird gestartet…
stream-step-connecting = Verbindung zum Anzeigestream…
stream-step-syncing = Warte auf das erste Bild…
stream-step-hibernating = VM-Speicher wird auf Datenträger gespeichert…
stream-step-resuming = VM-Speicher wird wiederhergestellt…
stream-step-waiting-login = Warte auf macOS-Anmeldung…
stream-status-manual-pause = Jetzt pausieren
stream-status-resume = Fortsetzen
stream-pause-tooltip = Pausiert den Gast per QMP stop; Eingabe weckt ihn
stream-retry = Erneut versuchen
stream-switch-mac-login = Zu Mac mode wechseln
stream-capability-supported = unterstützt
stream-capability-absent = nicht unterstützt
stream-notice-no-aqua-session = macOS steht am Anmeldebildschirm. App windows benötigt einen angemeldeten Benutzer; wechsle zu Mac mode zur Anmeldung oder aktiviere die automatische Anmeldung.
stream-notice-aqua-session-ready = Angemeldet; App-Fenster sind verfügbar
stream-notice-paused-idle = VM pausiert, nachdem sie ohne App-Fenster inaktiv war.
stream-notice-reconnecting = Anzeigestream getrennt; verbinde neu…
stream-notice-reconnected = Anzeigestream wieder verbunden
stream-notice-windows-stale = Der Gast sendet keine Fensterliste mehr.
stream-notice-windows-fresh = Die Fensterliste wird wieder aktualisiert.
stream-notice-hibernating = VM wird hiberniert…
stream-notice-hibernated = VM hiberniert
stream-notice-wake-by-input = Klicke in ein App-Fenster, um die VM zu wecken.
stream-notice-resumed = VM fortgesetzt
power-paused-idle-hint = Pausiert nach { $minutes } Min. ohne App-Fenster
stream-error-no-capability = Diese Engine kann das Profil Stream nicht ausführen (Funktion window-stream fehlt).
stream-error-vnc-auth = Der Anzeigestream konnte sich nicht bei der VM authentifizieren.
stream-error-vnc-protocol = Das Protokoll des Anzeigestreams ist fehlgeschlagen.
stream-error-vnc-connect = Verbindung zum Anzeigestream der VM fehlgeschlagen.
stream-error-qmp = Die Monitorverbindung zur VM ist fehlgeschlagen.
stream-error-engine-start = Die VM konnte nicht im Stream-Modus gestartet werden.
stream-error-timeout = Der Anzeigestream war nicht rechtzeitig bereit.
stream-error-notice = App-Fensterstream: { $error }
set-stream-eyebrow = Anzeige
set-stream-title = App windows
set-stream-no-vm = Erstelle eine virtuelle Maschine, um ihre App-Fenster-Einstellungen zu bearbeiten.
set-stream-headless-res = Maximale Headless-Auflösung
set-stream-headless-res-note = Obergrenze für die macOS-Anzeige in Stream. Höhere Auflösungen verbrauchen mehr CPU und Speicher. Gilt ab dem nächsten Start.
set-stream-headless-res-option = { $width } × { $height }
set-stream-capability = Engine-Funktion window-stream: { $state }
act-stream-saved = App-Fenster-Einstellungen gespeichert
act-stream-saved-log = App-Fenster-Einstellungen in vm.toml gespeichert.
act-stream-save-failed = App-Fenster-Einstellungen wurden nicht gespeichert: { $error }
set-power-eyebrow = Leerlauf und Energie
set-power-title = Energie
set-power-idle-pause = Bei Leerlauf pausieren
set-power-idle-pause-note = Pausiert den Gast, wenn keine App-Fenster offen sind, keine Eingabe kommt und keine App-Aufgabe läuft. Gilt nur in der Ansicht App windows.
set-power-delay = Pausieren nach
set-power-delay-option = { $minutes } Min.
set-power-wake = Bei Eingabe aufwecken
set-power-wake-note = Klicken oder Tippen in einem App-Fenster setzt eine pausierte VM fort. Immer aktiv.
set-power-scope-note = Die Leerlaufpause gilt nur in der Ansicht App windows; Mac mode pausiert nie automatisch.
set-power-saved = Energieeinstellungen gespeichert
set-power-saved-log = Energieeinstellungen in vm.toml gespeichert.
set-power-save-failed = Energieeinstellungen wurden nicht gespeichert: { $error }
act-host-integration-cleaned-with-failures-log = Bereinigung der Systemintegration mit Fehlern abgeschlossen: entfernt { $removed }, übersprungen { $skipped }, fehlgeschlagen { $failed }
tray-state-attention = Aktion erforderlich
stream-launch-needs-stream-profile = Diese VM läuft im Profil Window. Stellen Sie sie auf Stream um, um Apps in Host-Fenstern zu öffnen.
stream-launch-app-failed = { $target } konnte nicht geöffnet werden: { $error }
stream-launch-app-not-found = App im Gast nicht gefunden: { $target }
stream-launch-app-not-wired = Das Öffnen von { $target } wird mit der App-Registry verbunden.
stream-launch-vm-not-found = Keine virtuelle Maschine namens { $vm } gefunden.
stream-launch-hibernated = { $vm } ist im Ruhezustand. Setzen Sie sie fort oder verwerfen Sie den gespeicherten Zustand in Reims Studio, bevor Sie Apps öffnen.
stream-launch-vm-start-failed = { $vm } konnte nicht in Stream gestartet werden: { $error }
stream-launch-timeout = Die virtuelle Maschine wurde nicht rechtzeitig für Apps bereit.
stream-launch-busy = Zu viele App-Starts in der Warteschlange. Versuchen Sie es gleich noch einmal.
stream-launch-invalid-target = Keine gültige App-Bundle-ID und kein gültiger .app-Pfad: { $target }
tray-notify-launch-failed-title = Reims Studio
tray-notify-launch-failed-body = { $error }
tray-notify-stream-profile-title = App-Fenster benötigen Stream
tray-notify-stream-profile-body = { $vm } läuft im Profil Window. Öffnen Sie Reims Studio, um sie umzustellen.
tray-notify-no-capability-title = App-Fenster benötigen eine neuere Engine
tray-notify-no-capability-body = Diese Engine kann das Anzeigeprofil Stream nicht ausführen (window-stream-Fähigkeit fehlt).
tray-notify-login-required-title = Bei macOS anmelden
tray-notify-login-required-body = { $vm } wartet am macOS-Anmeldebildschirm. Öffnen Sie Reims Studio und wechseln Sie in den Mac mode, um sich anzumelden.
apps-toast-refreshed = App-Liste aktualisiert
apps-toast-installed = Installiert: { $app }
apps-toast-uninstalled = Deinstalliert: { $app }
apps-toast-launched = Geoffnet: { $app }
apps-toast-install-started = { $name } wird installiert…
apps-toast-uninstall-started = { $app } wird deinstalliert…
apps-installer-staged-log = App-Installer in share/.apps-inbox bereitgestellt fur { $name } ({ $bytes } Bytes)
apps-installer-cleanup-failed-log = Bereitstellungsordner { $dir } konnte nicht entfernt werden: { $error }
apps-install-body = Dateien werden in den gemeinsamen Gastordner kopiert, im Gast installiert und danach aus dem gemeinsamen Ordner entfernt.
apps-install-from-file = .dmg- oder .pkg-Datei wahlen…
apps-install-from-bundle = .app-Bundle wahlen…
apps-install-pkg-note = Beim Installieren einer .pkg fuhrt der Gast-Pakethelfer Apples Installer als Administrator im Gast aus. Nur fur vertrauenswurdige Pakete verwenden.
apps-install-pkg-helper-off = Fur .pkg-Installationen ist der Gast-Pakethelfer erforderlich. Aktiviere ihn zuerst in Einstellungen → App windows.
apps-goto-pkg-helper = In Einstellungen aktivieren
apps-install-dmg-note = Disk-Images und .app-Bundles werden als Gastbenutzer ohne Administratorrechte installiert; das Image wird schreibgeschutzt eingebunden und danach immer ausgehangt.
apps-install-start = Installieren
apps-uninstall-confirm-title = { $app } deinstallieren?
apps-uninstall-confirm = { $app } wird im Gast in den Papierkorb verschoben. Benutzerdaten in ~/Library bleiben erhalten.
apps-uninstall-confirm-action = Deinstallieren
apps-tile-pkg-wait = Installation mit Administratorrechten im Gast…
apps-action-open-tooltip = { $app } im Gast starten
apps-action-show-tooltip = Fenster von { $app } in den Vordergrund holen
apps-action-uninstall-tooltip = { $app } im Gast in den Papierkorb verschieben
apps-updated-now = Gerade eben aktualisiert
apps-last-refresh = Aktualisiert { $time }
apps-error-unsupported-arch = Diese App unterstutzt nur { $arch }; der Gast ist { $guest_arch } und kann sie nicht ausfuhren.
apps-error-invalid-path = Die Installationsdatei wurde abgelehnt, weil ihr Pfad nicht sicher ist.
apps-error-invalid-bundle = Die Datei enthalt kein gultiges .app-Bundle.
apps-error-not-found = Die App wurde im Gast nicht gefunden.
apps-error-already-exists = Eine App mit demselben Namen ist im Gast bereits installiert.
apps-error-not-managed = Nur uber Reims Studio installierte Apps konnen hier deinstalliert werden.
apps-error-hash-mismatch = Die Installationsdatei hat sich nach der Vorbereitung fur den Gast geandert. Versuche es erneut.
apps-error-needs-elevation = Diese Operation benotigt Administratorrechte uber den Gast-Pakethelfer. Aktiviere ihn in Einstellungen → App windows oder prufe die Berechtigungen im Gast.
apps-error-needs-accessibility = Der Gast-Agent benotigt die Bedienungshilfen-Berechtigung im Gast, um dieses Fenster zu steuern.
apps-error-no-aqua-session = Im Gast ist kein Benutzer bei macOS angemeldet. Wechsle in den Mac mode zur Anmeldung oder aktiviere die automatische Anmeldung.
apps-error-timeout = Die Operation im Gast hat das Zeitlimit uberschritten.
apps-error-busy = Der Gast ist mit einer anderen Operation beschaftigt. Versuche es gleich erneut.
apps-error-too-large = Die Datei ist zu gross fur die Installation oder das Ergebnis uberschreitet das Grossenlimit.
apps-error-unsupported = Dieser Gast-Agent unterstutzt diese Operation nicht. Aktualisiere die Gastwerkzeuge im Gast.
apps-error-failed = Die Operation ist im Gast fehlgeschlagen: { $error }
set-stream-pkg-helper = .pkg-Installationen als Administrator im Gast erlauben
set-stream-pkg-helper-note = Fuhrt Apples Installer nur fur .pkg-Dateien aus, die im gemeinsamen Gast-Eingang bereitgestellt wurden, uber den schmalen Helfer im guest-tools-Root-Daemon. Erfordert aktuelle Gastwerkzeuge. Standardmassig aus.
set-stream-pkg-helper-status-on = Pakethelfer aktiv
set-stream-pkg-helper-status-off = Pakethelfer aus
set-stream-pkg-helper-outdated = Die Gastwerkzeuge sind zu alt fur den Pakethelfer. Installiere die Gastwerkzeuge zuerst in der VM neu.
shortcuts-eyebrow = Host-Integration
shortcuts-title = Verknupfungen und Dateitypen
shortcuts-meta = App-Verknupfungen und Installer-Dateitypen auf diesem Computer
shortcuts-note = Verknupfungen offnen Apps in der VM uber Reims Studio. Verknupfungen und Dateitypen werden in host-mutations.json protokolliert, damit die Bereinigung nur vom Launcher Erstelltes entfernt.
shortcuts-unavailable = Host-Verknupfungen sind auf diesem System nicht verfugbar.
shortcuts-loading = Host-Verknupfungen werden gepruft:
shortcuts-busy = Host-Verknupfungen werden aktualisiert:
shortcuts-failed = Host-Verknupfungen fehlgeschlagen: { $error }
shortcuts-nothing = Es gibt keine Host-Verknupfungen zum Entfernen.
shortcuts-status-none = Keine Host-Verknupfungen
shortcuts-status-active = { $count } aktiv
shortcuts-status-needs-repair = Reparatur erforderlich
shortcuts-status-failed = Fehlgeschlagen
shortcuts-state-off = Nicht erstellt
shortcuts-state-active = Aktiv
shortcuts-state-repair = Reparatur erforderlich
shortcuts-state-conflict = Konflikt
shortcuts-state-failed = Fehlgeschlagen
shortcuts-state-unsupported = Nicht verfugbar
shortcuts-windows-start = Startmenau-Verknupfungen fur installierte Apps
shortcuts-windows-start-note = Erstellt eine Startmenau-Verknupfung fur jede installierte App, die sie in Reims Studio offnet.
shortcuts-windows-filetypes = .dmg und .pkg mit Reims Studio verknupfen
shortcuts-windows-filetypes-note = Ein Doppelklick auf ein Disk-Image oder Paket offnet es fur diese VM in Reims Studio (nur aktueller Benutzer).
shortcuts-windows-appverb = "Install in Reims Studio" fur .app-Ordner hinzufugen
shortcuts-windows-appverb-note = .app ist ein Ordner, keine Dateiendung: fugt einen Kontextmenubefehl im klassischen Explorer-Menu hinzu und passt nur auf Ordner, deren Name auf .app endet. Wird zusammen mit den .dmg- und .pkg-Zuordnungen registriert.
shortcuts-linux-desktop = Desktop-Eintrage fur installierte Apps
shortcuts-linux-desktop-note = Schreibt einen .desktop-Eintrag pro installierter App, der sie in Reims Studio offnet.
shortcuts-linux-mime = .dmg- und .pkg-Dateien mit Reims Studio offnen
shortcuts-linux-mime-note = Registriert XDG-MIME-Typen und Standardhandler; wird abgelehnt, wenn bereits ein anderer Handler gesetzt ist. Benotigt xdg-mime und update-mime-database.
shortcuts-linux-launcher-note = Bei Ausfuhrung als AppImage oder aus einem Nix-Wrapper zeigen Verknupfungen auf diese Datei statt auf die innere ausfuhrbare Datei.
shortcuts-per-app-title = App-Verknupfungen in { $vm }
shortcuts-per-app-empty = Fur diese VM sind noch keine Apps registriert. Aktualisiere die Apps-Seite nach der Installation.
shortcuts-per-app-not-installed = In dieser VM nicht installiert
shortcuts-per-app-create = Verknupfung erstellen
shortcuts-per-app-remove = Entfernen
shortcuts-repair = Verknupfungen reparieren
shortcuts-remove = Alle Verknupfungen entfernen
shortcuts-remove-title = Host-Verknupfungen entfernen?
shortcuts-remove-body = Entfernt Startmenau-Verknupfungen, Desktop-Eintrage, Dateizuordnungen und Kontextmenubefehle, die Reims Studio erstellt hat. Von anderen Apps Erstelltes bleibt unberuhrt.
shortcuts-remove-confirm = Verknupfungen entfernen
shortcuts-applied = Host-Verknupfungen aktualisiert: { $count } aktiv.
shortcuts-removed = Host-Verknupfungen und Eintrage entfernt: { $count }.
shortcuts-repair-done = Host-Verknupfungen repariert.
shortcuts-saved-log = host-verknupfungen: { $message }
stream-install-invalid = Ungultiger Installer: { $target }
stream-install-failed = { $target } konnte nicht installiert werden: { $error }

dash-snap-compress = Cluster komprimieren (zstd)
dash-snap-compress-note = Schreibt Cluster mit zstd-Komprimierung neu; nur fuer diesen Lauf, wird nicht gespeichert.
act-compacted-status-compressed = Datentraeger komprimiert (zstd): { $reclaimed } freigegeben ({ $before } -> { $after })
act-compacted-compressed-log = Auf dem komprimierten Datentraeger ist zstd-Komprimierung aktiviert.
dash-snap-trim = Speicher in macOS freigeben
dash-snap-trim-hint = Gibt Speicher im laufenden Gast frei. Danach die VM stoppen und den Datentraeger komprimieren, um den Speicher an den Host zurueckzugeben.
dash-snap-trim-busy = Speicher im Gast wird freigegeben...
dash-snap-trim-unavailable = Der Gast-App-Dienst ist noch nicht verbunden.
dash-snap-trim-last = Letzte Bereinigung: { $trimmed } freigegeben ({ $free } vorher frei, { $volume })
dash-snap-trim-last-unsupported = Letzte Bereinigung: { $volume } kann nicht bereinigt werden ({ $free } frei)
disk-trim-not-running = Starte die VM, bevor du Speicher im Gast freigibst.
disk-trim-no-service = Der Gast-App-Dienst ist nicht verbunden; warte auf die Gast-Bridge und versuche es erneut.
disk-trim-busy = Eine Gast-Bereinigung laeuft bereits.
disk-trim-done = { $trimmed } im Gast auf { $volume } freigegeben ({ $free } vor der Bereinigung frei). Stoppe die VM und komprimiere den Datentraeger, um den Speicher an den Host zurueckzugeben.
disk-trim-done-log = Gast-Bereinigung: { $trimmed } auf { $volume } freigegeben (Methode { $method }, { $free } vor der Bereinigung frei)
disk-trim-not-apfs = { $volume } ist kein APFS-Volume; Bereinigung wird nur auf APFS unterstuetzt.
disk-trim-unsupported = Das Gast-Volume { $volume } unterstuetzt kein Trim; Speicher kann nicht mit trimspace freigegeben werden.
disk-trim-failed = Gast-Bereinigung fehlgeschlagen: { $error }
disk-trim-failed-log = Gast-Bereinigung fehlgeschlagen: { $error }
vms-remove-installer = Installer-Image entfernen...
dash-remove-installer-title = Installer-Image entfernen?
dash-remove-installer-desc = Loescht installer.img und gibt { $size } frei. Fuer eine spaetere Neuinstallation von macOS wird das Installer-Image erneut benoetigt.
dash-remove-installer-action = Installer-Image entfernen
act-remove-installer-missing = Kein Installer-Image zum Entfernen vorhanden.
act-remove-installer-running = Stoppe die VM, bevor du das Installer-Image entfernst.
act-remove-installer-suspended = Setze den Ruhezustand fort oder verwirf ihn, bevor du das Installer-Image entfernst, mit dem er gespeichert wurde.
act-remove-installer-detach-failed = Installer konnte nicht getrennt werden: { $error }
act-remove-installer-image-failed = Installer-Image konnte nicht entfernt werden: { $error }
act-remove-installer-failed-log = Entfernen des Installer-Images fehlgeschlagen: { $error }
act-remove-installer-done = installer.img entfernt, { $size } freigegeben.
act-remove-installer-already = Das Installer-Image wurde bereits entfernt.
act-remove-installer-done-log = Installer-Image entfernt aus { $path } ({ $size } freigegeben)
