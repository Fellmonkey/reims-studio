# Reims Studio — français.
# Même ensemble de clés que en.ftl (le test d'exhaustivité l'exige).

# --- App chrome ---

nav-exit = Quitter
nav-exit-tooltip = Fermer Reims Studio
page-setup = Configuration
page-dashboard = Machine virtuelle
page-engine = Moteur
page-settings = Réglages
page-about = À propos
page-vms = Machines
vms-summary = { $count } VM · { $running } en cours · { $disk } sur le disque
vms-summary-empty = Aucune VM analysée pour le moment
vms-loading = Chargement…
vms-refresh = Actualiser
vms-new-vm = Nouvelle VM
vms-empty-title = Aucune VM pour le moment
vms-empty-hint = Créez votre première VM pour commencer.
vms-create-first = Créer une VM
vms-only-active-hint = C'est votre seule VM pour l'instant. Les nouvelles machines apparaissent ici après leur création par l'assistant.
vms-scan-failed-title = Impossible d'analyser le dossier des VM
vms-scan-failed = Impossible d'analyser le dossier des VM : { $error }
vms-active = Active
vms-state-broken = Défectueuse
vms-state-missing-config = Configuration manquante
vms-running-elsewhere = En cours ailleurs
vms-uptime = Temps de fonctionnement { $time }
vms-disk-line = Disque : { $actual } utilisés
vms-disk-line-full = Disque : { $actual } utilisés sur { $virtual } · { $count } instantanés
vms-warning-mac = Même adresse MAC qu'une autre VM
vms-warning-port = Le port hôte { $port } est aussi transféré par une autre VM
vms-warning-installer = L'installateur est attaché mais installer.img est manquant
vms-warning-name-mismatch = Le nom dans la configuration ne correspond pas à ce dossier
vms-warning-engine-missing = Le paquet du moteur n'est pas installé
vms-warning-engine-garbage = L'identifiant moteur enregistré est invalide
vms-engine-catalog-hint = Le moteur est dans le catalogue — installez-le depuis la page Moteur
vms-suspended-hint = Cette VM est suspendue. Reprenez-la depuis le tableau de bord après y avoir basculé (la bascule arrive dans une phase ultérieure).
vms-images = Images
vms-settings = Paramètres de la VM
vms-more = Plus d'actions
vms-open-folder = Ouvrir le dossier
vms-create-snapshot = Créer un instantané…
vms-active-delete-note = La VM active se supprime depuis le tableau de bord, pas ici.
vms-active-manage = Gérez la VM active depuis le tableau de bord.
vms-img-system = Disque système
vms-img-installer = Installateur
vms-img-boot = Démarrage (OpenCore)
vms-img-firmware = Micrologiciel (OVMF)
vms-img-missing = Manquant
vms-img-overlay = overlay
vms-img-meta-only = Détails indisponibles — seules les tailles de fichiers sont affichées
vms-snapshots = Instantanés
vms-prepare-installer = Préparer l'installateur…
vms-delete-desc = La VM { $name }, son disque et son état enregistré seront supprimés définitivement. Cette action est irréversible.
vms-clone = Cloner…
vms-clone-title = Cloner { $name }
vms-clone-desc = Une copie de { $name } sera créée en superposition sur son disque. Le disque source devient en lecture seule tant que le clone existe : gardez donc la VM source à l'arrêt. Le clone reçoit une nouvelle adresse MAC et de nouveaux ports ; l'invité peut vous demander de vous reconnecter aux services.
vms-clone-action = Cloner
vms-clone-name-label = Nom de la nouvelle VM
vms-clone-installer = Éjectez l'installateur avant de cloner : une VM avec l'installateur attaché ne peut pas être clonée.
vms-cloned = VM { $name } clonée depuis { $source }.
vms-storage-move-action = Déplacer le stockage…
vms-storage-move-title = Déplacer le stockage de { $name }
vms-storage-move-desc = Copie le disque et l'image de l'installateur de la VM dans un autre dossier, les vérifie, bascule la VM vers le nouveau dossier puis supprime les anciennes copies. La VM reste arrêtée pendant l'opération.
vms-storage-move-current = Stockage actuel : { $path }
vms-storage-move-use-default = Utiliser par défaut
vms-storage-move-target = Les fichiers seront copiés vers { $path }
vms-storage-move-note = Seuls disk.qcow2 et installer.img sont déplacés. vm.toml, OpenCore, le firmware, les jetons et l'image de provisionnement restent dans le dossier de la VM ; les futurs téléchargements d'installateur utilisent le cache installers du nouveau dossier.
vms-storage-move-start = Déplacer les fichiers
vms-storage-move-running = Copie des fichiers : { $done } sur { $total }
vms-storage-move-cancel = Annuler le déplacement
vms-storage-move-cancelling = Annulation du déplacement du stockage…
vms-storage-move-cancelled = Déplacement annulé ; la VM utilise toujours son ancien dossier.
vms-storage-move-done = Fichiers de { $name } déplacés ({ $bytes }) vers { $path }.
vms-storage-move-failed = Échec du déplacement du stockage : { $error }
vms-storage-move-blocked-run = Arrêtez la VM avant de déplacer son stockage.
vms-storage-move-blocked-suspend = Reprenez ou supprimez l'état suspendu avant de déplacer le stockage.
vms-storage-move-blocked-raw = Une VM en raw-passthrough n'a pas d'image disque du lanceur à déplacer.
settings-vm-storage-change = Changer le dossier de stockage…
settings-vm-storage-note = Déplace disk.qcow2 et installer.img vers un autre dossier ; la configuration et le firmware restent dans le dossier de la VM.
vms-started = VM { $name } démarrée.
vms-stopped = VM { $name } arrêtée.
vms-deleted = VM { $name } supprimée.
vms-installer-prepared = Installateur préparé pour { $name }.
vms-not-found = VM { $name } introuvable — actualisez la liste.
vms-already-running = La VM { $name } est déjà en cours.
vms-conflict = La VM { $name } partage un processus avec la VM active ; les actions sont refusées.
vms-not-running = La VM { $name } n'est pas en cours.
vms-start-broken = Impossible de démarrer { $name } : { $reason }
vms-start-needs-engine = Impossible de démarrer { $name } : son paquet moteur n'est pas installé.
vms-start-missing-files = Impossible de démarrer { $name } : son disque système ou son image de démarrage est manquant.
vms-start-blocked-installer = Impossible de démarrer { $name } : l'installateur est attaché mais installer.img est manquant. Utilisez « Préparer l'installateur… » dans la section Images.
action-kind-doctor = Vérification de l'ordinateur
action-kind-catalog = Actualisation du catalogue
action-kind-install = Installation du moteur
action-kind-vm = Création de la VM
action-kind-launch = Démarrage de la VM
action-kind-restart = Redémarrage de la VM

# --- Setup wizard frame ---

setup-title = Configurer Reims Studio
setup-subtitle = VM portable avec macOS
setup-step-of = Étape { $current } sur { $total }
step-welcome = Bienvenue
step-doctor = Vérifier cet ordinateur
step-engine = Choisir un moteur
step-configure = Configurer le système invité
step-install = Installer macOS
rail-done = Terminé
rail-in-progress = En cours
rail-pending = En attente
action-back = Retour
action-run-checks = Lancer les vérifications
action-continue = Continuer
action-create-vm = Créer la VM et continuer
action-continue-installer = Continuer vers l'installateur macOS
action-open-dashboard = Ouvrir le tableau de bord
action-skip-setup = Passer la configuration

continue-doctor-running = Les vérifications de l'ordinateur sont encore en cours.
continue-doctor-first = Lancez d'abord les vérifications de l'ordinateur.
continue-doctor-blockers = Corrigez d'abord les problèmes bloquants.
continue-doctor-ack = Validez les avertissements pour continuer.
continue-engine-first = Téléchargez et installez d'abord le moteur sélectionné.
continue-vm-creating = Création de la VM…
continue-guest-settings = Terminez les réglages du système invité avant de continuer.
continue-macos-unsupported = L’installateur intégré ne peut pas installer macOS { $version } ; la famille prise en charge la plus récente est { $newest }.
continue-macos-too-new = macOS { $version } ne fonctionne que sur les Mac Apple Silicon, il ne peut donc pas tourner dans cette VM Intel ; la famille prise en charge la plus récente est { $newest }.
continue-macos-build-online = La compilation { $version } ne peut être installée qu’à partir d’une image d’installation hors ligne ; la famille prise en charge la plus récente est { $newest }.
continue-installer-preparing = Préparation de l'installateur macOS…
continue-vm-starting = Démarrage de la machine virtuelle…
continue-installer-failed = Échec de l'installateur. Appuyez sur Réessayer l'installateur pour essayer à nouveau.
continue-qemu-waiting = En attente du démarrage de QEMU…
continue-vm-failed = La VM n'a pas démarré. Appuyez sur Démarrer la VM pour réessayer.

# --- Welcome step and the language picker ---

welcome-title = Bienvenue dans Reims Studio
welcome-greeting = Bonjour !
welcome-body-lead = Exécutez macOS Tahoe sur Windows et Linux sans rien compiler.
welcome-body-detail = Le lanceur vérifie votre ordinateur, télécharge un moteur vérifié, joint l'installateur macOS et démarre la VM. Le seul élément que vous devrez télécharger vous-même est macOS.
welcome-body-note = Rien n'est téléchargé tant que vous n'avez pas choisi de moteur.
language-title = Langue
language-subtitle = Choisissez une langue. Vous pourrez la changer plus tard dans les Réglages.
language-search-placeholder = Rechercher des langues…
language-system = Système
language-follow-system = Langue du système
language-system-unsupported = La langue de votre système ({ $tag }) n'est pas encore disponible.
language-no-match = Aucune langue ne correspond à « { $query } ».
language-saved = Langue mise à jour.
language-not-saved = La langue n'a pas été enregistrée : { $error }
appearance-not-saved = L'apparence n'a pas été enregistrée : { $error }

# --- Floating update card ---

update-available = Mise à jour disponible
update-pill = Mise à jour v{ $version }
update-available-body = La version { $version } est disponible. Vous avez la v{ $current }.
update-download = Télécharger
update-downloading = Téléchargement de v{ $version }
update-progress = { $done } / { $total } · { $rate }/s
update-progress-done = { $done } téléchargés · { $rate }/s
update-ready = Mise à jour prête
update-ready-body = La version { $version } est téléchargée et vérifiée.
update-restart-install = Redémarrer pour installer
update-failed = Échec de la mise à jour
update-retry = Réessayer
update-cancel = Annuler
update-collapse = Réduire la carte de mise à jour
update-dismiss = Ignorer la mise à jour
github-star = Étoile sur GitHub
github-starred = Étoilé ✓
github-star-title = Vous aimez Reims Studio ?
github-star-body = Mettez une étoile au projet sur GitHub — cela aide les autres à le trouver.
github-star-later = Plus tard
github-star-dismiss = Fermer
engine-update-available = Mise à jour du moteur disponible
engine-update-available-body = Une compilation de moteur { $channel } plus récente, { $new }, est disponible. Cette VM utilise { $current }.
engine-update-ready-body = La compilation de moteur { $channel } { $new } est téléchargée et prête à être appliquée.
engine-update-install = Mettre à jour le moteur
engine-update-apply = Appliquer la mise à jour
engine-update-view = Voir la compilation
engine-update-dismiss = Ignorer la mise à jour du moteur
engine-update-collapse = Réduire la bannière de mise à jour du moteur
engine-update-expand = Développer la bannière de mise à jour du moteur
engine-update-meta = Compilée le { $date } · { $size }
engine-update-running-note = La VM est en cours d'exécution : le téléchargement se termine d'abord, l'application attend l'arrêt de la VM.
engine-update-suspended-note = Cette VM a un état suspendu : reprenez-le ou abandonnez-le avant d'appliquer le nouveau moteur.

# --- Doctor fix help modal ---

help-steps = Étapes
help-docs = Documentation officielle
help-close = Fermer

# --- Settings: appearance ---

settings-appearance-eyebrow = Préférences
settings-appearance-title = Apparence
appearance-note = Les modes sombre et clair partagent les mêmes variables de conception shadcn : la mise en page ne se décale jamais.
appearance-light = Thème clair
appearance-dark = Thème sombre
appearance-system = Thème du système
appearance-following = Le thème actuel suit celui du système ({ $mode }).
appearance-current = Actuellement : { $mode }.
appearance-mode-light = Clair
appearance-mode-dark = Sombre
appearance-base-color = Couleur de base
appearance-accent = Accent : { $accent }
appearance-accent-label = Accent
appearance-accent-none = aucun
appearance-radius = Rayon des coins
appearance-autoupdate = Rechercher les mises à jour automatiquement
appearance-autoupdate-note = Depuis GitHub Releases ; l'installation redémarrera le lanceur.
appearance-update-channel = Canal de mise à jour du lanceur
appearance-update-channel-note = Stable suit les versions publiées ; Alpha et Dev suivent les préversions de GitHub.
app-update-channel-stable = Stable
app-update-channel-alpha = Alpha
app-update-channel-dev = Dev
engine-updates-title = Mises à jour du moteur
engine-updates-note = Proposer les compilations de moteur plus récentes des canaux sélectionnés. Seul Master est publié aujourd'hui ; les autres canaux prendront effet lors de leur publication. Décocher tous les canaux désactive les propositions de mise à jour du moteur.
engine-channel-master = Master
engine-channel-development = Development
engine-channel-patched = Patched
appearance-tray = Masquer dans la zone de notification à la fermeture
appearance-tray-note = Fermer la fenêtre la masque dans la zone de notification (à défaut de masquage réel, elle se réduit dans la barre des tâches) ; le lanceur continue de tourner.
cfg-shell-eyebrow = Shell
cfg-shell-title = Zone de notification et démarrage
cfg-autostart-app = Lancer à la connexion (masqué)
cfg-autostart-app-note = Crée un raccourci de démarrage (Windows) ou une entrée d’auto-démarrage (Linux) lançant Reims Studio avec --background, masqué dans la zone de notification.
cfg-autostart-app-note-no-tray = Sans icône de zone de notification, ou là où le masquage réel est indisponible, la fenêtre reste visible au lieu de se masquer dans la zone de notification.
cfg-autostart-vm = Démarrer la VM au lancement de l’app
cfg-autostart-vm-note = Une fois par lancement, sur le tableau de bord : démarre la VM ou la reprend si elle est suspendue.
appearance-on = Oui
appearance-off = Non
appearance-saved = Apparence enregistrée.

# --- Setup: Doctor step ---

doctor-eyebrow = Diagnostic
doctor-title = Vérification de l'ordinateur
doctor-meta = Vérifications réelles de l'hôte
doctor-badge-complete = Vérifications terminées
doctor-badge-not-run = Vérifications non lancées
doctor-checking = Vérification de cet ordinateur...
doctor-probes-hint = Les vérifications de l'hôte peuvent prendre quelques secondes.
doctor-not-run-title = Les vérifications n'ont pas encore été lancées.
doctor-not-run-hint = Appuyez sur Lancer les vérifications à l'étape précédente.
doctor-blockers =
    { $count ->
        [one] { $count } blocage
       *[other] { $count } blocages
    }
doctor-warnings =
    { $count ->
        [one] { $count } avertissement
       *[other] { $count } avertissements
    }
doctor-passed =
    { $count ->
        [one] 1 vérification réussie
       *[other] { $count } vérifications réussies
    }
doctor-apply-fix = Appliquer le correctif : { $title }
doctor-how-to-fix = Comment corriger
doctor-restart = Redémarrer l'ordinateur
doctor-restart-confirm = Cliquez à nouveau pour confirmer le redémarrage
doctor-ack-body = Les avertissements doivent être validés pour continuer.
doctor-ack-label = Je comprends les avertissements
doctor-best-effort = Certaines informations sur l'hôte sont approximatives ; les blocages sont toujours pris en compte.
doctor-rerun = Relancer les vérifications

# --- Setup: Engine step ---

engine-empty-title = Aucune compilation du moteur pour l'instant
engine-empty-hint = Téléchargez l'index publié sur GitHub, puis choisissez une compilation pour cet hôte.
engine-empty-action = Télécharger depuis GitHub
engine-none-channel = Aucune compilation publiée pour ce canal pour l'instant. Actualisez depuis GitHub ou choisissez un autre canal.
engine-cancel-download = Annuler le téléchargement
engine-download-failed = Échec du téléchargement
engine-retry-install = Réessayer l'installation
engine-installed = Installé
engine-download-install = Télécharger et installer
engine-ai-summary = Résumé IA
engine-no-changelog = Aucun journal des modifications publié pour l'instant.
engine-meta-line = ABI { $abi } · macOS { $range } · { $size }
kv-channel = Canal
kv-host = Hôte
kv-built = Compilé
kv-source-commit = Version enregistrée de la source
kv-qemu-commit = Version enregistrée de QEMU
engine-history = Historique des versions enregistrées
engine-copy-url = Copier l'URL de téléchargement
engine-open-release = Ouvrir la page GitHub Releases
engine-select-hint = Sélectionnez une compilation pour en voir les détails.
engine-eyebrow = Sélection du moteur
engine-title = Choisir un moteur
engine-meta = Version publiée sur GitHub
engine-refresh = Actualiser depuis GitHub
engine-source-remote = Source : version publiée sur GitHub
engine-source-cached = Source : copie locale en cache
engine-source-none = Source : aucune
action-copy = Copier
channel-help-master = Version fixée du projet d'origine — le canal par défaut, conservateur.
channel-help-development = Versions fixées les plus récentes du projet d'origine, avec les derniers correctifs WHPX et iGPU (sur demande).
channel-help-patched = Projet d'origine fixé, plus les correctifs du mainteneur provenant de `patches/*.patch` (sur demande).

# --- Setup: Configure step ---

cfg-eyebrow = Invité
cfg-title = Configurer la VM
cfg-meta = Les valeurs par défaut fonctionnent
cfg-system-title = Système
cfg-hardware-title = Matériel
cfg-guest-title = Outils invité et automatisation
cfg-name = Nom
cfg-name-placeholder = nom de la VM
cfg-version-question = Quelle version de macOS allez-vous installer ?
cfg-installer-source = Source de l'installateur
cfg-kind-online = En ligne
cfg-kind-offline = Hors ligne
cfg-kind-custom = Image personnalisée
cfg-kind-existing = Disque existant
cfg-online-note = Télécharge l'image de récupération d'Apple (~1 Go). La version la plus récente de macOS est téléchargée pendant l'installation.
cfg-offline-note = Télécharge l'installateur COMPLET de macOS { $version } (13-20 Go) pour que la VM s'installe sans réseau. L'image reste dans le dossier portable.
cfg-custom-note = Utilise une image que vous avez déjà. Rien n'est téléchargé : indiquez ci-dessous le chemin vers une image DMG ou brute.
cfg-existing-note = Utilise une image disque que vous avez déjà (qcow2, raw ou VMDK). Elle est convertie en qcow2 dans le dossier de la VM ; votre fichier d'origine reste inchangé et rien n'est téléchargé.
cfg-existing-path = Chemin du disque existant
cfg-existing-path-placeholder = <path>/to/disk.qcow2
cfg-image-path = Chemin de l'image
cfg-image-path-placeholder = <path>/to/installer.dmg
cfg-storage-label = Dossier de stockage
cfg-storage-placeholder = Par défaut (dans le dossier de données)
cfg-storage-browse = Choisir un dossier…
cfg-storage-browse-failed = Aucun sélecteur de dossier n'est disponible ici ; saisissez le chemin du dossier dans le champ.
cfg-storage-note = Les fichiers volumineux de la VM (disque système, image d'installation et téléchargements d'installateur) vont dans { $path }. Laissez vide pour les garder dans le dossier de données.
cfg-created-title = VM créée. Que faire dans Récupération macOS :
recovery-steps = Dans Récupération macOS : ouvrez l'Utilitaire de disque, effacez le plus grand QEMU HARDDISK Media (~137 Go) en APFS, quittez l'Utilitaire de disque, puis choisissez Réinstaller macOS et le nouveau Macintosh HD.
recovery-note = Le disque macOS Base System verrouillé de 2,5 Go est l'installateur lui-même, pas la cible d'installation ; le disque d'environ 134 Mo est OpenCore. Le lanceur ne peut pas formater le disque du système invité : macOS n'a pas encore démarré.
cfg-network-title = Accessible depuis cet ordinateur et votre réseau
cfg-fwd-ssh = SSH sur cet ordinateur uniquement (127.0.0.1:2222)
cfg-fwd-smb = Partage de fichiers sur votre réseau (port 1445)
cfg-fwd-screen = Partage d'écran sur votre réseau (port 5900)
cfg-keymap-title = Raccourcis clavier pour la commande key de la CLI
cfg-keymap-raw = Tels quels
cfg-keymap-mac = Raccourcis macOS
cfg-keymap-note = Raccourcis macOS envoie la touche Ctrl de l'hôte comme Cmd à l'invité, donc key ctrl+c copie. Le réglage par modificateur se trouve dans les Réglages.
cfg-network-note = Les redirections réseau s'appliqueront à partir du prochain démarrage. Un service ouvert sur votre réseau est accessible depuis n'importe quel appareil de ce réseau.
cfg-version-placeholder = Sélectionner la version de macOS
cfg-version-label = Version
cfg-version-hint = Saisissez toute version que l’installateur intégré peut installer : un numéro de version (26.4), un nom commercial (tahoe), latest, ou une compilation pour une installation hors ligne.
cfg-version-recommend = 26.4+ recommandé pour toutes les apps Apple
cfg-version-empty = Aucune suggestion correspondante — la valeur saisie est conservée.
cfg-version-latest = Dernière version
cfg-ram = RAM
cfg-gib = { $n } Gio
cfg-ram-hint = Mémoire libre de l'hôte ≈ { $free } Gio · recommandé { $rec } Gio
cfg-disk = Disque système
cfg-disk-hint = Espace libre sur le volume portable ≈ { $free } Gio · recommandé { $rec } Gio
cfg-disk-low-space = Plus grand que l'espace libre affiché : le disque fin grossit au fur et à mesure que macOS le remplit, surveillez l'espace libre.
cfg-vcpus = vCPU
cfg-vcpus-hint = Hôte : { $logical } logiques / { $physical } physiques · recommandé { $rec }
cfg-resolution-placeholder = Sélectionner la résolution
cfg-resolution-label = Résolution
cfg-resolution-recommended = { $res } (recommandée)
cfg-custom = Personnalisée
cfg-native-hint = Votre écran est { $res } ; il est marqué comme recommandé.
cfg-default-hint = 1920x1080 est la valeur par défaut recommandée.
cfg-recommended-badge = Recommandé

# --- Setup: Install step ---

install-eyebrow = Configuration de l'invité
install-title = Installer macOS
install-meta = Liste de contrôle
install-host-applied = Réglages de l'hôte appliqués automatiquement
install-host-pending = Réglages de l'hôte en attente
install-auto-body = Tout ci-dessous a été fait automatiquement :
install-badge-vm = VM créée
install-badge-firmware = Micrologiciel et disque préparés
install-badge-idle = Installateur non démarré
install-badge-preparing = Préparation de l'installateur
install-badge-attached = Installateur attaché
install-badge-failed = Échec de l'installateur
install-error = Erreur de l'installateur : { $error }
install-kind-online = L'image de récupération d'Apple est attachée comme installer.img.
install-kind-offline = L'installateur complet téléchargé est attaché comme installer.img.
install-kind-custom = Votre image est attachée comme installer.img.
install-kind-existing = Votre disque existant est importé comme disk.qcow2.
install-qemu-running = QEMU en cours d'exécution
install-qemu-failed = QEMU n'a pas démarré
install-vm-not-started = La VM n'a pas encore démarré
install-launch-error = Erreur de démarrage : { $error }
install-running-note = L'installateur macOS s'exécute dans la fenêtre de la VM.
install-auto-start-note = La VM démarre automatiquement dès que l'installateur est prêt.
install-retry = Réessayer l'installateur
install-start-vm = Démarrer la VM
install-offline-note = Les installations hors ligne démarrent avec le réseau de la VM désactivé ; il est rétabli à l'éjection de l'installateur.
install-clipboard-note = Pour activer la synchronisation du presse-papiers, exécutez la commande suivante dans le Terminal une fois macOS démarré :
install-import-running = Import du disque existant
install-import-ready = Disque importé
install-import-progress = Import du disque… { $pct } %
install-import-cancel = Annuler l'import
install-import-retry = Réessayer l'import

# --- Doctor findings (re-rendered from code/variant/params) ---

finding-filesystem-fat = FAT32 ne peut pas contenir un disque de VM ; utilisez NTFS, exFAT, ext4 ou APFS.
finding-filesystem-exfat = exFAT nécessite un compactage QCOW2 périodique pour récupérer de l'espace.
finding-filesystem-unknown = Système de fichiers { $fs } non reconnu ; portabilité non vérifiée.
finding-memory-warning = Il ne reste que { $mib } Mio disponibles ; en dessous de 4096 Mio, l'invité peut manquer de mémoire.
finding-virtualization-blocker = Activez VT-x ou SVM dans le BIOS ou l'UEFI.
finding-virtualization-warning = La virtualisation du micrologiciel n'a pas pu être confirmée ; vérifiez VT-x ou SVM dans le BIOS ou l'UEFI.
finding-whpx-pending-reboot = Redémarrez pour activer WHPX avant de démarrer la VM.
finding-whpx-disabled = Activez Windows Hypervisor Platform dans les fonctionnalités Windows, puis redémarrez.
finding-whpx-no-hypervisor = WHPX est activé mais aucun hyperviseur ne fonctionne : activez VT-x ou AMD-V dans le micrologiciel de l'ordinateur.
finding-hyperv-hypervisor-blocker = Activez la fonctionnalité Microsoft Hyper-V Hypervisor et redémarrez (dism /online /enable-feature /featurename:Microsoft-Hyper-V-Hypervisor /all).
finding-whpx-reset-warning = Cette version de Windows ne dispose pas de WHvResetPartition : redémarrer macOS redémarrera donc toute la VM (redémarrage à froid).
finding-color-depth-warning = wgpu est désactivé en dessous de 24 bits de profondeur de couleur.
finding-wgpu-warning = L'interface utilise encore tiny-skia en profondeur de couleur 16 bits.
finding-kernel-too-old = Linux { $version } est trop ancien : dans les versions antérieures à la 7.2, un udmabuf portant sur de grandes pages est mal formé et un GPU AMD se trouve lié aux mauvaises pages de l'invité. Installez un noyau plus récent.
finding-kernel-unparseable = Impossible d'interpréter la version du noyau.
finding-kernel-unknown = Version du noyau inconnue.
finding-kvm-blocker = Ajoutez l'utilisateur au groupe kvm et vérifiez /dev/kvm.
finding-kvm-ignore-msrs-ok = kvm.ignore_msrs=Y : les accès MSR non pris en charge sont ignorés, comme le recommande le passthrough USB.
finding-kvm-ignore-msrs-off = kvm.ignore_msrs vaut N : le passthrough USB peut échouer lorsque le noyau rencontre un MSR qu'il ne gère pas. Activez le paramètre du module kvm (écrivez Y dans /sys/module/kvm/parameters/ignore_msrs, ou persistez options kvm ignore_msrs=Y) pour les ignorer.
finding-kvm-ignore-msrs-unknown = kvm.ignore_msrs n'a pas pu être lu ; la prise en charge du passthrough USB n'est pas vérifiée.
finding-xkbcommon-x11-ok = libxkbcommon-x11 est présent : l'interface graphique peut démarrer.
finding-xkbcommon-x11-blocker = libxkbcommon-x11.so.0 est manquant : l'interface graphique plante au démarrage avant toute fenêtre. Installez libxkbcommon-x11-0 (sur Debian/Ubuntu : sudo apt install libxkbcommon-x11-0).
finding-udmabuf-blocker = Donnez un accès en lecture et écriture à /dev/udmabuf pour les invités AMD.
finding-udmabuf-group = Donnez un accès en lecture et écriture à /dev/udmabuf pour les invités AMD. Il appartient au groupe { $group }.
finding-vulkan-no-loader = Aucun chargeur Vulkan trouvé ; installez l'environnement d'exécution Vulkan pour le pilote de votre GPU.
finding-vulkan-no-vulkaninfo = vulkaninfo n'est pas installé : la liste des GPU n'a pas pu être vérifiée.
finding-vulkan-no-gpu = Aucun GPU compatible avec Vulkan trouvé ; l'invité n'a rien avec quoi générer l'image.
finding-vulkan-ge-13-below-13 = Le GPU offre Vulkan { $version }, en dessous de la version 1.3 requise par reims-vgpu ; la VM retombe sur VMware SVGA. Mettez à jour le pilote du GPU (p. ex. Intel Graphics DCH) si votre matériel prend en charge cette version.
finding-vulkan-ge-13-unknown-version = La version Vulkan des GPU n'a pas pu être lue ; reims-vgpu peut devenir inutilisable.
finding-vm-max-map-count-unreadable = Impossible de lire /proc/sys/vm/max_map_count.
finding-vm-max-map-count-low = { $count } : sur un GPU NVIDIA, après environ { $uncopied } Mio des { $gib } Gio d'une nouvelle VM, ses tampons sont copiés, ce qui est plus lent. Augmentez la valeur à { $raise } dans les réglages de l'hôte.
finding-lru-gen-min-ttl-ms-guard-on = { $value } : quand le noyau ne peut pas conserver en mémoire les pages utilisées au cours des dernières { $value } ms, il termine un processus, qui peut être QEMU même avec de la RAM libre. La valeur 0 désactive ce comportement ; les réglages de l'hôte l'appliquent.
finding-usb-warning = Les périphériques USB autres que les concentrateurs nécessitent la règle udev du projet d'origine et le groupe kvm ; les réglages de l'hôte les appliquent.
finding-bridge-linux-missing = { $count } VM utilisent le réseau pont, mais il manque des prérequis pour le pont TAP sous Linux : { $missing }. Les modes NAT et désactivé fonctionnent ; appliquez le correctif bridge-prepare ou installez ce qui manque.
finding-audio-disabled = L'audio est désactivé ; Safari et YouTube peuvent signaler une erreur.
finding-audio-no-output = Aucun périphérique de sortie : les VM tournent sans son.
finding-audio-no-input = Aucun périphérique d'enregistrement (microphone) : les VM enregistrent le silence.
finding-desktop-windowed =
    { $count ->
        [one] { $count } VM ouvre une fenêtre, mais ce n'est pas une session de bureau : démarrez-la depuis une session de bureau, ou rendez-la sans console graphique.
       *[other] { $count } VM ouvrent une fenêtre, mais ce n'est pas une session de bureau : démarrez-les depuis une session de bureau, ou rendez-les sans console graphique.
    }
finding-desktop-warning = Aucune session de bureau ; les VM sans console graphique fonctionnent toujours.
finding-gpu-fallback-layer = Un ancien chargeur Vulkan ou des ID de GPU identiques exigent vk-gpu-select via VK_ADD_LAYER_PATH.
finding-gpu-blocked-elevation = Lancez le lanceur sans élévation : le chargeur Vulkan ignore les couches quand il est lancé avec élévation (UAC).
finding-gpu-icd-none = La vérification ICD n'a trouvé aucun GPU physique.
finding-engine-not-ready = Le paquet du moteur n'est pas encore prêt : { $error }
finding-guest-agent-ok = L'agent invité signale la version actuelle ({ $version }).
finding-guest-agent-outdated = L'agent invité est obsolète : l'invité signale { $reported }, le lanceur contient { $expected }. Réinstallez-le depuis les outils invités du tableau de bord.
finding-guest-agent-legacy = L'agent invité est l'ancienne compilation shell, pas l'agent Rust actuel de ce lanceur ({ $expected }). Réinstallez-le depuis les outils invités du tableau de bord.
finding-reims-util-no-answer = Inclus, mais --version n'a pas répondu.
finding-reims-util-missing = Manquant : impossible de préparer l'installateur macOS.
finding-ambrosia-warning = Le micrologiciel arm64 n'est pas mis en cache ; le premier démarrage d'une VM arm64 le télécharge.
finding-vm-suspend-ok = La suspension est prête : capture-replay est testé empiriquement au démarrage de la VM et conservé uniquement là où la copie est exacte.
finding-vm-suspend-engine = Ce moteur n'annonce pas vm-suspend ; la suspension sur disque est indisponible.
finding-vm-suspend-opted-out = La suspension est désactivée par METAL2VULKAN_CAPTURE_REPLAY=0 dans l'environnement.
finding-vm-suspend-forced = METAL2VULKAN_CAPTURE_REPLAY=1 force capture-replay sans le test ; un pilote qui copie mal peut corrompre les textures.
finding-vm-suspend-gpu-unknown = Aucun GPU n'a encore été testé : l'exactitude de la suspension est décidée par le test empirique du moteur au démarrage de la VM.
finding-vm-memory-warning = La mémoire de la VM « { $ram } » n'est pas un nombre ; les recommandations partent d'une valeur par défaut de { $default } Mio.
finding-clip-tool-missing-warning = L'assistant presse-papiers reims-clip-tool intégré n'a pas été trouvé à côté du lanceur (et aucun remplacement REIMS_CLIP_TOOL utilisable n'est défini) : la synchronisation du presse-papiers bascule alors vers le dossier de transit et peut ne pas atteindre le bureau de l'invité tant que l'assistant est absent. Réinstallez le paquet pour restaurer l'assistant.
finding-usbdk-unverified-warning = Une VM configure le passthrough USB, mais il n'a pas été possible de vérifier si WinUSB/UsbDk sont installés. Si un appareil ne se connecte pas, installez ou mettez à jour UsbDk (ou le pilote WinUSB) puis réessayez.
finding-monitors-unknown-warning = Session Wayland native détectée (WAYLAND_DISPLAY est défini et DISPLAY ne l'est pas) : l'énumération des moniteurs est une approximation sysfs, la disposition des fenêtres et le choix de l'écran cible peuvent donc être imprécis.

# --- Doctor panel chrome ---

doctor-area-host = Hôte et système
doctor-area-windows = Windows / WHPX
doctor-area-graphics = Graphiques
doctor-area-linux = Noyau Linux et périphériques
doctor-area-audio = Audio
doctor-area-other = Autres vérifications
doctor-panel-total = { $total } vérifications regroupées par domaine ; ouvrez une section pour les détails.
doctor-area-all-passed =
    { $count ->
        [one] 1 vérification réussie.
       *[other] Les { $count } vérifications ont réussi.
    }
doctor-area-more-passed =
    { $count ->
        [one] 1 vérification de plus réussie.
       *[other] { $count } vérifications de plus réussies.
    }

# --- Verdict / installer badges (ui/format) ---

verdict-not-run = vérifications non lancées
verdict-ready = hôte prêt
verdict-blockers =
    { $count ->
        [one] l'hôte présente 1 blocage
       *[other] l'hôte présente { $count } blocages
    }
verdict-ready-warnings =
    { $count ->
        [one] hôte prêt avec 1 avertissement
       *[other] hôte prêt avec { $count } avertissements
    }
installer-badge-idle = Installateur non préparé
installer-badge-failed = Installateur : { $error }

# --- Telemetry meters ---

tel-meter-memory = Mémoire
tel-meter-processor = Processeur
tel-meter-storage = Stockage
tel-measuring = Mesure de l'hôte…
tel-ram-rss = RSS du système invité { $rss } · { $res } réservés · { $avail } disponibles
tel-ram-running = { $guest } réservés au système invité · { $avail } disponibles pour l'hôte
tel-ram-planned = { $avail } disponibles sur { $total } · { $res } planifiés pour le système invité
tel-cpu-guest = Système invité { $pct }% d'un cœur · charge de l'hôte { $load }% sur { $n } CPU logiques
tel-cpu-running = { $vcpus } vCPU invitées · { $load }% de charge totale sur { $n } CPU logiques
tel-cpu-planned = { $n } CPU logiques · { $vcpus } vCPU planifiées pour le système invité
tel-storage-caption = { $guest } de disque du système invité · { $free } libres sur { $mount }
seg-vm-rss = RSS VM
seg-guest = Invité
seg-system = Système
seg-free = Libre
seg-vm = VM
seg-busy = Occupé
seg-idle = Inactif
seg-vm-disk = Disque VM
seg-other = Autre
tel-eyebrow = Ressources
tel-title = Hôte et invité
tel-meta = Mesures en temps réel

# --- Dashboard ---

dash-state-failed = échec : { $error }
dash-state-running = en cours
dash-state-suspended = suspendue
dash-state-stopped = arrêtée
dash-uptime-line = En marche depuis { $time }
dash-uptime-s = { $s } s
dash-uptime-m = { $m } min { $s } s
dash-uptime-h = { $h } h { $m } min
dash-unknown = inconnu
snap-age-just-now = à l'instant
snap-age-min = il y a { $n } min
snap-age-hours = il y a { $n } h
snap-age-yesterday = hier
snap-age-days = il y a { $n } j
snap-age-months = il y a { $n } mois
snap-age-years = il y a { $n } ans
dash-engine-recorded = { $id } (enregistré pour cette VM)
dash-engine-none = Aucun moteur sélectionné — ouvrez la page Moteur.
dash-engine-channel = { $id }
kv-engine = Moteur
dash-kv-display = Écran
dash-kv-suspend = Suspension / reprise
dash-suspend-supported = pris en charge
dash-suspend-needs = nécessite un moteur vm-suspend
dash-suspend-supported-engine = pris en charge par cette compilation du moteur
dash-suspend-needs-engine = nécessite un moteur capable de vm-suspend (page Moteur)
dash-machine-eyebrow = Machine
dash-machine-title = macOS invité
dash-installer-callout-title = Installateur macOS attaché
dash-installer-callout-body = Cette VM démarrera l'installateur macOS (Récupération), pas le système installé. Éjectez l'installateur pour démarrer votre Mac.
dash-eject-installer = Éjecter l'installateur
dash-suspended-title = VM suspendue
dash-suspended-body = Enregistrée { $when } · { $size } · { $ram } Mio de RAM · { $vcpus } vCPU · { $res }. Reprenez pour continuer ou abandonnez l'état enregistré.
dash-saved-line = Enregistrée { $when } · { $size } · reprenez pour continuer là où vous étiez
dash-start-hint = Démarrez la VM pour voir son écran en direct.
dash-bridge-healthy = Pont opérationnel
dash-bridge-unreachable = Pont injoignable
act-start-vm = Démarrer la VM
act-stop-vm = Arrêter la VM
act-suspend-vm = Suspendre la VM
act-resume-vm = Reprendre la VM
act-restart-vm = Redémarrer la VM
act-fullscreen-vm = VM en plein écran
act-fullscreen-hotkey-unavailable = Le raccourci plein écran n'a pas pu être enregistré (il est peut-être déjà utilisé).
act-force-stop-vm = Arrêter la VM de force
act-delete-vm = Supprimer la VM
dash-stop = Arrêter
dash-tip-snapshot = Instantané (la VM doit être arrêtée)
dash-suspend = Suspendre
dash-tip-discard = Jeter l'état de suspension
dash-tip-qmp = Actualiser l'état QMP
dash-tip-restart = Redémarrer la VM
dash-tip-force-stop = Arrêter la VM de force (mise hors tension immédiate)
dash-tip-prepare-installer = Préparer l'installateur macOS
dash-boot-installer-title = Démarrer l'installateur au lieu de votre Mac ?
dash-boot-installer-desc = L'installateur est toujours attaché et votre disque utilise déjà { $usage }. Démarrer maintenant démarrera l'installateur macOS (Récupération), pas le système installé.
dash-not-now = Pas maintenant
dash-boot-installer-action = Démarrer l'installateur
dash-already-in-use = déjà utilisé
dash-restore-title = Restaurer l'instantané { $name } ?
dash-restore-desc = L'état actuel du disque sera remplacé par cet instantané. Les changements effectués depuis seront perdus. Cette opération est irréversible.
dash-restore-action = Restaurer le disque
dash-delete-title = Supprimer l'instantané { $name } ?
dash-delete-desc = Ce point de restauration sera supprimé définitivement. Le disque actif ne change pas.
dash-delete-action = Supprimer l'instantané
dash-create-title = Créer l'instantané { $name } ?
dash-create-desc = L'état actuel du disque est enregistré comme point de restauration. Le disque actif ne change pas.
dash-create-action = Créer l'instantané
dash-delete-vm = Supprimer la VM…
dash-keep-files = Conserver les fichiers du disque
dash-delete-vm-title = Supprimer cette VM ?
dash-delete-vm-desc = La VM, son disque et son état enregistré seront supprimés définitivement. Cette action est irréversible.
dash-delete-vm-desc-keep = L'enregistrement de la VM et l'état enregistré seront supprimés, mais ses fichiers de disque resteront en place. Cette action est irréversible.
dash-delete-vm-action = Supprimer la VM
dash-force-stop-title = Arrêter cette VM de force ?
dash-force-stop-desc = La VM s'éteint immédiatement, sans arrêt propre. Le travail non enregistré de l'invité sera perdu.
dash-force-stop-action = Arrêter de force
dash-snap-eyebrow = Instantanés
dash-snap-title = Points de restauration
dash-snap-intro = La restauration remplace l'état actuel du disque. Les instantanés couvrent uniquement disk.qcow2.
dash-snap-not-loaded = Instantanés non chargés
dash-snap-not-loaded-hint = Actualisez pour lister les points de restauration de cette VM.
dash-refresh-list = Actualiser la liste
dash-snap-list-failed = Impossible de lister les instantanés
dash-snap-summary =
    { $used } utilisés sur { $total } · { $count ->
        [one] { $count } instantané
       *[other] { $count } instantanés
    } · l'ordre de la chaîne est l'ordre de création (#1 le plus ancien)
dash-snap-none = Aucun instantané pour l'instant.
snap-col-name = Nom
snap-col-created = Créé
snap-col-age = Âge
snap-col-vm-state = État VM
snap-col-actions = Actions
dash-snap-caption = Les instantanés qcow2 internes partagent des clusters avec le disque actif.
dash-snap-latest = Le plus récent
dash-snap-with-state = avec état VM · { $size }
dash-snap-disk-only = disque uniquement
dash-restore = Restaurer
dash-delete = Supprimer
dash-snap-compact-hint = Supprimez les instantanés ci-dessus pour compacter le disque.
dash-snap-name-ph = nom facultatif (automatique par défaut)
dash-snap-take = Créer un instantané
dash-snap-compact = Compacter le disque
dash-resize-disk = Redimensionner le disque
dash-resize-title = Redimensionner le disque
dash-resize-current = Taille actuelle : { $size }
dash-resize-new-size = Nouvelle taille
dash-resize-warning = Le redimensionnement ne fait que grandir le disque et ne peut pas être annulé en le rétrécissant. Prenez un instantané avant de redimensionner.
dash-resize-confirm = Redimensionner le disque
dash-resize-pending = APFS n'a pas encore été étendu : { $before } -> { $after }. Étendez-le dans le Terminal de l'invité, puis marquez-le comme terminé.
dash-resize-copy-cmd = Copier la commande d'extension
dash-resize-mark-done = Marquer comme étendu
dash-resize-preview = { $current } -> { $new } (+{ $delta })
dash-net-title = Réseau
dash-net-none = Aucun port redirigé.
dash-fwd-file-sharing = Partage de fichiers
dash-fwd-custom-net = Personnalisé (votre réseau)
dash-fwd-custom-pc = Personnalisé (cet ordinateur)
dash-fwd-line = { $label } : { $addr } → invité : { $port }
dash-scope-pc = Cet ordinateur uniquement
dash-scope-net = Votre réseau
dash-remove = Retirer
dash-add-ssh = Ajouter SSH
dash-add-file-sharing = Ajouter le partage de fichiers
dash-add-screen-sharing = Ajouter le partage d'écran
dash-host-port = Port de l'hôte
dash-guest-port = Port de l'invité
dash-every-interface = Toutes les interfaces
dash-add-forward = Ajouter une redirection
dash-net-note = Les changements s'appliqueront à partir du prochain démarrage. Les redirections sur toutes les interfaces sont accessibles depuis n'importe quel appareil de votre réseau.
dash-net-firewall-note = Votre pare-feu peut demander l'autorisation pour QEMU sur les réseaux privés pour ces redirections. Autorisez uniquement les réseaux privés : aucune redirection n'est nécessaire pour que cet hôte atteigne l'invité, et aucune ne sera demandée tant que cette section ne contient aucune redirection pour toutes les interfaces.
dash-net-mode-nat = Réseau : NAT (réseau utilisateur)
dash-net-mode-bridge = Réseau : ponté via { $uplink }
dash-net-mode-off = Réseau : désactivé (lien de gestion uniquement)
net-mode-title = Mode réseau
net-mode-nat = NAT
net-mode-bridge = Pont
net-mode-off = Désactivé
net-mode-bridge-note = L'invité rejoint le réseau de ce PC via l'adaptateur choisi et obtient sa propre adresse sur votre réseau local.
net-mode-off-note = L'invité n'a aucun réseau : il ne peut joindre ni le réseau de ce PC ni Internet. Le presse-papiers et les outils de fichiers fonctionnent toujours via le lien de gestion.
net-uplink-label = Adaptateur de liaison montante
net-uplink-pick = Choisir un adaptateur de liaison montante…
net-uplink-required = Choisissez d'abord un adaptateur de liaison montante filaire — le mode pont ne peut pas démarrer sans lui.
net-uplink-none = Aucun adaptateur répertorié pour l'instant. Lancez les vérifications de l'hôte (Doctor) pour énumérer les adaptateurs réseau de ce PC.
net-capture-missing = Le réseau ponté a besoin d'un pilote de capture (TAP-Windows ou Npcap) pour capturer les trames de l'adaptateur physique, et aucun n'est installé. Installez le pilote TAP-Windows, puis relancez les vérifications de l'hôte (Doctor).
net-bridge-linux-missing = Il manque des prérequis pour le pont TAP sous Linux : { $missing }. Installez iproute2 et chargez le module tun s'ils sont nommés, ou appliquez le correctif bridge-prepare dans Doctor pour créer le pont reimsbr0. Les modes NAT et désactivé fonctionnent.
net-wireless-unsupported = Liaison Wi-Fi pas encore prise en charge
net-forwards-nat-only = Les redirections de ports ne fonctionnent qu'avec le réseau NAT : elles sont désactivées dans ce mode.
net-bridge-stats = Trafic du pont : { $sent } envoyées · { $received } reçues · { $dropped } abandonnées
net-tap-stats = Trafic TAP : { $sent } octets envoyés · { $received } octets reçus · { $dropped } perdus
act-vm-network-saved = Mode réseau enregistré — il s'applique au prochain démarrage.
act-vm-network-saved-log = Mode réseau enregistré dans vm.toml.
act-vm-network-not-saved = Impossible d'enregistrer le mode réseau : { $error }
dash-dns-title = DNS de l'hôte pour l'invité
dash-dns-mode-off = Désactivé
dash-dns-mode-system = Système
dash-dns-mode-doh = DoH
dash-dns-badge-active = DNS actif
dash-dns-badge-stale = DNS obsolète
dash-dns-badge-pending = DNS en attente
dash-dns-badge-off = DNS désactivé
dash-dns-badge-still-active = DNS encore actif
dash-dns-stale-hint = Le proxy DNS de l'invité fonctionne, mais son binaire ou sa configuration est antérieur à l'application actuelle — réappliquez-le dans l'invité.
dash-dns-still-active-hint = Le DNS de l'hôte est désactivé ici, mais le proxy de l'invité fonctionne encore — exécutez la commande de désactivation dans l'invité pour l'arrêter.
dash-dns-pending-hint = Le DNS de l'hôte est activé, mais le proxy de l'invité ne s'est pas encore signalé actif — appliquez-le dans l'invité si ce n'est pas déjà fait.
dash-dns-off-hint = L'invité résout les noms lui-même ; l'hôte n'est pas sollicité.
dash-dns-endpoint = Point de terminaison DoH
dash-dns-preset-cloudflare = Cloudflare
dash-dns-preset-google = Google
dash-dns-preset-alidns = AliDNS
dash-dns-preset-custom = Personnalisé
dash-dns-save-endpoint = Enregistrer le point de terminaison
dash-dns-test = Tester la résolution
dash-dns-copy-apply = Copier la commande d'application
dash-dns-copy-disable = Copier la commande de désactivation
dash-dns-saved = Paramètres DNS enregistrés
dash-dns-saved-log = Configuration DNS de l'hôte enregistrée dans vm.toml.
dash-dns-not-saved = Impossible d'enregistrer les paramètres DNS : { $error }
dash-dns-endpoint-invalid = Point de terminaison DNS non enregistré : { $error }
dash-dns-test-failed = Échec de la résolution DNS de test : { $error }
dash-bridge-running = Pont en fonctionnement
dash-bridge-starts = Le pont démarre avec la VM
dash-clip-active = Synchronisation du presse-papiers active
dash-ime-active = Pont IME actif
dash-ime-active-hint = Le texte IME Windows part directement vers l’invité.
dash-ime-needs-agent = Pont IME activé, mais l’agent invité n’est pas encore connecté
dash-ime-hint = Vous tapez en japonais ou en russe avec un IME ? Activez le pont IME dans les Réglages (Affichage).
dash-clip-active-hint = Copiez d'un côté : le texte apparaît de l'autre.
dash-clip-needs-setup = Le presse-papiers nécessite une configuration unique du système invité
dash-clip-setup-hint = Exécutez une fois la commande ci-dessous dans le Terminal du système invité. Ensuite, le texte copié et collé se synchronise automatiquement dans les deux sens.
dash-clip-stopped-hint = La synchronisation du presse-papiers démarre avec la VM ; la commande de configuration unique du système invité se trouve ci-dessous.
dash-clip-off = Presse-papiers désactivé
dash-agent-outdated = Agent invité obsolète : l'invité signale { $reported }, le lanceur contient { $expected }
dash-agent-legacy = L'agent invité est l'ancienne compilation shell
dash-agent-reinstall = Réinstaller l'agent invité
dash-clip-summary = Presse-papiers : { $detail }
dash-tools-intro = Synchronisation du presse-papiers et transfert de fichiers par le réseau privé du système invité.
dash-tools-clipboard = Presse-papiers
dash-copy-command = Copier la commande
dash-guest-network = Réseau du système invité
dash-kv-frontmost = App au premier plan
dash-kv-guest-windows = Fenêtres du système invité
dash-tools-share-title = Dossier partagé
dash-kv-on-this-pc = Sur cet ordinateur
dash-share-mount-note = Monté dans macOS sur ~/ReimsShare.
dash-kv-incoming = Entrants
dash-share-incoming-note = Dans macOS, ils apparaissent dans ~/ReimsShare/incoming.
dash-open-share = Ouvrir le dossier partagé
dash-open-incoming = Ouvrir le dossier entrant
dash-send-to-guest = Envoyer à l'app invitée au premier plan
dash-send-to-guest-picker = Choisir les fichiers à envoyer
dash-kv-guest-url = URL du système invité
dash-bridge-portal-note = Portail du pont au sein de macOS (presse-papiers et fichiers).
dash-kv-dav = Adresse WebDAV sous macOS
dash-dav-note = Adresse du dossier partagé sous macOS ; l'agent du système invité le monte automatiquement.
dash-tools-eyebrow = Outils du système invité
dash-tools-title = Fichiers et presse-papiers
dash-insp-no-vm-toml = aucun vm.toml trouvé
dash-insp-cpu = { $l } logiques / { $p } physiques
dash-insp-not-sampled = pas encore mesuré
dash-insp-qmp-no-reply = pas encore de réponse
dash-insp-qmp-not-queried = pas encore interrogé
act-yes = oui
act-no = non
dash-kv-graphics = Graphiques
dash-kv-disk = Disque
dash-kv-cpu = CPU
dash-kv-qmp = QMP
dash-kv-suspended = Suspendue
dash-insp-eyebrow = Inspecteur
dash-insp-title = Détails de la session
dash-log-hide = Masquer le journal du lanceur
dash-log-show = Afficher le journal du lanceur
dash-log-empty = Aucune entrée pour l'instant.
dash-log-pause = Mettre en pause
dash-log-resume = Reprendre
dash-log-latest = Dernière
dash-log-title = Journal du lanceur
dash-log-tab-app = App
dash-log-tab-qemu = QEMU
dash-log-tab-serial = Série
dash-log-search-placeholder = Rechercher dans le journal…
dash-log-errors-only = Erreurs uniquement
dash-log-matches =
    { $count ->
        [one] { $count } correspondance
       *[other] { $count } correspondances
    }
dash-log-match-prev = Correspondance précédente
dash-log-match-next = Correspondance suivante
dash-log-copy-visible = Copier le visible
dash-log-copy-all = Tout copier
dash-log-refresh = Actualiser
dash-log-export = Exporter les diagnostics
dash-log-empty-app = Aucune entrée pour l'instant.
dash-log-empty-qemu = Aucun journal QEMU pour l'instant.
dash-log-empty-serial = Aucun journal série pour l'instant.
dash-log-truncated = Journal tronqué — les anciennes lignes ont été supprimées.
dash-log-showing-last = Affichage des { $shown } dernières lignes sur { $total }.
dash-log-vm-launch = Lancement de la VM
dash-log-unseen =
    { $count ->
        [one] 1 erreur non vue
       *[other] { $count } erreurs non vues
    }
dash-log-large-copy-title = Copier un gros journal ?
dash-log-large-copy-body =
    { $count ->
        [one] Ce texte de journal est volumineux (1 ligne). Le copier place tout le texte dans le presse-papiers.
       *[other] Ce texte de journal est volumineux ({ $count } lignes). Le copier place tout le texte dans le presse-papiers.
    }
dash-log-large-copy-anyway = Copier quand même
dash-log-resize-hint = Glisser pour redimensionner ; double-clic pour la hauteur par défaut.
diag-export-title = Archive de diagnostic exportée
diag-export-running = Export des diagnostics…
diag-export-host = Vérifications de l'hôte (Doctor)
diag-export-log = Signatures dans les journaux
diag-export-files = Fichiers inclus
diag-export-summary = Résumé
diag-export-checklist = Avant l'envoi
diag-export-check-attach = Joignez l'archive .zip exportée telle quelle.
diag-export-check-steps = Décrivez les étapes qui reproduisent le problème.
diag-export-check-vmjson = Le vm.json dans l'archive est déjà expurgé (secrets masqués).
diag-export-check-secrets = Ne joignez pas settings.toml ni les jetons séparément.
diagfinding-gpu-device-lost-title = Appareil graphique perdu
diagfinding-gpu-device-lost-desc = L'appareil graphique a signalé une erreur de perte d'appareil et ne répond plus. Redémarrer la machine virtuelle résout souvent une perte ponctuelle.
diagfinding-gpu-vulkan-floor-title = Aucun appareil graphique adapté
diagfinding-gpu-vulkan-floor-desc = Aucun GPU physique ni pilote ne répondait aux exigences minimales de Vulkan, l'affichage n'a donc pas pu démarrer correctement.
diagfinding-whpx-unavailable-title = Accélération matérielle indisponible
diagfinding-whpx-unavailable-desc = Windows a signalé l'hyperviseur WHPX indisponible, l'accélération matérielle de la virtualisation ne peut donc pas être utilisée.
diagfinding-qmp-closed-title = Canal de contrôle fermé
diagfinding-qmp-closed-desc = Le canal de contrôle QMP s'est fermé pendant l'utilisation de la machine virtuelle, ce qui peut interrompre le démarrage, l'arrêt ou l'aperçu.
diagfinding-host-memory-limit-title = Limite de mémoire hôte atteinte
diagfinding-host-memory-limit-desc = Une allocation a été refusée au-delà de la limite de mémoire hôte de la machine virtuelle, dérivée de la RAM invitée. Augmenter la RAM de la machine virtuelle augmente la limite.
diagfinding-low-memory-hint-title = Mémoire insuffisante dans les journaux
diagfinding-low-memory-hint-desc = Les journaux mentionnent un manque de mémoire ou des échecs d'allocation. Fermer des applications gourmandes en mémoire sur l'hôte ou augmenter la RAM de la machine virtuelle peut aider.
diag-export-copy-summary = Copier le résumé
diag-export-copy-path = Copier le chemin de l'archive
diag-export-show-folder = Afficher le dossier des rapports
diag-export-no-log-findings = Aucune signature connue dans les journaux.
diag-export-host-ok = Les vérifications de l'hôte semblent correctes — aucun blocage ni avertissement.
dash-preview-waiting = En attente de la première image en direct…
dash-preview-stopped-tip = La VM est arrêtée
dash-preview-no-frame = Aucune image en direct pour l'instant
dash-preview-error = Aperçu indisponible : { $error }
dash-preview-live = Aperçu en direct · capture d'écran QMP
dash-preview-last = Dernière image · conservée lorsque la VM est arrêtée
dash-preview-starts = Dernière image · s'affiche au démarrage de la VM
dash-preview-title = Aperçu en direct

# --- Catalog line ---

catalog-line = { $id } · { $size } · macOS { $range }
engine-built-label = { $name } du { $date }
cfg-image-browse = Parcourir…
cfg-fwd-ssh-tip = Sûr : accessible uniquement depuis ce PC via 127.0.0.1 — rien n'est exposé sur votre réseau. SSH vers l'invité depuis l'hôte.
cfg-fwd-smb-tip = Permet aux autres appareils de votre réseau d'accéder aux dossiers partagés ReimsShare (partage de fichiers).
cfg-fwd-screen-tip = Permet aux autres appareils de votre réseau de voir et de contrôler l'écran de l'invité (Partage d'écran).
doctor-engine-after-choice = Moteur : revérifié après le choix du moteur à l'étape suivante — rien à corriger pour l'instant sur une installation fraîche.
month-1 = janv.
month-2 = févr.
month-3 = mars
month-4 = avr.
month-5 = mai
month-6 = juin
month-7 = juil.
month-8 = août
month-9 = sept.
month-10 = oct.
month-11 = nov.
month-12 = déc.

# --- Host fixes (localized at display by code/variant/params) ---

fix-whpx-title = Windows Hypervisor Platform
fix-whpx-done = Déjà activé. Les VM fonctionnent avec WHPX.
fix-whpx-pending = Windows demandera les droits administrateur ; redémarrez après l'activation.
fix-tap-windows-title = Pilote de paquets TAP-Windows
fix-tap-windows-done = Un pilote de capture est déjà installé. Le réseau en mode pont peut capturer les trames.
fix-tap-windows-pending = Installe le pilote TAP-Windows en silence (préparation du pilote, création de l'adaptateur et liaison avec l'adaptateur physique ; droits d'administrateur demandés une fois) ; aucun assistant d'installation.
help-tap-windows-title = Installer le pilote de paquets TAP-Windows
help-tap-windows-description = Le mode réseau pont capture les trames de l'adaptateur physique via un pilote de paquets (Npcap ou TAP-Windows). Sans lui, les VM en mode pont refusent de démarrer (les modes NAT et désactivé ne sont pas affectés). La correction installe le pilote TAP-Windows en silence depuis la copie fournie avec le lanceur et relie l'adaptateur au physique automatiquement (une invite d'administrateur au plus tard au premier démarrage en mode pont).
help-tap-windows-step-1 = Appuyez sur Installer TAP-Windows (dans Doctor ou dans la section pont de l'assistant) et confirmez l'invite d'administrateur Windows.
help-tap-windows-step-2 = Une fois terminé, relancez les vérifications. Les VM en mode pont avec adaptateur TAP atteindront alors le réseau local directement à pleine vitesse filaire — téléchargements de l'installateur ≈4× plus rapides qu'avec le NAT, mesuré.
help-tap-windows-doc-1 = TAP-Windows en amont (OpenVPN)
net-tap-install = Installer le pilote TAP-Windows
net-tap-speed-note = TAP direct : téléchargements de l'installateur macOS ≈4× plus rapides qu'avec le NAT, mesurés sur l'hôte de référence (~210 Mo/min contre ~50 Mo/min de croissance du disque pendant la copie de la charge utile).
fix-hyperv-hypervisor-title = Microsoft Hyper-V Hypervisor
fix-hyperv-hypervisor-done = Déjà activé. WHPX dispose de son hyperviseur.
fix-hyperv-hypervisor-pending = Windows demandera les droits administrateur ; redémarrez après l'activation.
fix-udmabuf-title = Charger le module udmabuf
fix-udmabuf-detail = La mémoire de l'invité atteint le GPU via /dev/udmabuf ; sans lui, l'invité peut échouer en résolution 4K.
fix-kvm-title = Ajouter cet utilisateur à kvm
fix-kvm-detail = Reconnectez-vous après ce changement pour accéder à /dev/kvm.
fix-kvm-ignore-msrs-title = Activer kvm.ignore_msrs
fix-kvm-ignore-msrs-detail = kvm.ignore_msrs est désactivé : le passthrough USB peut échouer lorsque le noyau rencontre un MSR qu'il ne gère pas. Le correctif écrit Y dans le paramètre du module et persiste options kvm ignore_msrs=Y dans modprobe.d.
fix-vm-max-map-count-title = Augmenter vm.max_map_count
fix-vm-max-map-count-detail = Valeur actuelle { $current } ; il faut au moins { $want } : sur un GPU NVIDIA, les vues de l'invité sont copiées sinon.
fix-lru-gen-min-ttl-ms-title = Désactiver la protection MGLRU
fix-lru-gen-min-ttl-ms-detail = min_ttl_ms vaut { $value } : le noyau peut terminer QEMU même avec de la RAM encore libre. La valeur 0 désactive la protection.
fix-usb-title = Règle de passthrough USB
fix-usb-detail = Permet à QEMU d'ouvrir les périphériques USB de l'hôte sans privilèges root ; une reconnexion ou un rebranchement est nécessaire.
fix-raw-disks-title = Règle d'accès aux disques bruts
fix-raw-disks-detail = Permet à QEMU d'ouvrir les disques bruts sans root : ajoute votre compte au groupe disk et installe une règle udev pour les périphériques de disque. Reconnectez-vous après l'application.
fix-bridge-prepare-title = Créer le pont reimsbr0
fix-bridge-prepare-detail = Crée le pont noyau vide reimsbr0 auquel les VM en mode pont sous Linux attachent leur périphérique TAP. Au premier démarrage, la VM rattache sa liaison choisie à ce pont une seule fois. Nécessite iproute2 (la commande ip).
fix-restart-title = Redémarrer l'ordinateur
fix-restart-detail = Redémarrez pour que les nouveaux réglages de l'hôte prennent effet.

# --- Toast finish ---

toast-done = { $label } — terminé
toast-failed = { $label } — échec
toast-action-review = Voir
toast-action-reinstall = Réinstaller
toast-dismiss = Fermer la notification
act-completed-in = Terminé en { $ms } ms

# --- Tray ---

tray-open = Ouvrir Reims Studio
tray-quit = Quitter
tray-state-running = En cours
tray-state-stopped = Arrêtée
tray-state-suspended = Suspendue
tray-state-busy = Occupée
tray-screenshot = Capture d’écran

# --- Fix-help modal entries ---

help-generic-title = Comment corriger ce constat
help-generic-description = Ce contrôle nécessite un changement hors du lanceur. Suivez la description affichée avec le constat.
help-generic-step-1 = Lisez attentivement le texte du constat ci-dessus.
help-generic-step-2 = Appliquez le changement recommandé sur l'hôte.
help-generic-step-3 = Appuyez sur Relancer les vérifications dans Doctor pour vérifier le résultat.
help-generic-doc-1 = Scripts d'installation du projet d'origine
help-virtualization-title = Activer la virtualisation matérielle
help-virtualization-description = VT-x (Intel) ou AMD-V/SVM doivent être activés dans le micrologiciel de l'ordinateur. Reims Studio ne peut pas modifier les réglages du micrologiciel pour vous.
help-virtualization-step-1 = Enregistrez votre travail, puis redémarrez l'ordinateur.
help-virtualization-step-2 = Entrez dans la configuration du micrologiciel avec Suppr, F2, F10 ou Échap à l'apparition du premier écran de démarrage.
help-virtualization-step-3 = Trouvez Advanced / CPU Configuration / Northbridge et activez Intel Virtualization Technology (VT-x) ou AMD-V / SVM.
help-virtualization-step-4 = Enregistrez et quittez. Laissez le PC démarrer normalement.
help-virtualization-step-5 = Rouvrez Reims Studio et appuyez sur Relancer les vérifications dans Doctor.
help-virtualization-doc-1 = Microsoft : activer la virtualisation
help-virtualization-doc-2 = Intel : article de support VT-x
help-virtualization-doc-3 = AMD : AMD-V
help-whpx-title = Activer Windows Hypervisor Platform
help-whpx-description = WHPX est la fonction que Windows utilise pour exécuter les VM QEMU. Le lanceur peut l'activer, mais Windows demandera les droits administrateur et un redémarrage sera nécessaire.
help-whpx-step-1 = Appuyez sur Appliquer le correctif sous ce constat.
help-whpx-step-2 = Confirmez l'invite administrateur Windows (UAC). Reims Studio n'élève jamais les privilèges en silence.
help-whpx-step-3 = Quand le lanceur propose Redémarrer l'ordinateur, cliquez deux fois pour confirmer, ou redémarrez Windows vous-même.
help-whpx-step-4 = Après le redémarrage, ouvrez Reims Studio et appuyez sur Relancer les vérifications.
help-whpx-doc-1 = Microsoft : aperçu de l'API WHPX
help-whpx-doc-2 = Microsoft : activer Hyper-V
help-whpx-doc-3 = install.ps1 du projet d'origine (référence)
help-hyperv-hypervisor-title = Activer Microsoft Hyper-V Hypervisor
help-hyperv-hypervisor-description = WHPX s'exécute sur l'hyperviseur Microsoft Hyper-V Hypervisor lui-même, donc Windows Hypervisor Platform seul ne suffit pas. Le lanceur peut activer les deux, mais Windows demandera les droits administrateur et un redémarrage sera nécessaire.
help-hyperv-hypervisor-step-1 = Appuyez sur Appliquer le correctif sous ce constat.
help-hyperv-hypervisor-step-2 = Confirmez l'invite administrateur Windows (UAC). Reims Studio n'élève jamais les privilèges en silence.
help-hyperv-hypervisor-step-3 = Quand le lanceur propose Redémarrer l'ordinateur, cliquez deux fois pour confirmer, ou redémarrez Windows vous-même.
help-hyperv-hypervisor-step-4 = Après le redémarrage, ouvrez Reims Studio et appuyez sur Relancer les vérifications.
help-hyperv-hypervisor-doc-1 = Microsoft : aperçu de l'API WHPX
help-hyperv-hypervisor-doc-2 = Microsoft : activer Hyper-V
help-vulkan-title = Installer un pilote GPU compatible Vulkan
help-vulkan-description = L'invité génère l'image grâce au pilote Vulkan de votre GPU. Sans lui, la VM n'a rien avec quoi dessiner.
help-vulkan-step-1 = Installez le pilote le plus récent de NVIDIA, AMD ou Intel pour votre GPU.
help-vulkan-step-2 = Redémarrez si l'installateur le demande.
help-vulkan-step-3 = Facultatif : installez le SDK Vulkan pour obtenir vulkaninfo, qui permet à Doctor de lister vos GPU.
help-vulkan-step-4 = Appuyez sur Relancer les vérifications dans Doctor. Si seul l'outil vulkaninfo manque, ce n'est plus une erreur.
help-vulkan-doc-1 = Khronos : SDK Vulkan
help-vulkan-doc-2 = Base de données du matériel compatible Vulkan
help-vulkan-doc-3 = install-ctl.sh du projet d'origine (référence)
help-udmabuf-title = Charger le module noyau udmabuf
help-udmabuf-description = La mémoire de l'invité atteint le GPU via /dev/udmabuf. Sans lui, l'invité peut planter en 4K.
help-udmabuf-step-1 = Cliquez sur Appliquer le correctif sous ce constat.
help-udmabuf-step-2 = Si /dev/udmabuf manque toujours, redémarrez le PC puis cliquez sur Relancer les vérifications.
help-kvm-title = Accéder à /dev/kvm
help-kvm-description = Le groupe kvm donne accès au périphérique de virtualisation matérielle. Sans lui, la VM refuse de démarrer ou tourne très lentement.
help-kvm-step-1 = Cliquez sur Appliquer le correctif pour ajouter votre utilisateur au groupe kvm.
help-kvm-step-2 = Déconnectez-vous puis reconnectez-vous (ou redémarrez), puis cliquez sur Relancer les vérifications.
help-vm-max-map-count-title = Augmenter vm.max_map_count
help-vm-max-map-count-description = Les mappages mémoire de l'invité exigent un map count plus élevé, surtout avec un GPU NVIDIA.
help-vm-max-map-count-step-1 = Cliquez sur Appliquer le correctif : la valeur est augmentée maintenant et conservée dans /etc/sysctl.d pour le prochain démarrage.
help-vm-max-map-count-step-2 = Cliquez sur Relancer les vérifications dans Doctor pour vérifier la nouvelle valeur.
help-lru-gen-min-ttl-ms-title = Désactiver la protection MGLRU contre le thrashing
help-lru-gen-min-ttl-ms-description = Un min_ttl_ms non nul permet au noyau de récupérer la mémoire de QEMU même quand de la RAM reste libre, ce qui peut tuer la VM.
help-lru-gen-min-ttl-ms-step-1 = Cliquez sur Appliquer le correctif pour le mettre à 0 et le conserver via tmpfiles.
help-lru-gen-min-ttl-ms-step-2 = Cliquez sur Relancer les vérifications dans Doctor pour vérifier le changement.
help-kvm-ignore-msrs-title = Activer kvm.ignore_msrs
help-kvm-ignore-msrs-description = Avec kvm.ignore_msrs désactivé, le noyau refuse les accès MSR qu'il ne gère pas, ce qui peut faire échouer le passthrough USB.
help-kvm-ignore-msrs-step-1 = Cliquez sur Appliquer le correctif pour écrire Y dans /sys/module/kvm/parameters/ignore_msrs et persister options kvm ignore_msrs=Y dans /etc/modprobe.d/reims-studio-kvm-ignore-msrs.conf.
help-kvm-ignore-msrs-step-2 = Cliquez sur Relancer les vérifications dans Doctor pour vérifier le changement.
help-usb-title = Configurer le passthrough USB sur l'hôte
help-usb-description = Sous Linux, une règle udev permet à QEMU d'ouvrir les périphériques USB de l'hôte sans root. Sous Windows, installez UsbDk ou associez le périphérique au pilote WinUSB (par exemple avec Zadig) ; sans l'un de ces éléments, QEMU ne pourra pas ouvrir le périphérique.
help-usb-step-1 = Sous Linux, cliquez sur Appliquer le correctif pour écrire la règle udev et recharger udev. Sous Windows, installez UsbDk ou utilisez Zadig pour associer le périphérique à WinUSB.
help-usb-step-2 = Rebranchez le périphérique ou reconnectez-vous, puis cliquez sur Relancer les vérifications.
help-raw-disks-title = Ouvrir les disques bruts pour le passthrough sous Linux
help-raw-disks-description = QEMU a besoin d'un accès en lecture et écriture au périphérique de disque brut. Sous Linux, cet accès vient du groupe disk et d'une règle udev ; sans eux, le périphérique reste fermé et aucun disque brut ne peut être proposé.
help-raw-disks-step-1 = Appuyez sur Appliquer le correctif : votre compte est ajouté au groupe disk et la règle udev pour les périphériques de disque est installée et rechargée.
help-raw-disks-step-2 = Reconnectez-vous (ou redémarrez), puis appuyez sur Relancer les vérifications dans Doctor.
help-bridge-prepare-title = Préparer le réseau pont sous Linux
help-bridge-prepare-description = En mode pont sous Linux, la NIC invitée se connecte à un périphérique TAP du noyau sur un pont hôte ; l'hôte a donc besoin d'iproute2, /dev/net/tun et d'une interface pont. Sans eux, une VM en pont ne démarrera pas (NAT et désactivé fonctionnent).
help-bridge-prepare-step-1 = Appuyez sur Appliquer le correctif : le pont vide reimsbr0 est créé et activé (une demande d'élévation).
help-bridge-prepare-step-2 = Puis démarrez la VM en pont : son périphérique TAP et la liaison choisie rejoignent reimsbr0 automatiquement au premier démarrage.
help-restart-title = Redémarrer l'ordinateur
help-restart-description = Certains changements de l'hôte ne prennent effet qu'après un redémarrage.
help-restart-step-1 = Enregistrez votre travail et fermez les programmes ouverts.
help-restart-step-2 = Cliquez sur Redémarrer l'ordinateur (deux fois pour confirmer), puis rouvrez Reims Studio.
guest-window-wayland-unavailable = Les options de fenêtre de l'invité ne peuvent pas fonctionner dans une session Wayland native : Wayland n'expose pas les fenêtres des autres applications. Connectez-vous en X11 ou XWayland pour utiliser le mode sans bordure ou le verrouillage du rapport d'aspect.

# --- About page ---

about-title = macOS sur Windows et Linux
about-body = Un lanceur portable pour exécuter macOS dans QEMU avec OpenCore, un pont pour le presse-papiers du système invité et un aperçu d'écran en direct. Sans installateur ni clés de registre : tout se trouve dans le dossier situé à côté de l'exécutable.
about-install-eyebrow = Installation
about-install-title = Ce dossier portable
about-meta-paths = chemins
about-kv-root = Racine
about-kv-settings = Réglages
about-kv-vm-state = État de la VM
about-kv-bridge = Pont
about-bridge-healthy = opérationnel
about-bridge-unreachable = injoignable
about-bridge-not-running = arrêté
about-kv-suspend = Suspension
about-suspend-supported = prise en charge par ce moteur
about-suspend-not-supported = non prise en charge par ce moteur
about-kv-theme = Thème
about-open-folder = Ouvrir le dossier portable
about-copy-diagnostics = Copier le diagnostic
about-export-diagnostics = Exporter l'archive de diagnostic
act-export-diagnostics-done = Archive de diagnostic enregistrée dans { $path }
act-export-diagnostics-failed = Impossible d'exporter le diagnostic : { $error }
act-drop-too-many = Le dossier déposé contient trop de fichiers (limite : { $limit } fichiers)
act-drop-too-large = Le fichier déposé est trop volumineux pour être envoyé à l'invité : { $path }
act-guest-files-delivered-log = Fichiers de l’invité livrés dans { $path }
act-clipboard-files-applied-log =
    Fichiers du presse-papiers de l'invité copiés dans le presse-papiers de l'hôte ({ $count ->
        [one] { $count } fichier dans { $path }
        *[other] { $count } fichiers dans { $path }
    })
act-clipboard-files-staged = Fichiers de l'invité enregistrés dans { $path }
act-clipboard-files-not-applied = Impossible de copier les fichiers de l'invité dans le presse-papiers de l'hôte ; une nouvelle tentative suivra (enregistrés dans { $path })
act-clipboard-text-not-applied = Impossible de copier le texte de l'invité dans le presse-papiers de l'hôte ; une nouvelle tentative suivra ({ $error })
act-clipboard-text-skipped = Le texte de l'invité n'a pas pu être placé dans le presse-papiers de l'hôte après { $attempts } tentatives ; il est ignoré pour laisser passer le contenu suivant
act-clipboard-image-applied-log = Image du presse-papiers de l'invité copiée dans le presse-papiers de l'hôte
act-clipboard-image-not-applied = Impossible de copier l'image de l'invité dans le presse-papiers de l'hôte
act-clipboard-image-staged = Image de l'invité enregistrée dans { $path } (la copie d'images dans le presse-papiers de l'hôte n'est pas disponible ici)
settings-display-eyebrow = Affichage et partage
settings-display-title = Affichage de l'invité et presse-papiers
cfg-display-title = Affichage et presse-papiers
cfg-display-lock-aspect = Verrouiller le rapport d'aspect de la fenêtre
cfg-display-lock-aspect-note = La fenêtre de l'invité conserve la forme de sa résolution par pas entiers ; elle s'ouvre à 1080px de haut au maximum, donc un 3840x2160 ou 2560x1440 verrouillé s'ouvre en 1920x1080 ; ce réglage s'applique au prochain démarrage.
cfg-display-lock-aspect-fallback = La forme de cette résolution exige des pas plus grands que ceux permis par le moteur : le verrouillage se rabat alors sur l'ajustement de la fenêtre ; la forme valide la plus proche est { $shape }.
cfg-resolution-shape-note = Avec « Verrouiller le rapport d’aspect de la fenêtre » activé, la fenêtre s’ouvre dans cette forme par pas entiers, au plus 1080px de haut : un 3840x2160 ou 2560x1440 verrouillé s’ouvre en 1920x1080. Sans verrouillage, la taille choisie est utilisée exactement.
cfg-display-count = Écrans
cfg-display-count-note = Chaque écran utilise la même résolution pour le moment ; le nombre s'applique au prochain démarrage.
cfg-display-auto-res = Résolution automatique d'après l'écran cible
cfg-display-auto-res-note = Adapte la résolution de l'invité à l'écran choisi à chaque démarrage ; le sélecteur de résolution reste l'option de repli.
cfg-display-borderless = Fenêtre de l'invité sans bordure
cfg-display-borderless-note = Masque le cadre de la fenêtre de l'invité pendant que la VM fonctionne ; le cadre est restauré à l'arrêt de la VM.
cfg-display-host-drop = Envoyer à l'invité les fichiers glissés sur sa fenêtre
cfg-display-host-drop-note = Les fichiers glissés sur la fenêtre du moteur sont remis à l'invité sous forme de glisser natif à la position du pointeur ; s'applique au prochain démarrage.
cfg-display-host-drop-unsupported = Le moteur installé ne prend pas en charge le glisser natif depuis l'hôte — mettez à jour le moteur pour l'utiliser.
cfg-display-ime-bridge = Pont IME Windows
cfg-display-ime-bridge-note = Envoie le texte composé avec un IME Windows (CJK, emoji, voix) directement à l’invité au lieu de la fenêtre QEMU. Nécessite l’agent invité ; un crochet clavier de bas niveau est installé pendant l’exécution de la VM.
cfg-display-ime-bridge-windows-only = Windows uniquement.
cfg-fullscreen-hotkey = Raccourci plein écran
cfg-fullscreen-hotkey-note = Tant que la fenêtre de l'invité a le focus, ce raccourci bascule le plein écran (Windows uniquement ; sous Linux, aucun raccourci global n'est encore enregistré). Il n'envoie jamais de touches à l'invité. Échap quitte également le plein écran tant que la fenêtre de l'invité a le focus (Windows uniquement), afin qu'un invité plein écran sur un seul moniteur ne devienne jamais un piège.
cfg-fullscreen-hotkey-invalid = Ce raccourci est invalide ou réservé par Windows (un modificateur est requis, sauf pour F1-F12).
cfg-fullscreen-hotkey-windows-only = Le raccourci plein écran ne fonctionne que sous Windows.
settings-clipboard-eyebrow = Presse-papiers
settings-clipboard-title = Politique de synchronisation du presse-papiers
cfg-clipboard-enabled = Synchronisation du presse-papiers activée
cfg-clipboard-enabled-note = Désactivée, aucun contenu ne transite entre l’hôte et l’invité, dans aucun sens.
cfg-clipboard-direction = Direction
cfg-clipboard-direction-bidirectional = Les deux directions
cfg-clipboard-direction-host-to-guest = Hôte → invité
cfg-clipboard-direction-guest-to-host = Invité → hôte
cfg-clipboard-text = Synchroniser le texte
cfg-clipboard-text-note = Copie le texte brut entre les presse-papiers de l’hôte et de l’invité.
cfg-clipboard-files = Synchroniser les fichiers
cfg-clipboard-files-note = Copie les fichiers entre les presse-papiers de l’hôte et de l’invité, pas seulement le texte.
cfg-clipboard-images = Synchroniser les images
cfg-clipboard-images-note = Copie les images PNG entre les presse-papiers de l’hôte et de l’invité, pas seulement le texte.
settings-shared-title = Dossiers partagés supplémentaires
settings-vm-eyebrow = Machine
settings-vm-title = Taille et périphériques de la VM
settings-vm-ram = RAM (Mio)
settings-vm-vcpus = vCPU
settings-vm-save-sizing = Enregistrer la taille
settings-vm-disk-controller = Contrôleur de disque
cfg-disk-controller-nvme = NVMe
cfg-disk-controller-ahci = SATA (AHCI)
settings-vm-graphics = Graphiques
settings-vm-graphics-reims = reims-vgpu (accéléré)
settings-vm-graphics-svga = VMware SVGA (mode sans échec)
settings-vm-graphics-lavapipe = Lavapipe (diagnostic)
settings-vm-graphics-lavapipe-note = Lavapipe est un mode de diagnostic enregistré dans vm.toml. Il ne peut pas être sélectionné ici : reims-ctl n'a pas de valeur graphique pour lui, la VM démarrée utilise donc le périphérique par défaut du moteur. Choisissez Reims ou le mode sans échec pour changer le mode enregistré.
settings-vm-resolution = Résolution
settings-vm-audio = Audio (périphériques sonores)
settings-vm-audio-note = Deux périphériques sonores virtio : un haut-parleur et un microphone. S'applique au prochain démarrage.
settings-vm-next-start = Les changements s'appliquent au prochain démarrage. Le contrôleur de disque ne peut changer que sans installateur attaché.
settings-shared-default = Seul le dossier ReimsShare par défaut est partagé.
settings-shared-readonly = lecture seule
act-display-saved = Réglages d'affichage enregistrés
act-display-saved-log = Réglages d'affichage enregistrés dans vm.toml.
act-ime-hook-started-log = Crochet du pont IME Windows installé.
act-ime-hook-failed-log = Échec de l’installation du crochet du pont IME Windows : { $error }
act-ime-dispatch-dropped-log = Le pont IME a abandonné { $count } phrase(s) : le transport invité était indisponible.
act-display-not-saved = Impossible d'enregistrer les réglages d'affichage : { $error }
act-display-save-failed-log = Échec de l'enregistrement des réglages d'affichage.
act-clipboard-policy-saved = Politique du presse-papiers enregistrée
act-clipboard-policy-saved-log = Politique du presse-papiers enregistrée dans vm.toml.
act-clipboard-policy-not-saved = Impossible d’enregistrer la politique du presse-papiers : { $error }
act-vm-sizing-saved = Taille de la VM enregistrée — elle s'applique au prochain démarrage.
act-vm-sizing-saved-log = Taille de la VM enregistrée dans vm.toml.
act-vm-sizing-not-saved = Impossible d'enregistrer la taille de la VM : { $error }
act-vm-disk-bus-saved = Contrôleur de disque enregistré — il s'applique au prochain démarrage.
act-vm-disk-bus-saved-log = Contrôleur de disque enregistré dans vm.toml.
act-vm-disk-bus-not-saved = Impossible d'enregistrer le contrôleur de disque : { $error }
act-vm-disk-bus-installer = Éjectez l'installateur avant de changer de contrôleur de disque.
act-vm-graphics-saved = Mode graphique enregistré — il s'applique au prochain démarrage.
act-vm-graphics-saved-log = Mode graphique enregistré dans vm.toml.
act-vm-graphics-not-saved = Impossible d'enregistrer le mode graphique : { $error }
act-vm-audio-saved = Réglage audio enregistré — il s'applique au prochain démarrage.
act-vm-audio-saved-log = Réglage audio enregistré dans vm.toml.
act-vm-audio-not-saved = Impossible d'enregistrer le réglage audio : { $error }
act-vm-resolution-saved = Résolution enregistrée — elle s'applique au prochain démarrage.
act-vm-resolution-saved-log = Résolution enregistrée dans vm.toml.
act-vm-resolution-not-saved = Impossible d'enregistrer la résolution : { $error }
act-applies-next-start = S'applique au prochain démarrage de la VM
act-importing-disk = Import du disque existant…
act-importing-disk-desc = Conversion du disque en qcow2 dans le dossier de la VM.
act-cancelling-import = Annulation de l'import du disque…
act-disk-import-failed = L'import du disque n'a pas abouti
act-disk-import-failed-status = Échec de l'import du disque : { $error }
act-disk-import-failed-log = Échec de l'import du disque : { $error }
act-bridge-agent-prepare-failed-log = Impossible de mettre à jour les fichiers de l'agent invité : { $error }
act-bridge-folders-log = Impossible de mettre à jour le manifeste des dossiers partagés pour l'agent invité : { $error }
about-no-engine = Aucun moteur sélectionné
about-diagnostics =
    Reims Studio { $version }
    hôte : { $host } ({ $arch })
    dossier portable : { $root }
    moteur : { $engine }
    VM : { $vm }
    RAM : { $ram } Mio · vCPU : { $vcpus }
    suspension possible : { $suspend }
about-hl-eyebrow = Ce que vous pouvez faire
about-hl-title = Points forts
about-meta-features = fonctionnalités
about-hl-lifecycle = Cycle de vie de la VM
about-hl-lifecycle-desc = Démarrer, arrêter, suspendre et reprendre via le reims-ctl intégré ; le lanceur ne construit jamais sa propre commande QEMU.
about-hl-snapshots = Instantanés
about-hl-snapshots-desc = Points de restauration internes du disque, avec un tableau indiquant les dates, une confirmation de restauration et un compactage QCOW2 sur place.
about-hl-guest-tools = Outils du système invité
about-hl-guest-tools-desc = Synchronisation bidirectionnelle du presse-papiers et dossier partagé WebDAV monté sous macOS à l'emplacement ~/ReimsShare ; déposez des fichiers sur cette fenêtre pour les envoyer.
about-hl-diagnostics = Diagnostic
about-hl-diagnostics-desc = Captures d'écran QMP en temps réel, vérifications de l'hôte avec correctifs guidés et un diagnostic copiable pour les rapports d'erreurs.
about-hl-portable = Portable
about-hl-portable-desc = Sans installateur ni clés de registre : moteurs, VM, réglages et caches sont stockés dans ce dossier et se déplacent avec lui.
about-docs-eyebrow = Documentation
about-docs-title = Guides dans ce dépôt
about-meta-docs = docs
about-docs-body = Démarrage rapide, architecture, compilations des moteurs et dépannage : les mêmes pages vers lesquelles les autres écrans renvoient, réunies au même endroit.
about-doc-quick-start = Démarrage rapide
about-doc-architecture = Architecture
about-doc-engine-builds = Compilations des moteurs
about-doc-troubleshooting = Dépannage
about-doc-ui-style = Style d'interface
about-doc-changelog = Journal des modifications
about-project-eyebrow = Projet
about-project-title = Liens et support
about-project-body = Le code source, les notes de version et le suivi des problèmes sont hébergés sur GitHub.
about-repository = Dépôt
about-releases = Releases
about-report-issue = Signaler un problème
about-credits-eyebrow = Crédits
about-credits-title = Construit sur du code open source
about-meta-upstream = projet d'origine
about-credits-body = iced et shadcn-iced pour l'interface, QEMU pour l'émulateur, OpenCore pour le chargeur de démarrage et la branche dérivée reims-vgpu pour le GPU virtuel.
about-credits-body2 = La CI de ce dépôt assemble les moteurs à partir de steelbrain/reims-vgpu (pilotes du système invité et GPU) et de steelbrain/qemu-reims-vgpu (QEMU avec modifications intégrées). Le lanceur lui-même ne compile jamais un moteur.
about-credit-vgpu = reims-vgpu (pilotes)
about-credit-qemu = qemu-reims-vgpu (branche dérivée de QEMU)
about-credit-pins = Versions fixées des moteurs et document de compilation
about-trademark = macOS est une marque d'Apple Inc. Reims Studio n'inclut aucun logiciel Apple.

# --- Engine page ---

ep-summary-title = Compilation active et provenance
ep-summary-meta = d'où vient cette compilation ?
ep-kv-active = Active pour la VM
ep-kv-installed-here = Installés ici
ep-kv-catalog = Catalogue
ep-no-engine = aucun moteur installé pour l'instant
ep-src-remote = Version GitHub (récente)
ep-src-cached = Copie locale en cache
ep-src-empty = pas encore téléchargé
ep-summary-body = Un moteur est un paquet assemblé par la CI : les pilotes du système invité de reims-vgpu et le GPU virtuel (steelbrain/reims-vgpu), ainsi que QEMU avec modifications intégrées (steelbrain/qemu-reims-vgpu). Ce lanceur ne compile jamais un moteur ; il le télécharge, le vérifie et le sélectionne.
ep-build-docs = Documentation de compilation
ep-builds-title = Compilations publiées
ep-badge-active = Active
ep-badge-newer = Plus récente disponible
ep-row-meta = { $size } · macOS { $range }
ep-undated = sans date
ep-none-title = Aucune compilation sélectionnée
ep-detail-empty-title = Rien à afficher pour l'instant
ep-detail-empty-hint = Actualisez le catalogue depuis GitHub, puis choisissez une compilation à gauche.
ep-active-vm = Active pour la VM
ep-not-installed = Non installé
ep-ready = Prêt à l'emploi
ep-use-for-vm = Utiliser pour la VM
ep-detail-title = Compilation sélectionnée
ep-detail-meta = Détails et notes de version
ep-provenance = Provenance — versions fixées du projet d'origine à partir desquelles ce paquet a été assemblé :
ep-kv-archive = Archive
ep-kv-qemu-fork = Branche dérivée de QEMU
ep-release-page = Page GitHub Releases

# --- Settings: remaining cards ---

set-engine-title = Compilation active
set-engine-meta = Parcourez et installez sur la page Moteur
set-engine-none-line = Aucun moteur sélectionné pour l'instant.
set-ready-vm = Prêt pour la VM
set-manage-engines = Gérer les moteurs
set-checks-meta = Elles s'exécutent automatiquement à chaque lancement
set-no-report = Aucun rapport pour l'instant.
set-probes-busy = Les vérifications de l'hôte s'exécutent en arrière-plan ; la fenêtre reste disponible.
set-probes-pending = Les vérifications de l'hôte s'exécutent en arrière-plan et apparaîtront ici lorsqu'elles seront terminées.
set-last-run = Dernier lancement : { $when }
ago-not-run = pas encore lancé
set-checking = Vérification…
set-run-checks = Lancer les vérifications de l'hôte
set-blockers-note = Les blocages sont toujours pris en compte ; les avertissements sont consultatifs.
set-tuning-eyebrow = Réglages de l'hôte
set-tuning-title = Modifications système facultatives
set-tuning-meta = Élévation requise
set-no-tweaks = La dernière vérification n'a proposé aucun réglage de l'hôte.
set-fix-all = Tout corriger si possible
set-fix-all-note = Appliquez chaque correctif rapide l'un après l'autre ; votre système d'exploitation demandera les droits administrateur à chaque étape.
set-applied = Appliqué
set-needs-attention = Nécessite une attention
set-apply-elevation = Appliquer avec élévation
set-ports-eyebrow = Avancé
set-ports-title = Ports et GPU
set-bridge-port = Port du pont
set-qmp-port = Port QMP
set-vulkan-gpu = GPU compatible avec Vulkan
set-gpu-placeholder = 10de:2204 (vide = valeur par défaut de l'hôte)
set-ports-note = Ne changez les ports que si un autre programme occupe déjà le port par défaut.
settings-keymap-eyebrow = Entrée invité
settings-keymap-title = Raccourcis clavier
settings-keymap-preset = Préréglage
settings-keymap-preset-raw = Tels quels
settings-keymap-preset-mac = Raccourcis macOS
settings-keymap-preset-custom = Personnalisé
settings-keymap-ctrl = Control
settings-keymap-alt = Alt / Option
settings-keymap-super = Touche Windows / Super
settings-keymap-shift = Shift
settings-keymap-target-ctrl = Ctrl
settings-keymap-target-alt = Option (Alt)
settings-keymap-target-meta = ⌘ Cmd
settings-keymap-target-none = Ignorer
settings-keymap-preview = { $from } → { $to } dans l'invité
settings-keymap-note = Les raccourcis exacts s'appliquent d'abord, puis les lignes de modificateurs ci-dessus. S'applique uniquement à la commande key de la CLI — la saisie de configuration de l'invité et la fenêtre QEMU ne sont pas concernées.
settings-keymap-target-shift = Shift
settings-keymap-bindings-vm = Raccourcis personnalisés — cette VM
settings-keymap-bindings-empty-vm = Aucun raccourci pour cette VM pour l'instant — ajoutez-en un ci-dessous.
settings-keymap-binding-host = Combinaison hôte
settings-keymap-binding-guest = Combinaison invité
settings-keymap-binding-add = Ajouter une règle
settings-keymap-binding-delete = Supprimer la règle
settings-keymap-binding-error = Cette combinaison ne peut pas être envoyée telle quelle — corrigez-la ou supprimez la ligne.
settings-keymap-chip-alt-space = Alt+Space → Cmd+Space
settings-keymap-chip-alt-tab = Alt+Tab → Cmd+Tab
set-save-settings = Enregistrer les réglages
set-render-command = Générer la commande QEMU
set-maint-eyebrow = Maintenance
set-maint-title = Configuration et dossiers
set-maint-meta = Rarement nécessaire
set-maint-body = Relancer la configuration affiche de nouveau l'assistant, sans supprimer la VM.
set-rerun-setup = Relancer la configuration
set-create-arm = Créer une VM arm64

# --- Actions: shell / tray / settings form ---

act-setup-incomplete = La configuration n'est pas terminée : la VM doit démarrer avec succès.
act-setup-complete = Configuration terminée. Vous pouvez maintenant utiliser le tableau de bord.
act-setup-skipped = Configuration ignorée — les VM existantes sont ouvertes sur le tableau de bord
act-setup-flag-written = impossible d'écrire setup_done.flag : { $error }
act-setup-complete-log = configuration terminée
act-setup-flag-removed = impossible de supprimer setup_done.flag : { $error }
act-opened-doc = Documentation ouverte : { $url }
act-browser-failed = Le navigateur n'a pas pu démarrer : { $error }
act-copied = Copié dans le presse-papiers.
act-opened-path = Ouverture de { $path }
act-could-not-open = Impossible d'ouvrir { $path } : { $error }
act-log-paused = journal en pause
act-log-resumed = journal repris
act-cancelling-update = Annulation du téléchargement de la mise à jour…
act-window-minimized-log = fermeture de fenêtre demandée ; réduite dans la zone de notification au lieu de quitter
act-tray-hidden-log = fermeture de fenêtre demandée ; masquée dans la zone de notification au lieu de quitter
act-tray-hide-failed-log = masquage réel indisponible ; réduite dans la zone de notification au lieu de quitter
act-tray-start-hidden-unavailable-log = lancée avec --background mais aucune icône de zone de notification n’est disponible ; la fenêtre reste visible
act-tray-hide-on = La fermeture masquera la fenêtre dans la zone de notification (ou la réduira là où le masquage est indisponible).
act-tray-hide-off = La fermeture de la fenêtre quittera le lanceur.
act-tray-screenshot-copied = Capture d’écran copiée dans le presse-papiers.
act-tray-screenshot-failed = Échec de la capture d’écran : { $error }
act-tray-autostart-on = Reims Studio se lancera masqué à la connexion.
act-tray-autostart-off = Reims Studio ne se lancera plus à la connexion.
act-tray-autostart-vm-on = La VM démarrera au lancement de l’app.
act-tray-autostart-vm-off = La VM ne démarrera plus automatiquement au lancement.
act-tray-autostart-failed = Impossible d’écrire l’entrée d’auto-démarrage : { $error }
act-settings-tray-unavailable-hint = Aucun hôte de zone de notification détecté sur ce bureau ; la fenêtre se réduira dans la barre des tâches au lieu de se masquer dans la zone de notification (un hôte StatusNotifier, par ex. un greffon de panneau ou l’extension GNOME AppIndicator, fournit l’icône).
act-settings-tray-unavailable-hint-generic = Aucune icône de zone de notification n'est disponible sur ce système ; la fenêtre se réduira dans la barre des tâches au lieu de se masquer dans la zone de notification.
act-tray-not-saved = Le réglage de la zone de notification n'a pas été enregistré : { $error }
act-creating-vm = Création de la VM
act-writing-vm = Écriture de { $name } et de son image OpenCore
act-vm-not-created = VM non créée
act-forward-saved = Redirection enregistrée — elle s'appliquera au prochain démarrage.
act-forwards-saved-log = redirections de la VM enregistrées
act-forward-not-saved = La redirection n'a pas été enregistrée : { $error }
act-forwards-save-failed-log = l'enregistrement des redirections a échoué : { $error }
act-keymap-saved = Carte des touches enregistrée — les commandes key de la CLI l'utilisent dès la suivante.
act-keymap-saved-log = carte des touches de la VM enregistrée
act-keymap-not-saved = Carte des touches non enregistrée : { $error }
act-keymap-save-failed-log = l'enregistrement de la carte des touches de la VM a échoué : { $error }
act-forward-exists = Cette redirection existe déjà.
act-remove-forward-log = redirection retirée { $hostfwd }
act-forward-ports-invalid = Les ports d'une redirection sont des nombres de 1 à 65535.
act-settings-saved-status = Réglages enregistrés dans settings.toml.
act-settings-saved-log = réglages enregistrés
act-settings-saved-title = Réglages enregistrés
act-settings-not-saved-status = Les réglages n'ont pas été enregistrés : { $error }
act-settings-not-saved-title = Réglages non enregistrés

# --- Actions: Doctor ---

act-doctor-fresh = Les vérifications de l'hôte sont encore actuelles ; pas besoin de les relancer.
act-applying-fix = Application de { $title }…
act-fix-queue-restart-left = Tous les correctifs rapides sont appliqués ; les changements nécessitant un redémarrage restent à appliquer manuellement.
act-no-quick-fixes = Aucun correctif rapide en attente.
act-fix-applied-status = { $label } appliqué. { $output }
act-done-word = Terminé.
act-fix-applied-log = correctif de l'hôte appliqué : { $label }
act-restart-required-log = un redémarrage est nécessaire pour appliquer les nouveaux réglages de l'hôte
act-fix-rerunning = Correctif appliqué. Les vérifications sont relancées…
act-no-restart-pending = Aucun redémarrage en attente.
act-restart-confirm = Cliquez à nouveau sur Redémarrer l'ordinateur pour confirmer.
act-restart-requested = Redémarrage demandé. L'ordinateur va redémarrer.
act-all-quick-applied = Tous les correctifs rapides appliqués.
act-applying-fix-elevation = Application de { $title } : votre système d'exploitation demandera les droits administrateur.
act-checking-title = Vérification de cet ordinateur
act-checking-desc = Vérification de l'hôte, du GPU et des outils installés
act-doctor-done-log = Vérifications Pre-Flight terminées avec les vérifications de l'hôte
act-doctor-complete = Vérifications de l'hôte terminées. Consultez les résultats ci-dessous.
act-doctor-new-first =
    { $count ->
        [one] 1 nouveau problème : { $cause }
       *[other] { $count } nouveaux problèmes. Premier : { $cause }
    }
act-no-autofix-virtualization = Activez VT-x ou AMD-V dans la configuration du micrologiciel (BIOS/UEFI), enregistrez et redémarrez. Cela ne peut pas être modifié depuis le lanceur.
act-no-autofix-vulkan = Installez l'environnement d'exécution Vulkan pour le pilote de votre GPU (ou les outils du SDK Vulkan pour le diagnostic). Un GPU est nécessaire pour la fenêtre du système invité.
act-no-autofix-generic = Ce constat n'a pas de correctif automatique ; suivez sa description.
act-guest-network-not-restored = le réseau du système invité n'a pas été restauré : { $error }

# --- Actions: catalog & install ---

act-catalog-downloading = Téléchargement du catalogue de moteurs depuis GitHub…
act-refreshing-engines = Actualisation des moteurs
act-downloading-index = Téléchargement de l'index de la version publiée
act-catalog-refreshed-log =
    { $count ->
        [one] catalogue actualisé en arrière-plan : 1 compilation
       *[other] catalogue actualisé en arrière-plan : { $count } compilations
    }
act-catalog-refresh-failed-log = l'actualisation en arrière-plan du catalogue a échoué (cache conservé) : { $error }
act-engine-selected = Moteur sélectionné { $id }
act-engine-selected-log = moteur sélectionné { $id }
act-stop-vm-engine = Arrêtez la VM avant de changer sa compilation de moteur.
act-select-engine-first = Sélectionnez d'abord un moteur.
act-no-vm-to-update = Aucune VM à mettre à jour : { $error }
act-vm-now-uses = La VM utilise maintenant { $id }
act-vm-reprovisioned-log = VM reconfigurée avec { $id }
act-channel-cached = Canal de moteurs : { $channel } (cache local)
act-select-engine-url = Sélectionnez un moteur avant de copier son URL.
act-opened-release = Page GitHub Releases ouverte : { $url }
act-no-release-url = Ce moteur n'a pas d'URL de page GitHub Releases.
act-catalog-loaded =
    { $count ->
        [one] 1 compilation de moteur chargée depuis la version publiée sur GitHub.
       *[other] { $count } compilations de moteur chargées depuis la version publiée sur GitHub.
    }
act-catalog-log =
    { $count ->
        [one] catalogue : 1 compilation
       *[other] catalogue : { $count } compilations
    }
act-offline-cached = Hors ligne : affichage du catalogue mis en cache. { $error }
act-catalog-unavailable = Catalogue indisponible : { $error }
act-catalog-refresh-failed = l'actualisation du catalogue a échoué : { $error }
act-select-engine-install = Sélectionnez un moteur avant de l'installer.
act-downloading-engine = Téléchargement de { $id }…
act-installing-engine = Installation du moteur
act-downloading = Téléchargement de { $id }
act-remove-installer-failed = Impossible de supprimer l'ancien installateur : { $error }
act-vm-registered-starting = VM enregistrée dans reims-ctl ; démarrage…
act-starting-vm = Démarrage de la VM
act-restarting-vm = Redémarrage de la VM
act-deleting-vm = Suppression de la VM
act-registering-launching = Enregistrement et lancement de QEMU
act-installer-failed-status = Échec de l'installateur : { $error }
act-installer-failed = Échec de l'installateur
act-installer-prep-failed-log = la préparation de l'installateur a échoué : { $error }
act-cancelling-download = Annulation du téléchargement…
act-engine-installed-status = Moteur téléchargé, vérifié et installé.
act-engine-installed-log = moteur installé
act-engine-install-failed = Échec de l'installation du moteur : { $error }
act-engine-install-failed-log = l'installation du moteur a échoué : { $error }
act-engine-installed-title = Moteur installé
act-engine-install-failed-title = Échec de l'installation du moteur
act-downloading-installer = Téléchargement de l'installateur macOS { $version }…
act-preparing-installer = Préparation de l'installateur macOS
act-starting-download = Début du téléchargement…

# --- Actions: VM lifecycle ---

act-vm-saved-log = VM { $name } enregistrée : { $ram } Mio, { $vcpus } vCPU
act-host-settings-applied-log = réglages OpenCore de l'hôte appliqués automatiquement
act-host-settings-failed-log = les réglages OpenCore de l'hôte ont échoué : { $error }
act-vm-created-title = VM créée
act-vm-created-desc = { $name } · { $ram } Mio, { $vcpus } vCPU
act-vm-not-created-status = La VM n'a pas été créée : { $error }
act-eject-suspended-first = Reprenez ou abandonnez l'état de suspension avant d'éjecter l'installateur.
act-installer-ejected = Installateur éjecté pour le prochain démarrage de la VM.
act-installer-ejected-log = installateur éjecté de la VM
act-eject-failed = Impossible d'éjecter l'installateur : { $error }
act-command-rendered = Commande QEMU générée ; consultez les journaux.
act-command-failed = La commande a échoué : { $error }
act-vm-started-title = VM démarrée
act-qemu-running-installer = QEMU s'exécute avec l'installateur macOS attaché.
act-vm-resumed-msg = VM reprise depuis son état enregistré
act-vm-did-not-start-status = La VM n'a pas démarré : { $error }
act-vm-did-not-start = La VM n'a pas démarré
act-snap-list-failed-log = l'établissement de la liste des instantanés a échoué : { $error }
act-suspended-status = VM suspendue · { $size } enregistrés
act-suspend-failed = La suspension a échoué : { $error }
act-resume-failed = La reprise a échoué : { $error }
act-compacted-status = Disque compacté : { $reclaimed } récupérés ({ $before } -> { $after })
act-compaction-failed = Le compactage du disque a échoué : { $error }
act-snap-failed = L'instantané ({ $verb }) a échoué : { $error }
act-snap-verb-create = création
act-snap-verb-restore = restauration
act-snap-verb-delete = suppression
act-snap-working-create = Création de l'instantané
act-snap-working-restore = Restauration de l'instantané
act-snap-working-delete = Suppression de l'instantané
snap-op-create = instantané { $tag } créé
snap-op-restore = instantané { $tag } restauré
snap-op-delete = instantané { $tag } supprimé
act-snap-name-required = le nom de l'instantané est requis
act-snap-name-too-long = le nom de l'instantané doit comporter au maximum 64 caractères
act-snap-name-invalid = le nom de l'instantané contient des caractères invalides
act-arm-created = VM arm64 créée ; voir les journaux pour son état.
ctl-label-stop = Arrêt de la VM
ctl-label-status = État de la VM
ctl-label-arm = VM arm64
ctl-label-force-stop = Arrêt forcé de la VM
ctl-success-stop = VM arrêtée
ctl-success-status = État de la VM
ctl-success-arm = VM arm64
ctl-success-force-stop = VM arrêtée de force
act-ctl-reply = { $label } : { $reply }
act-ctl-failed = { $label } a échoué : { $error }
act-arm-needs-host = Les VM arm64 nécessitent un Mac arm64 ou un hôte Linux.
act-install-engine-first = Installez d'abord un moteur.
act-no-arm-ctl = Ce paquet du moteur ne contient pas reims-ctl pour les VM arm64.
act-creating-arm = Création de la VM arm64 avec reims-ctl…
act-qemu-not-found = Processus QEMU pas encore trouvé ; le réglage de l'hôte a été ignoré
act-host-tuning-failed-log = le réglage de l'hôte a échoué : { $error }
act-screen-blank-log = la capture d'écran était vide ; la dernière image d'aperçu est conservée
act-flag-cleared-log = ui_booting.flag effacé après 3 s
act-flag-not-cleared-log = impossible d'effacer ui_booting.flag : { $error }
act-qemu-stopped-unexpectedly = QEMU s'est arrêté de façon inattendue ; l'aperçu garde la dernière image.
act-qemu-gone-log = Le processus QEMU a disparu ; la VM ne fonctionne plus
act-vm-adopted-log = VM déjà en cours d'exécution adoptée

# --- Actions: snapshots / suspend ---

act-no-engine-snapshots = Aucun moteur sélectionné pour les instantanés.
act-resume-first-snapshots = Reprenez ou abandonnez l'état de suspension avant de modifier les instantanés.
act-stop-vm-snapshots = Arrêtez la VM avant de modifier les instantanés.
act-stop-vm-delete = Arrêtez la VM avant de la supprimer.
act-resume-first-restart = Reprenez ou abandonnez l'état de suspension avant de redémarrer.
act-vm-deleted-log = VM supprimée
act-delete-vm-failed = Impossible de supprimer la VM : { $error }
act-suspend-unsupported = Cette compilation du moteur ne peut pas suspendre le système invité : elle ne déclare pas la compatibilité avec vm-suspend.
act-suspend-space = Espace libre insuffisant pour suspendre : environ { $need } requis, seulement { $free } disponibles.
act-suspending-vm = Suspension de la VM
act-saving-guest-state = Enregistrement de l'état du système invité sur disque
act-no-engine-resume = Aucun moteur sélectionné pour reprendre la VM.
act-resuming-vm = Reprise de la VM
act-restoring-state = Restauration de l'état enregistré du système invité
act-suspend-discarded = État de suspension abandonné.
act-suspend-discarded-log = état de suspension abandonné
act-discard-failed = Impossible d'abandonner l'état de suspension : { $error }
act-discard-failed-log = l'abandon de l'état de suspension a échoué : { $error }
act-resume-first-compact = Reprenez ou abandonnez l'état de suspension avant de compacter le disque.
act-stop-vm-compact = Arrêtez la VM avant de compacter son disque.
act-no-engine-compact = Aucun moteur sélectionné pour le compactage du disque.
act-compacting-disk = Compactage du disque
act-compacting-desc = Reconstruction de disk.qcow2 sans les blocs supprimés
act-resume-first-resize = Reprenez la VM ou abandonnez l'état de suspension avant de redimensionner le disque.
act-stop-vm-resize = Arrêtez la VM avant de redimensionner son disque.
act-no-engine-resize = Aucun moteur sélectionné pour le redimensionnement du disque.
act-resizing-disk = Redimensionnement du disque
act-resized-status = Disque redimensionné : { $before } -> { $after }
act-resize-expanded-marked = Extension APFS de l'invité marquée comme terminée.

# --- Actions: bridge ---

act-bridge-stopped-log = service de pont du système invité arrêté
act-bridge-failed-status = Échec du pont du système invité : { $error }
act-bridge-failed-log = le pont du système invité a échoué : { $error }
act-clipboard-pushed-log = presse-papiers de l'hôte envoyé au système invité
act-clipboard-push-failed-log = l'envoi du presse-papiers a échoué : { $error }
act-paste-failed-log = échec du collage dans le système invité : { $error }
act-guest-frontmost-log = app au premier plan dans le système invité : { $app }
act-clipboard-applied-log = { $count } octets du presse-papiers reçus du système invité
act-guest-agent-reinstall-copied = Programme d'installation de l'agent invité copié dans le presse-papiers. Dans l'invité : sélectionnez Terminal, collez (Cmd+V), appuyez sur Entrée — et cliquez sur Autoriser pour toute demande d'autorisation macOS.
act-guest-agent-reinstall-failed = Impossible de préparer les fichiers de l'agent invité pour la réinstallation : { $error }
act-guest-agent-reinstall-no-port = Le port du pont est invalide — définissez un port de pont numérique dans les réglages, puis réessayez la réinstallation.
act-drop-copy-failed = Impossible de copier le fichier déposé : { $error }
act-drop-copy-failed-log = la copie du fichier déposé a échoué : { $error }
act-drop-stage-partial =
    { $count ->
        [one] 1 fichier déposé n'a pas été livré
       *[other] { $count } fichiers déposés n'ont pas été livrés
    }
act-bridge-port-invalid-log = pont du système invité non démarré : port du pont invalide
act-bridge-port-agent-stale = L'agent invité utilise toujours le port { $old } tant que les outils invités ne sont pas réinstallés
act-bridge-started-log = service de pont du système invité démarré dans le processus du lanceur
act-files-copied =
    { $count ->
        [one] 1 fichier copié dans ReimsShare/incoming
       *[other] { $count } fichiers copiés dans ReimsShare/incoming
    }
act-drop-gone = { $path } n'existe plus
act-drop-create-folder = impossible de créer le dossier entrant : { $error }
act-drop-read = impossible de lire { $path } : { $error }
act-drop-create = impossible de créer { $path } : { $error }
act-drop-list = impossible de lister { $path } : { $error }
act-drop-list-folder = impossible de lister le dossier déposé : { $error }
act-drop-copy = impossible de copier { $path } : { $error }
act-frontmost-vm-off = Démarrez d'abord la machine virtuelle — les fichiers vont à l'invité en cours d'exécution.
act-frontmost-agent-off = L'agent invité n'est pas encore connecté — lancez la configuration unique dans Outils invité.
act-frontmost-clipboard-off = La synchronisation des fichiers du presse-papiers est désactivée pour cette VM — activez d'abord les fichiers dans la politique du presse-papiers.
act-frontmost-no-files = Aucun fichier dans le dossier entrant pour le moment — placez-y des fichiers ou utilisez le sélecteur.
act-frontmost-sending = Envoi des fichiers vers le presse-papiers de l'invité…
act-frontmost-sent =
    { $count ->
        [one] 1 fichier envoyé vers le presse-papiers de l'invité
       *[other] { $count } fichiers envoyés vers le presse-papiers de l'invité
    }
act-frontmost-clip-write-failed = Impossible de placer les fichiers dans le presse-papiers de ce PC : { $error }
act-frontmost-paste-failed = Impossible d'appuyer sur Cmd+V dans l'invité : { $error }
act-frontmost-paste-timeout = Les fichiers ne sont jamais arrivés dans le presse-papiers de l'invité — vérifiez la synchronisation du presse-papiers, puis collez avec Cmd+V dans l'invité vous-même.
act-frontmost-not-syncable = Aucun de ces fichiers ne tient dans les limites de taille du presse-papiers de l'invité — envoyez des fichiers plus petits.
act-frontmost-pick-unavailable = Aucun sélecteur de fichiers n'est disponible sur ce système — copiez plutôt les fichiers dans le dossier entrant.

# --- Actions: self-update ---

act-update-dismissed-log = mise à jour v{ $version } ignorée ; silence
act-update-available-log = mise à jour disponible : v{ $version }
act-update-check-none-log = recherche de mises à jour : aucune version plus récente pour ce système
act-update-check-failed-log = la recherche de mises à jour a échoué : { $error }
act-downloading-update-log = téléchargement de la mise à jour v{ $version }
act-update-downloaded-log = mise à jour v{ $version } téléchargée et vérifiée : { $path }
act-update-no-candidate = le téléchargement de la mise à jour n'a produit aucun candidat
act-update-downloaded-status = Mise à jour téléchargée et vérifiée.
act-update-cancelled-log = téléchargement de la mise à jour annulé
act-update-download-failed-log = le téléchargement de la mise à jour a échoué : { $error }
act-update-download-failed-status = Le téléchargement de la mise à jour a échoué : { $error }
act-update-staged-log = mise à jour préparée ({ $script }) ; redémarrage pour l'installer
act-update-install-failed-status = L'installation de la mise à jour a échoué : { $error }
act-update-install-failed-log = l'installation de la mise à jour a échoué : { $error }
act-autoupdate-on = Recherches automatiques de mises à jour activées.
act-autoupdate-off = Recherches automatiques de mises à jour désactivées.
act-autoupdate-not-saved = Le réglage de recherche de mises à jour n'a pas été enregistré : { $error }
act-update-channel = Canal de mise à jour du lanceur : { $channel }.
act-update-ready-discarded-log = la mise à jour v{ $version } prête a été abandonnée après le changement de canal
act-engine-update-available-log = mise à jour du moteur disponible : { $new } (actuel : { $current })
act-engine-update-skipped-incompatible-log = mise à jour du moteur { $id } ignorée : incompatible avec cette version du lanceur
act-engine-incompatible = Le moteur est incompatible avec ce lanceur : { $error }
act-engine-update-check-failed-log = la vérification du catalogue de moteurs a échoué : { $error }
act-engine-autoupdate-not-saved = L'abonnement aux mises à jour du moteur n'a pas été enregistré : { $error }
act-engine-channel-subscribed = Mises à jour du moteur depuis { $channel } activées.
act-engine-channel-unsubscribed = Mises à jour du moteur depuis { $channel } désactivées.

# --- Boot ---

boot-settings-recreated-failed = impossible de recréer settings.toml : { $error }
boot-settings-invalid-backup = settings.toml était invalide ; une sauvegarde a été enregistrée dans { $path }
boot-folder-unavailable = dossier portable indisponible : { $error }
boot-settings-not-written = impossible d'écrire settings.toml : { $error }
act-boot-started-log = Reims Studio a démarré avec { $backend }
act-boot-channel-log = canal de moteurs : { $channel }
act-boot-settings-present-log = settings.toml par défaut déjà présent
act-boot-catalog-count-log =
    { $count ->
        [one] 1 compilation de moteur disponible localement
       *[other] { $count } compilations de moteur disponibles localement
    }
act-boot-catalog-unavailable-log = catalogue local indisponible : { $error }
act-boot-catalog-loaded = Catalogue local de moteurs chargé.
act-boot-no-catalog = Aucun catalogue local pour l'instant. Choisissez un moteur à télécharger.
act-boot-language-log = langue : { $tag } (système : { $system })
act-boot-pipe-unavailable-log = pipe mono-instance indisponible : canal de transfert non lié (les commandes s'exécutent toujours directement)
act-boot-tray-watcher-absent-log = Aucun hôte de zone de notification système trouvé (StatusNotifierWatcher absent) : l’icône restera masquée jusqu’à l’apparition d’un hôte (par ex. l’extension GNOME AppIndicator). La fermeture de la fenêtre la réduira dans la barre des tâches au lieu de la masquer dans la zone de notification.
act-boot-tray-unverified-log = Impossible de vérifier l'hôte de zone de notification système au démarrage ; nouvel essai en arrière-plan.
act-boot-tray-ready-log = L'hôte de zone de notification système est apparu ; l'icône est maintenant disponible.

# --- Progress detail ---

act-progress-downloaded = { $done } téléchargés
act-progress-line = { $pct }% · { $done } / { $total }

# --- Installer worker errors ---

inst-no-engine = aucun moteur sélectionné pour l'installateur
inst-cannot-run-util = impossible de lancer reims-util : { $error }
inst-cannot-read-progress = impossible de lire la progression de reims-util
inst-cannot-read-output = impossible de lire la sortie de reims-util : { $error }
inst-cannot-wait = impossible d'attendre reims-util : { $error }
inst-exited = reims-util s'est terminé avec { $status }
inst-no-image = reims-util n'a produit aucune image d'installateur
inst-no-binary = le paquet du moteur ne contient pas le fichier exécutable reims-util
inst-image-not-found = image de l'installateur introuvable : { $path }
inst-convert-cannot = impossible de convertir l'installateur : { $error }
inst-convert-failed = la conversion de l'installateur a échoué : { $error }
act-vm-start-task-failed = La tâche de démarrage de la VM a échoué : { $error }
vm-invalid-ram = RAM invalide : { $error }
vm-invalid-disk-size = taille de disque invalide : { $error }
vm-invalid-vcpus = nombre de vCPU invalide : { $error }
vm-resolution-format = la résolution doit être au format LARGEURxHAUTEUR
vm-invalid-width = largeur invalide
vm-invalid-height = hauteur invalide
vm-no-engine-selected = aucun moteur installé n'est sélectionné

# --- Sync worker errors (vm/disk/snapshot/bridge) ---

disk-only-qcow2 = seuls les disques qcow2 peuvent être compactés (format détecté : { $format })
disk-unknown-format = format inconnu
disk-overlay = impossible de compacter un disque lié à une image de base ; compactez la VM de base
disk-snapshots-first =
    { $count ->
        [one] supprimez d'abord l'instantané ; le compactage le supprimerait
       *[other] supprimez d'abord les { $count } instantanés ; le compactage les supprimerait
    }
disk-space = espace libre insuffisant pour compacter en sécurité : environ { $need } requis, seulement { $free } disponibles
disk-img-run = impossible de lancer qemu-img : { $error }
disk-img-info = qemu-img info a échoué : { $error }
disk-convert-run = impossible de lancer qemu-img convert : { $error }
disk-convert-no-pipe = qemu-img convert n'a pas renvoyé de canal de sortie standard
disk-convert-output = la sortie de qemu-img convert a échoué : { $error }
disk-convert-wait = qemu-img convert a échoué : { $error }
disk-convert-failed = qemu-img convert (compactage) a échoué : { $detail }
disk-check-run = impossible de lancer qemu-img check : { $error }
disk-check-failed = l'image compactée n'a pas réussi son contrôle d'intégrité : { $detail }
disk-aside = impossible de mettre le disque d'origine de côté : { $error }
disk-install = impossible d'installer le disque compacté : { $error }
disk-resize-only-qcow2 = seuls les disques qcow2 peuvent être redimensionnés (format détecté : { $format })
disk-resize-overlay = impossible de redimensionner un disque lié à une image de base ; redimensionnez le disque de la VM de base
disk-resize-shrink = la nouvelle taille { $new } doit être supérieure à la taille actuelle { $current }
disk-resize-too-large = la nouvelle taille dépasse le maximum de 16 TiB
disk-resize-invalid = taille de disque invalide « { $value } » : attendu par exemple 256G ou +64G
disk-resize-zero = la taille du disque est indiquée comme nulle ; redimensionnement impossible
disk-resize-run = impossible de lancer qemu-img resize : { $error }
disk-resize-failed = qemu-img resize a échoué : { $detail }
disk-resize-verify = taille du disque redimensionné incorrecte : attendu { $expected }, trouvé { $actual }
disk-import-format = seuls les disques vmdk, raw ou qcow2 peuvent être importés (trouvé : { $format })
disk-import-raw-device = un périphérique brut ne peut pas être importé ; indiquez un fichier image disque
disk-import-backing = impossible d'importer un disque lié à une image de base ; importez le disque de base
disk-import-snapshots = supprimez les instantanés internes du disque avant l'import ; l'import ne copie que l'état actuel
disk-import-source-is-destination = c'est le disque de cette VM (ou un fichier de son dossier) ; choisissez une image disque ailleurs
disk-import-donor-running = ce disque appartient à une VM en cours d'exécution ; arrêtez-la d'abord ou choisissez un autre disque
disk-import-destination-exists = la VM a déjà un disk.qcow2 ; l'import l'écraserait
disk-import-missing = disque source introuvable : { $path }
disk-import-convert-failed = échec de l'import du disque : { $detail }
disk-import-check-failed = le disque importé n'a pas réussi son contrôle d'intégrité : { $detail }
disk-import-verify = taille du disque importé incorrecte : attendu { $expected }, trouvé { $actual }
disk-import-install = impossible d'installer le disque importé : { $error }
disk-import-cancelled = import du disque annulé
img-no-binary = le paquet du moteur ne contient pas le fichier exécutable qemu-img
img-no-disk = la VM n'a pas de disk.qcow2
vm-start-incoming = le démarrage de la VM entrante a échoué : { $error }
vm-restore-args = la restauration des arguments de démarrage de la VM a échoué : { $error }
vm-kexts-list = impossible de lister les kexts du système invité : { $error }
vm-util-opencore-failed = reims-util opencore a échoué : { $detail }
vm-firmware-missing = le paquet du moteur ne contient pas firmware/{ $name }
vm-disk-create-run = impossible de créer le disque système : { $error }
vm-disk-create-failed = la création du disque système a échoué : { $detail }
clip-write-failed = l'écriture du presse-papiers du pont a échoué : { $error }
clip-read-failed = la lecture du presse-papiers du pont a échoué : { $error }
clip-body-failed = le contenu du presse-papiers transmis par le pont a échoué : { $error }
clip-network-read-failed = la lecture réseau via le pont a échoué : { $error }
clip-network-body-failed = le contenu reçu via le réseau du pont a échoué : { $error }
snap-op-failed = qemu-img snapshot { $flag } a échoué : { $detail }
# VM settings fields: clipboard limits, shared folders, target
# display, verbose boot, MAC address and USB passthrough.
settings-clipboard-limit-text = Taille maximale du texte (Mio)
settings-clipboard-limit-image = Taille maximale de l'image (Mio)
settings-clipboard-limit-files = Taille maximale des fichiers (Mio)
settings-clipboard-limits-save = Enregistrer les limites de taille
settings-clipboard-limits-max = Les limites sont vérifiées à l'enregistrement par rapport aux plages de la politique enregistrée (texte jusqu'à { $text } Mio, images jusqu'à { $image } Mio, fichiers jusqu'à { $files } Mio) et s'appliquent immédiatement.
vm-invalid-clipboard-limit = limite de taille du presse-papiers invalide : { $error }
vm-invalid-clipboard-limit-overflow = la limite de taille du presse-papiers est trop grande
settings-shared-id = Id. du dossier
settings-shared-path = Chemin dans le dossier portable
settings-shared-writable = Accessible en écriture pour l'invité
settings-shared-add = Ajouter le dossier
settings-shared-note = Les chemins sont relatifs au dossier portable et doivent y rester. Les modifications s'appliquent au prochain démarrage.
act-vm-shared-saved = Dossiers partagés enregistrés — ils s'appliquent au prochain démarrage.
act-vm-shared-saved-log = Dossiers partagés enregistrés dans vm.toml.
act-vm-shared-not-saved = Impossible d'enregistrer les dossiers partagés : { $error }
settings-display-target = Affichage cible (facultatif)
settings-display-target-placeholder = Affichage principal
settings-display-target-save = Enregistrer l'affichage cible
settings-display-target-note = Vide suit l'affichage principal ; utilisé avec la résolution automatique au prochain démarrage.
settings-vm-verbose = Démarrage détaillé
settings-vm-verbose-note = Ajoute -v au démarrage de l'invité pour voir les premiers messages de démarrage. S'applique au prochain démarrage.
act-vm-verbose-saved = Réglage de démarrage détaillé enregistré — il s'applique au prochain démarrage.
act-vm-verbose-saved-log = Réglage de démarrage détaillé enregistré dans vm.toml.
act-vm-verbose-not-saved = Impossible d'enregistrer le réglage de démarrage détaillé : { $error }
settings-vm-mac = Adresse MAC
settings-vm-mac-note = Six paires d'octets hexadécimaux, par exemple 52:54:00:11:22:33. S'applique au prochain démarrage.
settings-vm-save-mac = Enregistrer l'adresse MAC
act-vm-mac-saved = Adresse MAC enregistrée — elle s'applique au prochain démarrage.
act-vm-mac-saved-log = Adresse MAC enregistrée dans vm.toml.
act-vm-mac-not-saved = Impossible d'enregistrer l'adresse MAC : { $error }
settings-vm-usb-title = Périphériques USB (passthrough)
settings-vm-usb-none = Aucun périphérique USB n'est configuré en passthrough.
settings-vm-usb-device = Périphérique USB (VID:PID)
settings-vm-usb-add = Ajouter le périphérique
settings-vm-usb-note = Id. du fabricant et du produit en quatre chiffres hexadécimaux chacun, par exemple 1234:5678. S'applique au prochain démarrage. Sous Linux, QEMU a besoin d'une règle udev pour ouvrir le périphérique sans root ; sous Windows, installez UsbDk ou associez le périphérique à WinUSB (par exemple avec Zadig), sinon QEMU ne pourra pas l'ouvrir.
act-vm-usb-saved = Périphériques USB enregistrés — ils s'appliquent au prochain démarrage.
act-vm-usb-saved-log = Périphériques USB enregistrés dans vm.toml.
act-vm-usb-not-saved = Impossible d'enregistrer les périphériques USB : { $error }
cfg-disk-extended-l2 = Entrées L2 étendues
cfg-disk-extended-l2-tip = Accès plus rapide sur les grands disques ; s'applique à la création ou au compactage du disque système.
dash-snap-extended-l2 = Activer les entrées L2 étendues lors du compactage
dash-snap-extended-l2-note = Réécrit le disque avec des entrées L2 étendues lors du compactage.
dash-raw-hint = Cette VM démarre depuis un disque brut de l'hôte : instantanés, compactage et redimensionnement sont indisponibles.
settings-vm-disk-cache = Cache du disque
cfg-disk-cache-default = Par défaut
cfg-disk-cache-writeback = Writeback
cfg-disk-cache-none = Aucun
cfg-disk-cache-unsafe = Insécurisé
cfg-disk-cache-note = Mode de cache du disque système. Insécurisé ignore les vidages de l'hôte et peut corrompre le système de fichiers invité en cas de perte de courant ; il demande confirmation. Les modes de cache peuvent exiger un moteur compatible.
settings-vm-disk-cache-windows = Sous Windows, avec les moteurs actuels, seul Par défaut fonctionne — les autres modes de cache nécessitent un moteur prenant en charge win32-native-aio.
act-vm-disk-cache-saved = Cache du disque enregistré — appliqué au prochain démarrage.
act-vm-disk-cache-saved-log = Cache du disque enregistré dans vm.toml.
act-vm-disk-cache-not-saved = Impossible d'enregistrer le cache du disque : { $error }
act-vm-disk-cache-unsafe-warn = Le cache insécurisé demande confirmation : les plantages de l'hôte peuvent corrompre le système de fichiers invité.
dash-disk-cache-unsafe-title = Utiliser le cache disque insécurisé ?
dash-disk-cache-unsafe-desc = Le cache insécurisé ignore tous les vidages de l'hôte. En cas de perte de courant, le système de fichiers invité peut être corrompu. Ne l'utilisez que si vous acceptez ce risque.
dash-disk-cache-unsafe-action = Utiliser le cache insécurisé
cfg-raw-disk-toggle = Passthrough du disque brut
cfg-raw-disk-tip = Démarrer cette VM depuis un disque hôte entier ou une partition non montée (par exemple un volume APFS Boot Camp) au lieu d'importer une image. Le disque hôte est utilisé tel quel.
cfg-raw-disk-path = Chemin du périphérique brut
cfg-raw-disk-path-placeholder = <path>/to/device
cfg-raw-disk-probe = Rechercher les disques bruts
cfg-raw-disk-select = Disques bruts disponibles
cfg-raw-disk-note = Les disques système et portable, les volumes montés et les partitions EFI/MSR/WinRE ne sont jamais proposés. Le chemin du périphérique peut aussi être saisi à la main.
act-raw-disks-found = { $count } candidat(s) de disque brut trouvé(s).
act-raw-disks-probe-failed = Échec de la recherche de disques bruts : { $error }
act-raw-disks-probe-failed-log = Échec de la recherche de disques bruts : { $error }
disk-raw-unsupported = Les disques bruts de l'hôte n'ont pas d'image qcow2 : instantanés, compactage et redimensionnement ne s'appliquent pas.
act-compacted-l2-log = Les entrées L2 étendues sont activées sur le disque compacté.

# --- Installation automatique (Recovery uniquement) ---
cfg-autoinstall = Installer macOS automatiquement dans Récupération
cfg-autoinstall-tip = Reims Studio démarre en mode Récupération, efface le disque et lance l'installation depuis le terminal hors ligne, puis vous rend la main à l'Assistant de configuration.
cfg-autoinstall-sla = Je confirme les conditions du contrat de licence logiciel d'Apple pour l'installation automatique
cfg-autoinstall-sla-tip = Obligatoire : l'installation automatique accepte les conditions de licence d'Apple en votre nom pour lancer l'installateur.
cfg-autoinstall-lang = Langue de l'invité (Récupération)
cfg-autoinstall-lang-tip = Étiquette de langue choisie dans Récupération (par défaut en-US). La saisie vers l'invité utilise toujours la disposition clavier américaine ; un script dans une autre langue peut contenir des erreurs de frappe.
cfg-provision = Créer le compte invité hors ligne
cfg-provision-tip = Reims Studio génère une image de provisionnement pour un seul démarrage qui crée le compte invité pendant l'installation, puis l'efface. Le mot de passe n'est jamais enregistré.
cfg-provision-note = Le compte est créé hors ligne avant l'Assistant de configuration ; vous choisissez ici son nom et son mot de passe.
cfg-provision-full-name = Nom complet
cfg-provision-full-name-placeholder = p. ex. Alex Smith
cfg-provision-account = Nom du compte
cfg-provision-account-placeholder = p. ex. alex (minuscules)
cfg-provision-password = Mot de passe
cfg-provision-password-placeholder = Mot de passe invité (au moins 4 caractères)
cfg-provision-appearance = Apparence
cfg-provision-appearance-auto = Auto
cfg-provision-appearance-light = Claire
cfg-provision-appearance-dark = Sombre
cfg-provision-appearance-tip = L'apparence que le script de provisionnement applique à la création du compte.
cfg-provision-sla = Je confirme les conditions du contrat de licence logiciel d'Apple pour la création de compte hors ligne
cfg-provision-sla-tip = Obligatoire : le provisionnement hors ligne crée le compte selon les conditions de licence d'Apple acceptées ici.
dash-autoinstall-eyebrow = Installation automatique
dash-autoinstall-title = Installation automatique (Récupération)
dash-autoinstall-not-configured = L'installation automatique n'est pas activée pour cette VM. Activez-la ci-dessus (ou dans l'assistant) et acceptez les conditions de licence.
dash-autoinstall-not-started = Pas encore démarrée.
dash-autoinstall-stage-label = Étape
dash-autoinstall-updated-label = Mis à jour
dash-autoinstall-pause-reason = En pause : { $reason }
dash-autoinstall-start = Démarrer l'installation
dash-autoinstall-pause = Pause
dash-autoinstall-resume = Reprendre
dash-autoinstall-stop = Arrêter
dash-autoinstall-status-idle = En attente
dash-autoinstall-status-running = En cours
dash-autoinstall-status-paused = En pause
dash-autoinstall-status-completed = Terminée
dash-autoinstall-status-failed = Échouée
dash-autoinstall-status-stopped = Arrêtée
act-autoinstall-started = Installation automatique démarrée.
act-autoinstall-started-log = Worker d'installation automatique démarré pour { $name }.
act-autoinstall-paused = Installation automatique en pause.
act-autoinstall-resumed = Installation automatique reprise.
act-autoinstall-stopped = Arrêt de l'installation automatique demandé.
act-autoinstall-no-config = L'installation automatique n'est pas activée pour cette VM.
act-autoinstall-sla-required = Acceptez d'abord les conditions de licence d'Apple pour l'installation automatique.
act-autoinstall-vm-stopped = Démarrez d'abord la VM : l'installation automatique pilote l'invité en cours d'exécution.
act-autoinstall-no-worker = Aucun worker d'installation automatique ne fonctionne.
act-autoinstall-saved = Paramètres d'installation automatique enregistrés.
act-autoinstall-saved-log = Paramètres d'installation automatique enregistrés.
act-autoinstall-not-saved = Les paramètres d'installation automatique n'ont pas été enregistrés : { $error }
act-autoinstall-already-running = L'installation automatique est déjà en cours.
act-autoinstall-no-engine = Aucun moteur n'est sélectionné pour l'installation automatique.
act-autoinstall-suspended = Reprenez ou abandonnez l'état de suspension avant l'installation automatique.
finding-data-paths-stale-warning = Certains fichiers d'enregistrement pointent encore vers l'ancien dossier de données ({ $count } fichier(s) concerné(s)). Redémarrer l'application les répare automatiquement, ou exécutez : reims-studio --cli data migrate --repair-only
finding-data-migrate-incomplete-warning = Ce dossier de données porte le marqueur de migration incomplète. Une migration vers ce dossier n'est pas terminée ; reprenez-la ou supprimez le dossier.
act-guest-window-fullscreen-unsupported = Le plein écran n'est pas pris en charge dans cette session (par exemple, une session Wayland native n'expose aucune fenêtre à passer en plein écran)
act-guest-window-borderless-unsupported = Le mode sans bordure n'a pas pu être appliqué dans cette session (la plateforme a refusé de restyler la fenêtre invitée)
act-boot-data-repaired-log = Chemins du dossier de données réparés au démarrage : { $count } fichier(s) mis à jour.
act-boot-data-repair-failed-log = Réparation des chemins du dossier de données ignorée : { $error }
act-boot-migration-incomplete-log = Ce dossier porte le marqueur de migration incomplète ; une migration vers celui-ci n'est pas terminée. Le dossier reste utilisé comme dossier de données.
set-data-eyebrow = Dossier de données
set-data-title = Emplacement du dossier de données
set-data-meta = Racine portable
set-data-current = Dossier actuel : { $path }
set-data-vms = Dossiers de VM dans ce dossier de données : { $count }
set-data-note = Le déplacement copie tout le dossier portable (moteurs, VM, caches et réglages) vers le nouvel emplacement et y répare les chemins absolus enregistrés. Rien n'est supprimé du dossier actuel sauf demande ci-dessous.
set-data-dest-label = Nouveau dossier
set-data-dest-placeholder = Chemin vers le nouveau dossier de données
set-data-browse = Parcourir…
set-data-move = Déplacer le dossier de données…
set-data-running = Déplacement… { $done } sur { $total } copié.
set-data-cancel = Annuler le déplacement
set-data-delete-old = Supprimer les données de l'ancien dossier après un déplacement réussi
set-data-delete-old-note = Désactivé par défaut. Activé, le dossier actuel ne conserve que l'exécutable ; ses données sont supprimées après vérification du déplacement. Cette compilation ne peut pas supprimer l'exécutable en cours d'exécution.
set-data-delete-old-confirm = Supprimer les données de l'ancien dossier après le déplacement ? La copie dans le nouveau dossier est d'abord vérifiée ; les VM et réglages de ce dossier seront supprimés.
set-data-delete-old-yes = Supprimer les anciennes données
set-data-delete-old-no = Conserver les anciennes données
set-data-done = Déplacement terminé. Fermez Reims Studio et relancez-le depuis le nouveau dossier ({ $path }) pour continuer là-bas.
set-data-done-cleaned = Les données de l'ancien dossier ont été supprimées.
set-data-done-warnings = Avertissements pendant le déplacement : { $count }. Voir le journal.
act-data-migrate-no-dest = Choisissez d'abord un dossier de destination.
act-data-migrate-vm-running = Arrêtez la VM en cours d'exécution avant de déplacer le dossier de données.
act-data-migrate-started-log = Migration du dossier de données commencée : { $src } → { $dst }
act-data-migrate-done-log = Migration du dossier de données terminée : { $files } fichier(s), { $bytes } octet(s) copiés vers { $dst }.
act-data-migrate-failed = Échec du déplacement du dossier de données : { $error }
act-data-migrate-failed-log = Échec de la migration du dossier de données : { $error }
act-data-migrate-cancelled = Déplacement du dossier de données annulé. La destination conserve son marqueur de migration incomplète et peut être reprise.
act-data-migrate-cancelled-log = Migration du dossier de données annulée.
act-data-migrate-cancelling = Annulation du déplacement du dossier de données…
# Guest tools switch (per VM)
cfg-guest-tools = Outils invité
cfg-guest-tools-tip = Installe et maintient à jour l'agent du presse-papiers et ses assistants dans l'invité. Désactivez pour arrêter l'automatisation ; les fichiers déjà installés restent.
settings-vm-guest-tools = Outils invité
settings-vm-guest-tools-note = Activé par défaut. Désactivé, les outils et leurs mises à jour ne sont plus servis ; rien n'est désinstallé de l'invité. S'applique au prochain démarrage.
act-vm-guest-tools-saved = Réglage des outils invité enregistré - il s'applique au prochain démarrage.
act-vm-guest-tools-saved-log = Réglage des outils invité enregistré dans vm.toml.
act-vm-guest-tools-not-saved = Le réglage des outils invité n'a pas été enregistré : { $error }
dash-guest-tools-off = Outils invité désactivés
dash-guest-tools-off-hint = Aucun outil ni mise à jour n'est servi pour cette VM. L'agent déjà présent dans l'invité continue de fonctionner ; réactivez les outils invité pour le gérer.
act-guest-agent-reinstall-disabled = Les outils invité sont désactivés pour cette VM ; activez-les avant de réinstaller l'agent.
act-bridge-folder-tools-overlap-log = Le dossier partagé { $id } chevauche le répertoire guest-tools et n'a pas été monté : l'invité ne doit jamais pouvoir remplacer les outils qu'il exécute.

act-stream-failed = Échec de la session Stream : { $error }
act-stream-waiting-login = En attente de la connexion macOS : passez en Mac mode et connectez-vous
act-stream-suspend-refused = La suspension n'est pas disponible tant que la session Stream est active. Arrêtez d'abord la VM.
# --- Host integration ---

set-host-integration-eyebrow = Intégration au système
set-host-integration-title = Modifications côté système
set-host-integration-meta = Modifications enregistrées hors du dossier portable
set-host-integration-note = Les modifications côté système effectuées par Reims Studio (démarrage automatique, privilèges et similaires) sont enregistrées dans host-mutations.json afin que le nettoyage ne supprime que ce que ce lanceur a créé.
set-host-integration-refresh = Actualiser
set-host-integration-loading = Vérification de l'intégration système enregistrée…
set-host-integration-empty = Aucune intégration au système enregistrée.
set-host-integration-summary = Supprimables : { $removable } ; ignorés : { $skipped }.
set-host-integration-cleanup-action = Nettoyer l'intégration au système
set-host-integration-running = Nettoyage de l'intégration au système…
set-host-integration-confirm-note = Supprimer les modifications système enregistrées ci-dessous ? Seules les entrées possédées par le manifeste sont supprimées ; cette action est irréversible. Arrêtez les VM en cours d'exécution avant le nettoyage.
set-host-integration-confirm-cancel = Annuler
set-host-integration-confirm-apply = Supprimer les modifications enregistrées
set-host-integration-report = Nettoyage terminé : supprimés { $removed }, déjà absents { $already_absent }, ignorés { $skipped }, échoués { $failed }.
set-host-integration-report-failed = Certaines entrées n'ont pas pu être supprimées. Voir le journal pour les détails.
set-host-integration-status-applied = Appliqué
set-host-integration-status-present = Présent
set-host-integration-status-missing = Absent
set-host-integration-status-stale = Obsolète
set-host-integration-status-failed = Échec
set-host-integration-error = La vérification de l'intégration au système a échoué : { $error }
act-host-integration-load-failed = Impossible de charger l'intégration au système : { $error }
act-host-integration-load-failed-log = échec du chargement de l'intégration au système : { $error }
act-host-integration-clean-failed = Le nettoyage de l'intégration au système a échoué : { $error }
act-host-integration-clean-failed-log = échec du nettoyage de l'intégration au système : { $error }
act-host-integration-nothing = Il n'y a rien à nettoyer.
act-host-integration-cleaned = Intégration au système nettoyée : supprimés { $removed }, ignorés { $skipped }, déjà absents { $already_absent }.
act-host-integration-cleaned-with-failures = Le nettoyage de l'intégration au système s'est terminé avec des échecs : supprimés { $removed }, ignorés { $skipped }, échoués { $failed }.
act-host-integration-cleaned-log = intégration au système nettoyée : supprimés { $removed }, ignorés { $skipped }, déjà absents { $already_absent }
# --- Apps page and Stream views ---
page-apps = Applications
apps-title = Bibliothèque d’applications
apps-subtitle = Installez et ouvrez des applications dans cette machine virtuelle.
apps-refresh = Actualiser
apps-refresh-tooltip = Recharger la liste des applications depuis l’invité
apps-install = Installer…
apps-install-tooltip = Installer un .dmg, .pkg ou paquet .app dans l’invité
apps-install-title = Installer une application
apps-install-busy = Une autre tâche d’application est en cours. Réessayez lorsqu’elle sera terminée.
apps-install-not-connected = { $file } a été sélectionné, mais l’installation d’applications dans l’invité n’est pas encore connectée. Rien n’a été envoyé à la VM.
apps-refresh-not-connected = Le rechargement des applications depuis l’invité n’est pas encore connecté.
apps-refresh-failed = Impossible d’actualiser les applications : { $error }
apps-actions-not-connected = L’ouverture et la gestion des applications seront disponibles une fois le service d’applications de l’invité connecté.
apps-count =
    { $count ->
        [one] { $count } application
       *[other] { $count } applications
    }
apps-search-placeholder = Rechercher des applications
apps-search-empty = Aucune application ne correspond à « { $query } ».
apps-search-clear = Effacer la recherche
apps-empty-title = Aucune application trouvée
apps-empty-body = Aucune application n’a été trouvée dans /Applications ou ~/Applications. Installez une application avec Installer… ou vérifiez que les outils invités sont à jour.
apps-loading = Chargement des applications depuis l’invité…
apps-badge-running = En cours
apps-badge-installing = Installation…
apps-badge-failed = Échec
apps-action-open = Ouvrir
apps-action-show = Afficher
apps-action-uninstall = Désinstaller…
apps-tile-window-count =
    { $count ->
        [one] { $count } fenêtre
       *[other] { $count } fenêtres
    }
apps-tile-installing-name = Installation de { $name }…
apps-tile-removing-name = Suppression de { $name }…
apps-error-inline = { $error }
apps-dismiss-error = Ignorer
apps-view-label = Vue
apps-view-window-tooltip = Utiliser la fenêtre classique du moteur pour l’affichage macOS
apps-view-app-windows-tooltip = Chaque fenêtre d’application invitée apparaît comme sa propre fenêtre hôte
apps-view-mac-mode-tooltip = Afficher tout le bureau macOS dans une seule fenêtre
apps-gate-no-capability-title = Ce moteur ne prend pas en charge les fenêtres d’applications
apps-gate-no-capability-body = Le paquet de moteur installé n’annonce pas la capacité window-stream. Installez un moteur plus récent pour utiliser App windows.
apps-gate-open-engine = Ouvrir les moteurs
apps-gate-start-stream-title = Démarrer en Stream
apps-gate-start-stream-body = Cette VM utilise le profil Window. La démarrer en Stream active App windows et retient Stream comme vue préférée.
apps-gate-start-stream = Démarrer en Stream
apps-gate-needs-stream-title = App windows nécessite le profil d’affichage Stream
apps-gate-needs-stream-body = Cette VM fonctionne avec le profil Window. Passer à Stream redémarre la machine virtuelle.
apps-gate-switch-stream = Passer à Stream…
apps-gate-vm-stopped-title = La machine virtuelle n’est pas démarrée
apps-gate-vm-stopped-body = Démarrez la VM en Stream pour lancer et gérer des applications.
apps-gate-session-title = App windows n’est pas attaché
apps-gate-session-body = Cette machine virtuelle fonctionne sans session de fenêtres d’applications. Redémarrez-la pour en attacher une.
apps-gate-login-title = En attente de la connexion macOS
apps-gate-login-body = App windows nécessite un utilisateur macOS connecté et cette VM est sur l’écran de connexion. Passez en Mac mode pour vous connecter une fois ou configurez la connexion automatique.
apps-gate-login-auto-note = Le provisionnement active la connexion automatique ; pour cette VM, connectez-vous une fois en Mac mode.
apps-gate-stream-failed-title = Le flux d’affichage n’est pas connecté
apps-gate-stream-failed-body = Redémarrez la machine virtuelle pour relancer le flux d’affichage.
apps-gate-agent-title = L’agent invité ne répond pas
apps-gate-agent-body = Vérifiez que la VM a fini de démarrer, que les outils invités sont activés et que l’agent invité est à jour. Appuyez ensuite sur Actualiser.
apps-gate-paused-note = La VM est en pause. Ouvrir une application ou appuyer sur Actualiser la réveille.
apps-gate-mac-mode-note = Vous êtes en Mac mode. Passez en App windows pour voir chaque application comme une fenêtre hôte distincte.
view-profile-label = Profil d’affichage
view-profile-window = Window
view-profile-stream = Stream
view-preferred-label = Vue préférée au démarrage
view-preferred-window = Window
view-preferred-app-windows = App windows
view-preferred-mac-mode = Mac mode
view-pref-saved = Vue préférée enregistrée
view-pref-saved-log = Vue préférée enregistrée dans vm.toml : { $mode }
view-preferred-note-running = Enregistré. Le nouveau profil d’affichage s’appliquera au prochain démarrage de la VM.
view-preferred-restart-now = Redémarrer maintenant…
view-restart-required = Redémarrez la VM pour appliquer le nouveau profil d’affichage.
view-switch-restart-title = Redémarrer pour changer de profil d’affichage ?
view-switch-restart-body = Passer de Window à Stream redémarre la machine virtuelle. Les applications en cours se ferment. Le disque et les fichiers sont conservés.
view-switch-restart-to-stream = Redémarrer en Stream
view-switch-restart-to-window = Redémarrer en Window
view-mode-switched-app-windows = Passé à App windows
view-mode-switched-mac-mode = Passé à Mac mode
stream-status-session = Session App windows
stream-status-stopped = Arrêté
stream-status-connecting = Connexion…
stream-status-connected = Connecté
stream-status-paused = En pause
stream-status-paused-idle = En pause (inactif)
stream-status-waking = Réveil…
stream-status-hibernating = Mise en veille prolongée…
stream-status-hibernated = En veille prolongée
stream-status-reconnecting = Reconnexion…
stream-status-stale-windows = La liste des fenêtres est obsolète
stream-status-waiting-login = En attente de la connexion macOS
stream-status-failed = Le flux d’affichage a échoué
stream-status-stopping = Arrêt…
stream-status-fps = { $fps } i/s
stream-status-windows =
    { $count ->
        [one] { $count } fenêtre
       *[other] { $count } fenêtres
    }
stream-step-starting = Démarrage de la VM…
stream-step-connecting = Connexion au flux d’affichage…
stream-step-syncing = En attente de la première image…
stream-step-hibernating = Enregistrement de la mémoire de la VM sur le disque…
stream-step-resuming = Restauration de la mémoire de la VM…
stream-step-waiting-login = En attente de la connexion macOS…
stream-status-manual-pause = Mettre en pause
stream-status-resume = Reprendre
stream-pause-tooltip = Met l’invité en pause avec QMP stop ; il se réveille à la saisie
stream-retry = Réessayer
stream-switch-mac-login = Passer en Mac mode
stream-capability-supported = pris en charge
stream-capability-absent = non pris en charge
stream-notice-no-aqua-session = macOS est sur l’écran de connexion. App windows nécessite un utilisateur connecté ; passez en Mac mode pour vous connecter ou activez la connexion automatique.
stream-notice-aqua-session-ready = Connecté ; les fenêtres d’applications sont disponibles
stream-notice-paused-idle = VM mise en pause après une inactivité sans fenêtre d’application.
stream-notice-reconnecting = Flux d’affichage perdu ; reconnexion…
stream-notice-reconnected = Flux d’affichage reconnecté
stream-notice-windows-stale = L’invité a cessé d’envoyer sa liste de fenêtres.
stream-notice-windows-fresh = La liste des fenêtres se met à nouveau à jour.
stream-notice-hibernating = Mise en veille prolongée de la VM…
stream-notice-hibernated = VM en veille prolongée
stream-notice-wake-by-input = Cliquez dans une fenêtre d’application pour réveiller la VM.
stream-notice-resumed = VM reprise
power-paused-idle-hint = En pause après { $minutes } min sans fenêtre d’application
stream-error-no-capability = Ce moteur ne peut pas exécuter le profil Stream (capacité window-stream absente).
stream-error-vnc-auth = Le flux d’affichage n’a pas pu s’authentifier auprès de la VM.
stream-error-vnc-protocol = Le protocole du flux d’affichage a échoué.
stream-error-vnc-connect = Impossible de se connecter au flux d’affichage de la VM.
stream-error-qmp = La connexion au moniteur de la VM a échoué.
stream-error-engine-start = Impossible de démarrer la VM en mode Stream.
stream-error-timeout = Le flux d’affichage n’a pas été prêt à temps.
stream-error-notice = Flux de fenêtres d’applications : { $error }
set-stream-eyebrow = Affichage
set-stream-title = App windows
set-stream-no-vm = Créez une machine virtuelle pour modifier ses paramètres de fenêtres d’applications.
set-stream-headless-res = Résolution headless maximale
set-stream-headless-res-note = Limite supérieure de l’affichage macOS en Stream. Les résolutions plus élevées consomment plus de processeur et de mémoire. S’applique au prochain démarrage.
set-stream-headless-res-option = { $width } × { $height }
set-stream-capability = Capacité du moteur window-stream : { $state }
act-stream-saved = Paramètres des fenêtres d’applications enregistrés
act-stream-saved-log = Paramètres des fenêtres d’applications enregistrés dans vm.toml.
act-stream-save-failed = Les paramètres des fenêtres d’applications n’ont pas été enregistrés : { $error }
set-power-eyebrow = Inactivité et alimentation
set-power-title = Alimentation
set-power-idle-pause = Mettre en pause si inactif
set-power-idle-pause-note = Met l’invité en pause lorsqu’aucune fenêtre d’application n’est ouverte, qu’aucune saisie n’arrive et qu’aucune tâche d’application n’est active. Ne s’applique qu’en vue App windows.
set-power-delay = Pause après
set-power-delay-option = { $minutes } min
set-power-wake = Réveil à la saisie
set-power-wake-note = Cliquer ou taper dans une fenêtre d’application reprend une VM en pause. Toujours activé.
set-power-scope-note = La pause d’inactivité ne s’applique qu’en vue App windows ; Mac mode ne met jamais en pause automatiquement.
set-power-saved = Paramètres d’alimentation enregistrés
set-power-saved-log = Paramètres d’alimentation enregistrés dans vm.toml.
set-power-save-failed = Les paramètres d’alimentation n’ont pas été enregistrés : { $error }
act-host-integration-cleaned-with-failures-log = le nettoyage de l'intégration au système s'est terminé avec des échecs : supprimés { $removed }, ignorés { $skipped }, échoués { $failed }
tray-state-attention = Action requise
stream-launch-needs-stream-profile = Cette VM fonctionne en profil Window. Passez-la en Stream pour ouvrir des applications dans des fenêtres de l'hôte.
stream-launch-app-failed = Impossible d'ouvrir { $target } : { $error }
stream-launch-app-not-found = Application introuvable dans l'invité : { $target }
stream-launch-app-not-wired = L'ouverture de { $target } sera connectée au registre d'applications.
stream-launch-vm-not-found = Aucune machine virtuelle nommée { $vm } n'a été trouvée.
stream-launch-hibernated = { $vm } est en hibernation. Reprenez-la ou supprimez son état enregistré dans Reims Studio avant d'ouvrir des applications.
stream-launch-vm-start-failed = Impossible de démarrer { $vm } en Stream : { $error }
stream-launch-timeout = La machine virtuelle n'a pas été prête pour les applications à temps.
stream-launch-busy = Trop de lancements d'applications sont en file d'attente. Réessayez dans un instant.
stream-launch-invalid-target = Identifiant d'application ou chemin .app non valide : { $target }
tray-notify-launch-failed-title = Reims Studio
tray-notify-launch-failed-body = { $error }
tray-notify-stream-profile-title = Les fenêtres d'applications nécessitent Stream
tray-notify-stream-profile-body = { $vm } fonctionne en profil Window. Ouvrez Reims Studio pour la basculer.
tray-notify-no-capability-title = Les fenêtres d'applications nécessitent un moteur plus récent
tray-notify-no-capability-body = Ce moteur ne peut pas exécuter le profil d'affichage Stream (capacité window-stream manquante).
tray-notify-login-required-title = Connectez-vous à macOS
tray-notify-login-required-body = { $vm } attend sur l'écran de connexion macOS. Ouvrez Reims Studio et passez en Mac mode pour vous connecter.
apps-toast-refreshed = Liste des applications mise a jour
apps-toast-installed = Installee : { $app }
apps-toast-uninstalled = Desinstallee : { $app }
apps-toast-launched = Ouverte : { $app }
apps-toast-install-started = Installation de { $name }…
apps-toast-uninstall-started = Desinstallation de { $app }…
apps-installer-staged-log = Installateur prepare dans share/.apps-inbox pour { $name } ({ $bytes } octets)
apps-installer-cleanup-failed-log = Impossible de supprimer le dossier de preparation { $dir } : { $error }
apps-install-body = Les fichiers sont copies dans le dossier partage de l'invite, installes dans l'invite, puis supprimes du dossier partage.
apps-install-from-file = Choisir un fichier .dmg ou .pkg…
apps-install-from-bundle = Choisir un paquet .app…
apps-install-pkg-note = Installer un .pkg execute l'installateur Apple en administrateur dans l'invite via l'assistant de paquets. Ne le faites que pour des paquets de confiance.
apps-install-pkg-helper-off = L'installation de paquets .pkg necessite l'assistant de paquets de l'invite. Activez-le d'abord dans Parametres → App windows.
apps-goto-pkg-helper = Activer dans les parametres
apps-install-dmg-note = Les images disque et paquets .app sont installes avec votre utilisateur invite sans droits administrateur ; l'image est montee en lecture seule et toujours demontee ensuite.
apps-install-start = Installer
apps-uninstall-confirm-title = Desinstaller { $app } ?
apps-uninstall-confirm = { $app } sera place dans la Corbeille dans l'invite. Les donnees utilisateur dans ~/Library sont conservees.
apps-uninstall-confirm-action = Desinstaller
apps-tile-pkg-wait = Installation avec droits administrateur dans l'invite…
apps-action-open-tooltip = Lancer { $app } dans l'invite
apps-action-show-tooltip = Mettre la fenetre de { $app } au premier plan
apps-action-uninstall-tooltip = Placer { $app } dans la Corbeille dans l'invite
apps-updated-now = Mis a jour a l'instant
apps-last-refresh = Mis a jour { $time }
apps-error-unsupported-arch = Cette application ne prend en charge que { $arch } ; l'invite est { $guest_arch } et ne peut pas l'executer.
apps-error-invalid-path = Le fichier d'installation a ete refuse car son chemin n'est pas sur.
apps-error-invalid-bundle = Le fichier ne contient pas de paquet .app valide.
apps-error-not-found = L'application est introuvable dans l'invite.
apps-error-already-exists = Une application du meme nom est deja installee dans l'invite.
apps-error-not-managed = Seules les applications installees via Reims Studio peuvent etre desinstallees ici.
apps-error-hash-mismatch = Le fichier d'installation a change apres sa preparation pour l'invite. Reessayez.
apps-error-needs-elevation = Cette operation necessite des droits administrateur via l'assistant de paquets de l'invite. Activez-le dans Parametres → App windows ou verifiez les autorisations dans l'invite.
apps-error-needs-accessibility = L'agent de l'invite a besoin de l'autorisation Accessibilite dans l'invite pour controler cette fenetre.
apps-error-no-aqua-session = Aucun utilisateur n'est connecte a macOS dans l'invite. Passez en Mac mode pour vous connecter ou activez la connexion automatique.
apps-error-timeout = L'operation dans l'invite a expire.
apps-error-busy = L'invite est occupe par une autre operation. Reessayez dans un instant.
apps-error-too-large = Le fichier est trop volumineux a installer ou le resultat depasse la limite de taille.
apps-error-unsupported = Cet agent de l'invite ne prend pas en charge cette operation. Mettez a jour les outils de l'invite.
apps-error-failed = L'operation a echoue dans l'invite : { $error }
set-stream-pkg-helper = Autoriser les installations .pkg en administrateur dans l'invite
set-stream-pkg-helper-note = Execute l'installateur Apple uniquement pour les fichiers .pkg prepares dans la boite partagee de l'invite, via l'assistant du demon root guest-tools. Necessite des outils invites a jour. Desactive par defaut.
set-stream-pkg-helper-status-on = Assistant de paquets actif
set-stream-pkg-helper-status-off = Assistant de paquets desactive
set-stream-pkg-helper-outdated = Les outils invites sont trop anciens pour l'assistant de paquets. Reinstallez d'abord les outils invites dans la VM.
shortcuts-eyebrow = Integration hote
shortcuts-title = Raccourcis et types de fichiers
shortcuts-meta = Raccourcis d'applications et types d'installateurs sur cet ordinateur
shortcuts-note = Les raccourcis ouvrent des applications dans la VM via Reims Studio. Les raccourcis et types de fichiers sont enregistres dans host-mutations.json afin que le nettoyage ne supprime que ce que le lanceur a cree.
shortcuts-unavailable = Les raccourcis hote ne sont pas disponibles sur ce systeme.
shortcuts-loading = Verification des raccourcis hote :
shortcuts-busy = Mise a jour des raccourcis hote :
shortcuts-failed = Echec des raccourcis hote : { $error }
shortcuts-nothing = Aucun raccourci hote a supprimer.
shortcuts-status-none = Aucun raccourci hote
shortcuts-status-active = { $count } actifs
shortcuts-status-needs-repair = A reparer
shortcuts-status-failed = Echec
shortcuts-state-off = Non cree
shortcuts-state-active = Actif
shortcuts-state-repair = A reparer
shortcuts-state-conflict = Conflit
shortcuts-state-failed = Echec
shortcuts-state-unsupported = Indisponible
shortcuts-windows-start = Raccourcis du menu Demarrer pour les applications installees
shortcuts-windows-start-note = Cree un raccourci dans le menu Demarrer pour chaque application installee qui l'ouvre dans Reims Studio.
shortcuts-windows-filetypes = Associer .dmg et .pkg a Reims Studio
shortcuts-windows-filetypes-note = Un double-clic sur une image disque ou un paquet l'ouvre dans Reims Studio pour cette VM (utilisateur actuel uniquement).
shortcuts-windows-appverb = Ajouter "Install in Reims Studio" pour les dossiers .app
shortcuts-windows-appverb-note = .app est un dossier, pas une extension : ajoute une action au menu contextuel classique de l'Explorateur et ne correspond qu'aux dossiers dont le nom finit par .app. Elle est enregistree avec les associations .dmg et .pkg.
shortcuts-linux-desktop = Entrees de bureau pour les applications installees
shortcuts-linux-desktop-note = Ecrit une entree .desktop par application installee qui l'ouvre dans Reims Studio.
shortcuts-linux-mime = Ouvrir les fichiers .dmg et .pkg avec Reims Studio
shortcuts-linux-mime-note = Enregistre les types MIME XDG et les gestionnaires par defaut ; refuse si un autre gestionnaire est deja defini. Necessite xdg-mime et update-mime-database.
shortcuts-linux-launcher-note = En execution comme AppImage ou via un wrapper Nix, les raccourcis visent ce fichier au lieu de l'executable interne.
shortcuts-per-app-title = Raccourcis d'applications dans { $vm }
shortcuts-per-app-empty = Aucune application enregistree pour cette VM. Actualisez la page Applications apres installation.
shortcuts-per-app-not-installed = Non installe dans cette VM
shortcuts-per-app-create = Creer un raccourci
shortcuts-per-app-remove = Supprimer
shortcuts-repair = Reparer les raccourcis
shortcuts-remove = Supprimer tous les raccourcis
shortcuts-remove-title = Supprimer les raccourcis hote ?
shortcuts-remove-body = Cela supprime les raccourcis du menu Demarrer, entrees de bureau, associations de fichiers et entrees de menu contextuel crees par Reims Studio. Rien de ce qu'ont cree d'autres applications n'est touche.
shortcuts-remove-confirm = Supprimer les raccourcis
shortcuts-applied = Raccourcis hote mis a jour : { $count } actifs.
shortcuts-removed = Raccourcis et entrees hote supprimes : { $count }.
shortcuts-repair-done = Raccourcis hote repares.
shortcuts-saved-log = raccourcis hote : { $message }
stream-install-invalid = Installateur invalide : { $target }
stream-install-failed = Impossible d'installer { $target } : { $error }

dash-snap-compress = Compresser les clusters (zstd)
dash-snap-compress-note = Reecrit les clusters avec la compression zstd ; pour cette execution seulement, non enregistre.
act-compacted-status-compressed = Disque compacte (compresse en zstd) : { $reclaimed } recuperes ({ $before } -> { $after })
act-compacted-compressed-log = La compression des clusters zstd est activee sur le disque compacte.
dash-snap-trim = Recuperer de l'espace dans macOS
dash-snap-trim-hint = Libere de l'espace libre dans l'invite en cours d'execution. Arretez ensuite la VM et compactez le disque pour rendre l'espace a l'hote.
dash-snap-trim-busy = Liberation de l'espace dans l'invite...
dash-snap-trim-unavailable = Le service d'applications de l'invite n'est pas encore connecte.
dash-snap-trim-last = Dernier nettoyage : { $trimmed } liberes ({ $free } libres avant, { $volume })
dash-snap-trim-last-unsupported = Dernier nettoyage : { $volume } ne peut pas etre nettoye ({ $free } libres)
disk-trim-not-running = Demarrez la VM avant de liberer de l'espace dans l'invite.
disk-trim-no-service = Le service d'applications de l'invite n'est pas connecte ; attendez le pont de l'invite et reessayez.
disk-trim-busy = Un nettoyage de l'invite est deja en cours.
disk-trim-done = { $trimmed } liberes dans l'invite sur { $volume } ({ $free } libres avant le nettoyage). Arretez la VM et compactez le disque pour rendre l'espace a l'hote.
disk-trim-done-log = nettoyage de l'invite : { $trimmed } liberes sur { $volume } (methode { $method }, { $free } libres avant le nettoyage)
disk-trim-not-apfs = { $volume } n'est pas un volume APFS ; le nettoyage n'est pris en charge que sur APFS.
disk-trim-unsupported = Le volume de l'invite { $volume } ne prend pas en charge trim ; l'espace ne peut pas etre recupere avec trimspace.
disk-trim-failed = Echec du nettoyage de l'invite : { $error }
disk-trim-failed-log = echec du nettoyage de l'invite : { $error }
vms-remove-installer = Supprimer l'image de l'installateur...
dash-remove-installer-title = Supprimer l'image de l'installateur ?
dash-remove-installer-desc = Supprime installer.img et libere { $size }. Reinstaller macOS plus tard necessitera de nouveau l'image de l'installateur.
dash-remove-installer-action = Supprimer l'image de l'installateur
act-remove-installer-missing = Aucune image d'installateur a supprimer.
act-remove-installer-running = Arretez la VM avant de supprimer l'image de l'installateur.
act-remove-installer-suspended = Reprenez ou supprimez l'etat de veille avant de supprimer l'image de l'installateur avec laquelle il a ete enregistre.
act-remove-installer-detach-failed = Impossible de detacher l'installateur : { $error }
act-remove-installer-image-failed = Impossible de supprimer l'image de l'installateur : { $error }
act-remove-installer-failed-log = echec de la suppression de l'image de l'installateur : { $error }
act-remove-installer-done = installer.img supprime, { $size } liberes.
act-remove-installer-already = L'image de l'installateur etait deja supprimee.
act-remove-installer-done-log = image de l'installateur supprimee de { $path } ({ $size } liberes)
