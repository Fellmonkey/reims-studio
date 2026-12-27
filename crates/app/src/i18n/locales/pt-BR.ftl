# Reims Studio — português (Brasil).
# Mesmo conjunto de chaves que en.ftl (o teste de integridade exige paridade).

# --- App chrome ---

nav-exit = Sair
nav-exit-tooltip = Fechar o Reims Studio
page-setup = Configuração
page-dashboard = Máquina virtual
page-engine = Motor
page-settings = Configurações
page-about = Sobre o Reims Studio
page-vms = Máquinas
vms-summary = { $count } VMs · { $running } em execução · { $disk } em disco
vms-summary-empty = Nenhuma VM analisada ainda
vms-loading = Carregando…
vms-refresh = Atualizar
vms-new-vm = Nova VM
vms-empty-title = Nenhuma VM ainda
vms-empty-hint = Crie sua primeira VM para começar.
vms-create-first = Criar VM
vms-only-active-hint = Esta é sua única VM até agora. Máquinas novas aparecem aqui depois que a configuração as cria.
vms-scan-failed-title = Não foi possível analisar a pasta de VMs
vms-scan-failed = Não foi possível analisar a pasta de VMs: { $error }
vms-active = Ativa
vms-state-broken = Com problema
vms-state-missing-config = Configuração ausente
vms-running-elsewhere = Em execução em outro lugar
vms-uptime = Tempo ativo { $time }
vms-disk-line = Disco: { $actual } usados
vms-disk-line-full = Disco: { $actual } usados de { $virtual } · { $count } instantâneos
vms-warning-mac = Mesmo endereço MAC que outra VM
vms-warning-port = A porta do anfitrião { $port } também é redirecionada por outra VM
vms-warning-installer = O instalador está anexado, mas installer.img está ausente
vms-warning-name-mismatch = O nome na configuração não corresponde a esta pasta
vms-warning-engine-missing = O pacote do motor não está instalado
vms-warning-engine-garbage = O id do motor registrado é inválido
vms-engine-catalog-hint = O motor está no catálogo — instale-o na página Motor
vms-suspended-hint = Esta VM está suspensa. Retome-a no painel após alternar para ela (a alternância chega em uma fase posterior).
vms-images = Imagens
vms-settings = Configurações da VM
vms-more = Mais ações
vms-open-folder = Abrir pasta
vms-create-snapshot = Criar instantâneo…
vms-active-delete-note = A VM ativa é excluída no painel, não aqui.
vms-active-manage = Gerencie a VM ativa no painel.
vms-img-system = Disco do sistema
vms-img-installer = Instalador
vms-img-boot = Inicialização (OpenCore)
vms-img-firmware = Firmware (OVMF)
vms-img-missing = Ausente
vms-img-overlay = overlay
vms-img-meta-only = Detalhes indisponíveis — mostrando apenas os tamanhos dos arquivos
vms-snapshots = Instantâneos
vms-prepare-installer = Preparar instalador…
vms-delete-desc = A VM { $name }, seu disco e seu estado salvo serão removidos permanentemente. Isso não pode ser desfeito.
vms-clone = Clonar…
vms-clone-title = Clonar { $name }
vms-clone-desc = Uma cópia de { $name } será criada como uma sobreposição no seu disco. O disco de origem fica somente leitura enquanto o clone existir, então mantenha a VM de origem parada. O clone recebe um novo endereço MAC e portas; o convidado pode pedir para você entrar nos serviços novamente.
vms-clone-action = Clonar
vms-clone-name-label = Nome da nova VM
vms-clone-installer = Ejete o instalador antes de clonar: uma VM com o instalador anexado não pode ser clonada.
vms-cloned = VM { $name } clonada de { $source }.
vms-storage-move-action = Mover armazenamento…
vms-storage-move-title = Mover armazenamento de { $name }
vms-storage-move-desc = Copia o disco e a imagem do instalador da VM para outra pasta, verifica as cópias, muda a VM para a nova pasta e remove as cópias antigas. A VM permanece desligada durante o processo.
vms-storage-move-current = Armazenamento atual: { $path }
vms-storage-move-use-default = Usar padrão
vms-storage-move-target = Os arquivos serão copiados para { $path }
vms-storage-move-note = Apenas disk.qcow2 e installer.img são movidos. vm.toml, OpenCore, firmware, tokens e a imagem de provisionamento ficam na pasta da VM; futuros downloads do instalador usam o cache installers da nova pasta.
vms-storage-move-start = Mover arquivos
vms-storage-move-running = Copiando arquivos: { $done } de { $total }
vms-storage-move-cancel = Cancelar movimentação
vms-storage-move-cancelling = Cancelando a movimentação do armazenamento…
vms-storage-move-cancelled = Movimentação cancelada; a VM continua usando sua pasta antiga.
vms-storage-move-done = Arquivos de { $name } movidos ({ $bytes }) para { $path }.
vms-storage-move-failed = Falha ao mover o armazenamento: { $error }
vms-storage-move-blocked-run = Pare a VM antes de mover seu armazenamento.
vms-storage-move-blocked-suspend = Retome ou descarte o estado suspenso antes de mover o armazenamento.
vms-storage-move-blocked-raw = Uma VM com raw-passthrough não tem imagem de disco do iniciador para mover.
settings-vm-storage-change = Alterar pasta de armazenamento…
settings-vm-storage-note = Move disk.qcow2 e installer.img para outra pasta; configuração e firmware ficam na pasta da VM.
vms-started = VM { $name } iniciada.
vms-stopped = VM { $name } parada.
vms-deleted = VM { $name } excluída.
vms-installer-prepared = Instalador preparado para { $name }.
vms-not-found = VM { $name } não encontrada — atualize a lista.
vms-already-running = A VM { $name } já está em execução.
vms-conflict = A VM { $name } compartilha um processo com a VM ativa; as ações foram recusadas.
vms-not-running = A VM { $name } não está em execução.
vms-start-broken = Não é possível iniciar { $name }: { $reason }
vms-start-needs-engine = Não é possível iniciar { $name }: seu pacote do motor não está instalado.
vms-start-missing-files = Não é possível iniciar { $name }: seu disco do sistema ou imagem de inicialização está ausente.
vms-start-blocked-installer = Não é possível iniciar { $name }: o instalador está anexado, mas installer.img está ausente. Use Preparar instalador… na seção Imagens.
action-kind-doctor = Verificação do anfitrião
action-kind-catalog = Atualização do catálogo
action-kind-install = Instalação do motor
action-kind-vm = Criação da VM
action-kind-launch = Inicialização da VM
action-kind-restart = Reinicialização da VM

# --- Setup wizard frame ---

setup-title = Configurar o Reims Studio
setup-subtitle = VM portátil com macOS
setup-step-of = Etapa { $current } de { $total }
step-welcome = Boas-vindas
step-doctor = Verificar este PC
step-engine = Escolher um motor
step-configure = Configurar o sistema convidado
step-install = Instalar o macOS
rail-done = Concluído
rail-in-progress = Em andamento
rail-pending = Pendente
action-back = Voltar
action-run-checks = Executar verificações
action-continue = Continuar
action-create-vm = Criar VM e continuar
action-continue-installer = Continuar para o instalador do macOS
action-open-dashboard = Abrir o painel
action-skip-setup = Pular configuração

continue-doctor-running = As verificações do anfitrião ainda estão em execução.
continue-doctor-first = Execute primeiro as verificações do anfitrião.
continue-doctor-blockers = Corrija primeiro os problemas bloqueantes.
continue-doctor-ack = Confirme os avisos para continuar.
continue-engine-first = Baixe e instale primeiro o motor selecionado.
continue-vm-creating = Criando a VM…
continue-guest-settings = Conclua as configurações do sistema convidado antes de continuar.
continue-macos-unsupported = O instalador incluído não consegue instalar o macOS { $version}; a família compatível mais recente é { $newest }.
continue-macos-too-new = O macOS { $version } só funciona em Macs com Apple Silicon, então não pode rodar nesta VM Intel; a família compatível mais recente é { $newest }.
continue-macos-build-online = A compilação { $version } só pode ser instalada a partir de uma imagem de instalação sem rede; a família compatível mais recente é { $newest }.
continue-installer-preparing = Preparando o instalador do macOS…
continue-vm-starting = Inicializando a máquina virtual…
continue-installer-failed = O instalador falhou. Pressione Repetir instalador para tentar de novo.
continue-qemu-waiting = Aguardando o QEMU iniciar…
continue-vm-failed = A VM não iniciou. Pressione Iniciar VM para tentar de novo.

# --- Welcome step and the language picker ---

welcome-title = Bem-vindo ao Reims Studio
welcome-greeting = Olá!
welcome-body-lead = Execute o macOS Tahoe no Windows e no Linux sem compilar nada.
welcome-body-detail = O programa verifica seu PC, baixa um motor verificado, anexa o instalador do macOS e inicia a VM. A única coisa que você mesmo precisará baixar é o próprio macOS.
welcome-body-note = Nada é baixado até você escolher um motor.
language-title = Idioma
language-subtitle = Escolha um idioma. Você pode mudar depois nas Configurações.
language-search-placeholder = Buscar idiomas…
language-system = Sistema
language-follow-system = Idioma do sistema
language-system-unsupported = O idioma do seu sistema ({ $tag }) ainda não está disponível.
language-no-match = Nenhum idioma corresponde a “{ $query }”.
language-saved = Idioma atualizado.
language-not-saved = O idioma não foi salvo: { $error }
appearance-not-saved = A aparência não foi salva: { $error }

# --- Floating update card ---

update-available = Atualização disponível
update-pill = Atualização v{ $version }
update-available-body = A versão { $version } está disponível. Você tem a v{ $current }.
update-download = Baixar
update-downloading = Baixando v{ $version }
update-progress = { $done } / { $total } · { $rate }/s
update-progress-done = { $done } baixados · { $rate }/s
update-ready = Atualização pronta
update-ready-body = A versão { $version } foi baixada e verificada.
update-restart-install = Reiniciar para instalar
update-failed = A atualização falhou
update-retry = Tentar de novo
update-cancel = Cancelar
update-collapse = Recolher cartão de atualização
update-dismiss = Dispensar atualização
github-star = Favoritar no GitHub
github-starred = Favoritado ✓
github-star-title = Gostando do Reims Studio?
github-star-body = Dê uma estrela ao projeto no GitHub — isso ajuda outras pessoas a encontrá-lo.
github-star-later = Depois
github-star-dismiss = Fechar
engine-update-available = Atualização do motor disponível
engine-update-available-body = Uma compilação de motor { $channel } mais recente, { $new }, está disponível. Esta VM usa { $current }.
engine-update-ready-body = A compilação de motor { $channel } { $new } foi baixada e está pronta para ser aplicada.
engine-update-install = Atualizar motor
engine-update-apply = Aplicar atualização
engine-update-view = Ver compilação
engine-update-dismiss = Dispensar atualização do motor
engine-update-collapse = Recolher o aviso de atualização do motor
engine-update-expand = Expandir o aviso de atualização do motor
engine-update-meta = Compilada em { $date } · { $size }
engine-update-running-note = A VM está em execução: o download termina primeiro; a aplicação aguarda a parada.
engine-update-suspended-note = Esta VM tem um estado suspenso: retome-o ou descarte-o antes de aplicar o novo motor.

# --- Doctor fix help modal ---

help-steps = Etapas
help-docs = Documentação oficial
help-close = Fechar

# --- Settings: appearance ---

settings-appearance-eyebrow = Preferências
settings-appearance-title = Aparência
appearance-note = Os modos escuro e claro compartilham as mesmas variáveis de design do shadcn, por isso a disposição nunca muda bruscamente.
appearance-light = Tema claro
appearance-dark = Tema escuro
appearance-system = Tema do sistema
appearance-following = O tema atual segue o do seu sistema ({ $mode }).
appearance-current = Atualmente: { $mode }.
appearance-mode-light = Claro
appearance-mode-dark = Escuro
appearance-base-color = Cor base
appearance-accent = Destaque: { $accent }
appearance-accent-label = Destaque
appearance-accent-none = nenhum
appearance-radius = Raio dos cantos
appearance-autoupdate = Verificar atualizações automaticamente
appearance-autoupdate-note = Do GitHub Releases; a instalação reinicia o programa.
appearance-update-channel = Canal de atualização do programa
appearance-update-channel-note = Stable acompanha as versões publicadas; Alpha e Dev, os pré-lançamentos do GitHub.
app-update-channel-stable = Stable
app-update-channel-alpha = Alpha
app-update-channel-dev = Dev
engine-updates-title = Atualizações do motor
engine-updates-note = Oferecer compilações de motor mais recentes dos canais selecionados. Hoje apenas o Master é publicado; os outros canais passam a valer quando publicarem. Desmarcar todos os canais desativa as ofertas de atualização do motor.
engine-channel-master = Master
engine-channel-development = Development
engine-channel-patched = Patched
appearance-tray = Ocultar na bandeja ao fechar a janela
appearance-tray-note = Fechar a janela a oculta na bandeja do sistema (onde a ocultação real não está disponível, ela minimiza para a barra de tarefas); o programa continua em execução.
cfg-shell-eyebrow = Shell
cfg-shell-title = Bandeja e inicialização
cfg-autostart-app = Iniciar no login (oculto)
cfg-autostart-app-note = Cria um atalho de inicialização (Windows) ou entrada de autostart (Linux) que abre o Reims Studio com --background, oculto na bandeja.
cfg-autostart-app-note-no-tray = Sem um ícone na bandeja, ou onde o ocultamento real não está disponível, a janela permanece visível em vez de se ocultar na bandeja.
cfg-autostart-vm = Iniciar a VM ao abrir o app
cfg-autostart-vm-note = Uma vez por abertura, no painel: inicia a VM ou a retoma se suspensa.
appearance-on = Ligado
appearance-off = Desligado
appearance-saved = Aparência salva.

# --- Setup: Doctor step ---

doctor-eyebrow = Diagnóstico
doctor-title = Verificação do anfitrião
doctor-meta = Verificações reais do anfitrião
doctor-badge-complete = Verificações concluídas
doctor-badge-not-run = Verificações não executadas
doctor-checking = Verificando este PC...
doctor-probes-hint = As verificações do anfitrião podem levar alguns segundos.
doctor-not-run-title = As verificações ainda não foram executadas.
doctor-not-run-hint = Pressione Executar verificações na etapa anterior.
doctor-blockers =
    { $count ->
        [one] { $count } bloqueio
       *[other] { $count } bloqueios
    }
doctor-warnings =
    { $count ->
        [one] { $count } aviso
       *[other] { $count } avisos
    }
doctor-passed =
    { $count ->
        [one] 1 verificação aprovada
       *[other] { $count } verificações aprovadas
    }
doctor-apply-fix = Aplicar correção: { $title }
doctor-how-to-fix = Como corrigir
doctor-restart = Reiniciar o PC
doctor-restart-confirm = Clique de novo para confirmar a reinicialização
doctor-ack-body = Os avisos precisam da sua confirmação para continuar.
doctor-ack-label = Entendo os avisos
doctor-best-effort = Alguns dados do anfitrião são aproximados; problemas bloqueantes são sempre considerados.
doctor-rerun = Repetir verificações

# --- Setup: Engine step ---

engine-empty-title = Ainda não há compilações do motor
engine-empty-hint = Baixe o índice publicado no GitHub e depois escolha uma compilação para este anfitrião.
engine-empty-action = Baixar do GitHub
engine-none-channel = Ainda não há compilações publicadas para este canal. Atualize do GitHub ou escolha outro canal.
engine-cancel-download = Cancelar download
engine-download-failed = O download falhou
engine-retry-install = Repetir instalação
engine-installed = Instalado
engine-download-install = Baixar e instalar
engine-ai-summary = Resumo de IA
engine-no-changelog = Nenhum registro de alterações publicado ainda.
engine-meta-line = ABI { $abi } · macOS { $range } · { $size }
kv-channel = Canal
kv-host = Anfitrião
kv-built = Compilado
kv-source-commit = Commit de origem
kv-qemu-commit = Commit do QEMU
engine-history = Histórico de commits
engine-copy-url = Copiar URL de download
engine-open-release = Abrir a página do GitHub Releases
engine-select-hint = Selecione uma compilação para ver seus detalhes.
engine-eyebrow = Seleção do motor
engine-title = Escolher um motor
engine-meta = Versão publicada no GitHub
engine-refresh = Atualizar do GitHub
engine-source-remote = Origem: versão publicada no GitHub
engine-source-cached = Origem: cópia local
engine-source-none = Origem: nenhuma
action-copy = Copiar
channel-help-master = Revisão fixada do projeto original — o canal padrão e conservador.
channel-help-development = Revisões fixadas mais recentes do projeto original, com as correções mais recentes de WHPX e iGPU (sob solicitação).
channel-help-patched = Projeto original fixado mais correções do mantenedor procedentes de `patches/*.patch` (sob solicitação).

# --- Setup: Configure step ---

cfg-eyebrow = Sistema convidado
cfg-title = Configurar a VM
cfg-meta = Os padrões funcionam
cfg-system-title = Sistema
cfg-hardware-title = Hardware
cfg-guest-title = Ferramentas do convidado e automação
cfg-name = Nome
cfg-name-placeholder = nome da VM
cfg-version-question = Qual versão do macOS você vai instalar?
cfg-installer-source = Origem do instalador
cfg-kind-online = Com rede
cfg-kind-offline = Sem rede
cfg-kind-custom = Imagem personalizada
cfg-kind-existing = Disco existente
cfg-online-note = Baixa a imagem de recuperação da Apple (~1 GB). A versão mais recente do macOS é baixada durante a instalação.
cfg-offline-note = Baixa o instalador completo do macOS { $version } (13-20 GB) para que a VM instale sem rede. A imagem fica na pasta portátil.
cfg-custom-note = Usa uma imagem que você já tem. Nada é baixado: informe abaixo o caminho para uma imagem DMG ou raw.
cfg-existing-note = Usa uma imagem de disco que você já tem (qcow2, raw ou VMDK). Ela é convertida para qcow2 na pasta da VM; seu arquivo original não é alterado e nada é baixado.
cfg-existing-path = Caminho do disco existente
cfg-existing-path-placeholder = <path>/to/disk.qcow2
cfg-image-path = Caminho da imagem
cfg-image-path-placeholder = <path>/to/installer.dmg
cfg-storage-label = Pasta de armazenamento
cfg-storage-placeholder = Padrão (dentro da pasta de dados)
cfg-storage-browse = Escolher pasta…
cfg-storage-browse-failed = Não há seletor de pastas disponível aqui; digite o caminho da pasta no campo.
cfg-storage-note = Os arquivos grandes da VM (disco do sistema, imagem do instalador e downloads do instalador) ficam em { $path }. Deixe vazio para mantê-los na pasta de dados.
cfg-created-title = VM criada. O que fazer na Recuperação do macOS:
recovery-steps = Na Recuperação do macOS: abra o Utilitário de Disco, formate o maior QEMU HARDDISK Media (~137 GB) como APFS, saia do Utilitário de Disco e escolha Reinstalar macOS e o novo Macintosh HD.
recovery-note = O macOS Base System bloqueado, de 2,5 GB, é o próprio instalador, não o destino da instalação; o disco de ~134 MB é o OpenCore. O programa não pode formatar o disco do sistema convidado: o macOS ainda não foi iniciado.
cfg-network-title = Acessível deste PC e da sua rede
cfg-fwd-ssh = SSH só neste PC (127.0.0.1:2222)
cfg-fwd-smb = Compartilhamento de arquivos na sua rede (porta 1445)
cfg-fwd-screen = Compartilhamento de tela na sua rede (porta 5900)
cfg-keymap-title = Combinações de teclas para o comando key da CLI
cfg-keymap-raw = Como nomeadas
cfg-keymap-mac = Atalhos do macOS
cfg-keymap-note = Atalhos do macOS envia o Ctrl do anfitrião como Cmd ao convidado, então key ctrl+c copia. O mapeamento por modificador fica em Configurações.
cfg-network-note = Os redirecionamentos de rede serão aplicados a partir da próxima inicialização. Um serviço aberto na sua rede é acessível por qualquer dispositivo dessa rede.
cfg-version-placeholder = Selecionar versão do macOS
cfg-version-label = Versão
cfg-version-hint = Digite qualquer versão que o instalador incluído consiga instalar: um número de versão (26.4), um nome comercial (tahoe), latest ou uma compilação para instalação sem rede.
cfg-version-recommend = 26.4+ recomendado para todos os apps da Apple
cfg-version-empty = Nenhuma sugestão correspondente — o valor digitado é mantido.
cfg-version-latest = Versão mais recente
cfg-ram = RAM
cfg-gib = { $n } GiB
cfg-ram-hint = Memória livre do anfitrião ≈ { $free } GiB · recomendado { $rec } GiB
cfg-disk = Disco do sistema
cfg-disk-hint = Espaço livre no volume ≈ { $free } GiB · recomendado { $rec } GiB
cfg-disk-low-space = Maior que o espaço livre mostrado: o disco fino cresce conforme o macOS o preenche, fique de olho no espaço livre.
cfg-vcpus = vCPUs
cfg-vcpus-hint = Anfitrião: { $logical } lógicas / { $physical } físicas · recomendado { $rec }
cfg-resolution-placeholder = Selecionar resolução
cfg-resolution-label = Resolução
cfg-resolution-recommended = { $res } (recomendada)
cfg-custom = Personalizada
cfg-native-hint = Sua tela é { $res}; ela está marcada como recomendada.
cfg-default-hint = 1920x1080 é o padrão recomendado.
cfg-recommended-badge = Recomendado

# --- Setup: Install step ---

install-eyebrow = Configuração do sistema convidado
install-title = Instalar o macOS
install-meta = Lista de verificação
install-host-applied = Configurações do anfitrião aplicadas automaticamente
install-host-pending = Configurações do anfitrião pendentes
install-auto-body = Tudo abaixo foi feito automaticamente:
install-badge-vm = VM criada
install-badge-firmware = Firmware e disco preparados
install-badge-idle = Instalador não iniciado
install-badge-preparing = Preparando o instalador
install-badge-attached = Instalador anexado
install-badge-failed = O instalador falhou
install-error = Erro do instalador: { $error }
install-kind-online = A imagem de recuperação da Apple está anexada como installer.img.
install-kind-offline = O instalador completo baixado está anexado como installer.img.
install-kind-custom = Sua imagem está anexada como installer.img.
install-kind-existing = Seu disco existente é importado como disk.qcow2.
install-qemu-running = QEMU em execução
install-qemu-failed = O QEMU não iniciou
install-vm-not-started = A VM ainda não iniciou
install-launch-error = Erro de inicialização: { $error }
install-running-note = O instalador do macOS está sendo executado na janela da VM.
install-auto-start-note = A VM inicia automaticamente quando o instalador estiver pronto.
install-retry = Repetir instalador
install-start-vm = Iniciar VM
install-offline-note = Instalações sem rede começam com a rede da VM desativada; a rede é restaurada ao ejetar o instalador.
install-clipboard-note = Para ativar a sincronização da área de transferência, execute no Terminal, quando o macOS iniciar:
install-import-running = Importando disco existente
install-import-ready = Disco importado
install-import-progress = Importando disco… { $pct }%
install-import-cancel = Cancelar importação
install-import-retry = Tentar importar de novo

# --- Doctor findings (re-rendered from code/variant/params) ---

finding-filesystem-fat = O FAT32 não comporta um disco de VM; use NTFS, exFAT, ext4 ou APFS.
finding-filesystem-exfat = O exFAT precisa de uma compactação QCOW2 periódica para recuperar espaço.
finding-filesystem-unknown = Sistema de arquivos { $fs } não reconhecido; portabilidade não verificada.
finding-memory-warning = Apenas { $mib } MiB disponíveis; abaixo de 4096 MiB, o convidado pode ficar sem memória.
finding-virtualization-blocker = Ative VT-x ou SVM na BIOS ou UEFI.
finding-virtualization-warning = Não foi possível confirmar a virtualização do firmware; verifique VT-x ou SVM na BIOS ou UEFI.
finding-whpx-pending-reboot = Reinicie para ativar o WHPX antes de iniciar a VM.
finding-whpx-disabled = Ative o Windows Hypervisor Platform nos Recursos do Windows e reinicie.
finding-whpx-no-hypervisor = O WHPX está ligado mas nenhum hipervisor roda: ative VT-x ou AMD-V no firmware do PC.
finding-hyperv-hypervisor-blocker = Ative o recurso Microsoft Hyper-V Hypervisor e reinicie (dism /online /enable-feature /featurename:Microsoft-Hyper-V-Hypervisor /all).
finding-whpx-reset-warning = Esta versão do Windows não tem WHvResetPartition: reiniciar o macOS reiniciará, portanto, toda a VM (reinicialização a frio como solução alternativa).
finding-color-depth-warning = O wgpu está desativado abaixo de 24 bits de profundidade de cor.
finding-wgpu-warning = A interface continua usando tiny-skia com profundidade de cor de 16 bits.
finding-kernel-too-old = O Linux { $version } é antigo demais: nas versões anteriores à 7.2, um udmabuf sobre páginas grandes é formado incorretamente e uma GPU AMD passa a usar páginas erradas do sistema convidado. Instale um núcleo mais novo.
finding-kernel-unparseable = Não foi possível interpretar a versão do núcleo.
finding-kernel-unknown = Versão do núcleo desconhecida.
finding-kvm-blocker = Adicione o usuário ao grupo kvm e verifique /dev/kvm.
finding-kvm-ignore-msrs-ok = kvm.ignore_msrs=Y: acessos MSR não suportados são ignorados, como recomenda o passthrough USB.
finding-kvm-ignore-msrs-off = kvm.ignore_msrs é N: o passthrough USB pode falhar quando o kernel encontra um MSR que ele não trata. Ative o parâmetro do módulo kvm (escreva Y em /sys/module/kvm/parameters/ignore_msrs, ou persista options kvm ignore_msrs=Y) para ignorá-los.
finding-kvm-ignore-msrs-unknown = kvm.ignore_msrs não pôde ser lido, então o suporte ao passthrough USB não foi verificado.
finding-xkbcommon-x11-ok = libxkbcommon-x11 está presente: a interface gráfica pode iniciar.
finding-xkbcommon-x11-blocker = libxkbcommon-x11.so.0 está ausente: a interface gráfica fecha ao iniciar antes de qualquer janela. Instale libxkbcommon-x11-0 (no Debian/Ubuntu: sudo apt install libxkbcommon-x11-0).
finding-udmabuf-blocker = Conceda acesso de leitura e escrita a /dev/udmabuf para convidados AMD.
finding-udmabuf-group = Conceda acesso de leitura e escrita a /dev/udmabuf para convidados AMD. Ele pertence ao grupo { $group }.
finding-vulkan-no-loader = Nenhum carregador Vulkan encontrado; instale o ambiente de execução Vulkan para o driver da sua GPU.
finding-vulkan-no-vulkaninfo = O vulkaninfo não está instalado: a lista de GPUs não pôde ser verificada.
finding-vulkan-no-gpu = Nenhuma GPU compatível com Vulkan encontrada; o convidado não tem como gerar a imagem.
finding-vulkan-ge-13-below-13 = A GPU oferece Vulkan { $version }, abaixo da versão 1.3 exigida pelo reims-vgpu; a VM recua para VMware SVGA. Atualize o driver da GPU (ex.: Intel Graphics DCH) se o hardware oferecer suporte.
finding-vulkan-ge-13-unknown-version = Não foi possível ler a versão Vulkan das GPUs; o reims-vgpu pode ficar inutilizável.
finding-vm-max-map-count-unreadable = Não foi possível ler /proc/sys/vm/max_map_count.
finding-vm-max-map-count-low = { $count }: numa GPU NVIDIA, depois de cerca de { $uncopied } MiB dos { $gib } GiB de uma nova VM, seus buffers são copiados, o que é mais lento. Eleve o valor para { $raise } nos ajustes do anfitrião.
finding-lru-gen-min-ttl-ms-guard-on = { $value }: quando o núcleo não consegue manter na memória as páginas usadas nos últimos { $value } ms, ele encerra um processo — que pode ser o QEMU mesmo com RAM livre. O valor 0 desativa isso; os ajustes do anfitrião aplicam.
finding-usb-warning = Dispositivos USB que não são concentradores precisam da regra udev do projeto original e do grupo kvm; a configuração do anfitrião aplica ambos os requisitos.
finding-bridge-linux-missing = { $count } VM(s) usam a rede em ponte, mas faltam pré-requisitos para a ponte TAP no Linux: { $missing }. Os modos NAT e desativado funcionam; aplique a correção bridge-prepare ou instale o que falta.
finding-audio-disabled = O áudio está desativado; Safari e YouTube podem exibir um erro.
finding-audio-no-output = Sem dispositivo de saída: as VMs funcionam sem som.
finding-audio-no-input = Sem dispositivo de gravação (microfone): as VMs gravam silêncio.
finding-desktop-windowed =
    { $count ->
        [one] { $count } VM abre uma janela, mas isto não é uma sessão de área de trabalho: inicie-a a partir de uma sessão de área de trabalho ou execute-a sem console gráfico.
       *[other] { $count } VMs abrem uma janela, mas isto não é uma sessão de área de trabalho: inicie-as a partir de uma sessão de área de trabalho ou execute-as sem console gráfico.
    }
finding-desktop-warning = Sem sessão de área de trabalho; VMs sem console gráfico ainda funcionam.
finding-gpu-fallback-layer = Um carregador antigo ou IDs de GPU idênticos exigem vk-gpu-select via VK_ADD_LAYER_PATH.
finding-gpu-blocked-elevation = Execute o programa sem elevação: o carregador ignora camadas quando executado com UAC.
finding-gpu-icd-none = A verificação ICD não encontrou nenhuma GPU física.
finding-engine-not-ready = O pacote do motor ainda não está pronto: { $error }
finding-guest-agent-ok = O agente convidado reporta a versão atual ({ $version }).
finding-guest-agent-outdated = O agente convidado está desatualizado: o convidado reporta { $reported }, o programa contém { $expected }. Reinstale-o pelas Ferramentas do convidado no painel.
finding-guest-agent-legacy = O agente convidado é a compilação shell legada, não o agente Rust atual deste programa ({ $expected }). Reinstale-o pelas Ferramentas do convidado no painel.
finding-reims-util-no-answer = Incluso, mas o --version não respondeu.
finding-reims-util-missing = Ausente: sem ele, não é possível preparar o instalador do macOS.
finding-ambrosia-warning = O firmware arm64 não está armazenado em cache; a primeira inicialização de uma VM arm64 o baixa.
finding-vm-suspend-ok = A suspensão está pronta: o capture-replay é testado empiricamente na inicialização da VM e mantido apenas onde a cópia é exata.
finding-vm-suspend-engine = Este motor não anuncia vm-suspend; a suspensão em disco está indisponível.
finding-vm-suspend-opted-out = A suspensão está desativada por METAL2VULKAN_CAPTURE_REPLAY=0 no ambiente.
finding-vm-suspend-forced = METAL2VULKAN_CAPTURE_REPLAY=1 força o capture-replay sem o teste; um driver que copia com erro pode corromper as texturas.
finding-vm-suspend-gpu-unknown = Nenhuma GPU foi testada ainda: a exatidão da suspensão é decidida pelo teste empírico do motor na inicialização da VM.
finding-vm-memory-warning = A memória da VM “{ $ram }” não é um número; as recomendações partem de um valor padrão de { $default } MiB.
finding-clip-tool-missing-warning = O auxiliar de área de transferência reims-clip-tool incluído não foi encontrado ao lado do programa (e nenhuma substituição REIMS_CLIP_TOOL utilizável está definida): a sincronização da área de transferência passa então para a pasta de transferência temporária e pode não chegar à área de trabalho do convidado até que o auxiliar esteja presente. Reinstale o pacote para restaurar o auxiliar.
finding-usbdk-unverified-warning = Uma VM configura a passagem USB, mas não foi possível verificar se WinUSB/UsbDk estão instalados. Se um dispositivo não conectar, instale ou atualize o UsbDk (ou o driver WinUSB) e tente novamente.
finding-monitors-unknown-warning = Sessão Wayland nativa detectada (WAYLAND_DISPLAY está definido e DISPLAY não): a enumeração de monitores é uma aproximação sysfs, então o posicionamento da janela e as escolhas de monitor de destino podem ser imprecisos.

# --- Doctor panel chrome ---

doctor-area-host = Anfitrião e sistema
doctor-area-windows = Windows / WHPX
doctor-area-graphics = Gráficos
doctor-area-linux = Núcleo do Linux e dispositivos
doctor-area-audio = Áudio
doctor-area-other = Outras verificações
doctor-panel-total = { $total } verificações agrupadas por área; abra uma seção para detalhes.
doctor-area-all-passed =
    { $count ->
        [one] 1 verificação aprovada.
       *[other] Todas as { $count } verificações aprovadas.
    }
doctor-area-more-passed =
    { $count ->
        [one] Mais 1 verificação aprovada.
       *[other] Mais { $count } verificações aprovadas.
    }

# --- Verdict / installer badges (ui/format) ---

verdict-not-run = verificações não executadas
verdict-ready = anfitrião pronto
verdict-blockers =
    { $count ->
        [one] o anfitrião apresenta 1 bloqueio
       *[other] o anfitrião apresenta { $count } bloqueios
    }
verdict-ready-warnings =
    { $count ->
        [one] anfitrião pronto com 1 aviso
       *[other] anfitrião pronto com { $count } avisos
    }
installer-badge-idle = Instalador não preparado
installer-badge-failed = Instalador: { $error }

# --- Telemetry meters ---

tel-meter-memory = Memória
tel-meter-processor = Processador
tel-meter-storage = Armazenamento
tel-measuring = Medindo o anfitrião…
tel-ram-rss = RSS do sistema convidado { $rss } · { $res } reservados · { $avail } disponíveis
tel-ram-running = { $guest } reservados ao sistema convidado · { $avail } disponíveis ao anfitrião
tel-ram-planned = { $avail } disponíveis de { $total } · { $res } planejados ao sistema convidado
tel-cpu-guest = Sistema convidado { $pct }% de um núcleo · carga do anfitrião { $load }% em { $n } CPUs lógicas
tel-cpu-running = { $vcpus } vCPUs do sistema convidado · { $load }% de carga total em { $n } CPUs lógicas
tel-cpu-planned = { $n } CPUs lógicas · { $vcpus } vCPUs planejadas ao sistema convidado
tel-storage-caption = { $guest } de disco do sistema convidado · { $free } livres em { $mount }
seg-vm-rss = RSS da VM
seg-guest = Convidado
seg-system = Sistema
seg-free = Livre
seg-vm = VM
seg-busy = Ocupado
seg-idle = Ocioso
seg-vm-disk = Disco da VM
seg-other = Outro
tel-eyebrow = Recursos
tel-title = Anfitrião e sistema convidado
tel-meta = Medições em tempo real

# --- Dashboard ---

dash-state-failed = falhou: { $error }
dash-state-running = em execução
dash-state-suspended = suspensa
dash-state-stopped = parada
dash-uptime-line = Em execução há { $time }
dash-uptime-s = { $s } s
dash-uptime-m = { $m } min { $s } s
dash-uptime-h = { $h } h { $m } min
dash-unknown = desconhecido
snap-age-just-now = agora mesmo
snap-age-min = há { $n } min
snap-age-hours = há { $n } h
snap-age-yesterday = ontem
snap-age-days = há { $n } d
snap-age-months = há { $n } meses
snap-age-years = há { $n } anos
dash-engine-recorded = { $id } (registrado para esta VM)
dash-engine-none = Nenhum motor selecionado — abra a página Motor.
dash-engine-channel = { $id }
kv-engine = Motor
dash-kv-display = Tela
dash-kv-suspend = Suspender / retomar
dash-suspend-supported = suportado
dash-suspend-needs = precisa de um motor com vm-suspend
dash-suspend-supported-engine = suportada por esta compilação do motor
dash-suspend-needs-engine = precisa de um motor com capacidade vm-suspend (página Motor)
dash-machine-eyebrow = Máquina
dash-machine-title = macOS convidado
dash-installer-callout-title = Instalador do macOS anexado
dash-installer-callout-body = Esta VM inicializará o instalador do macOS (Recuperação), não o sistema instalado. Ejete o instalador para iniciar seu Mac.
dash-eject-installer = Ejetar instalador
dash-suspended-title = VM suspensa
dash-suspended-body = Salva { $when } · { $size } · { $ram } MiB de RAM · { $vcpus } vCPUs · { $res }. Retome para continuar ou descarte o estado salvo.
dash-saved-line = Salva { $when } · { $size } · retome para continuar de onde parou
dash-start-hint = Inicie a VM para ver sua tela ao vivo.
dash-bridge-healthy = Ponte operacional
dash-bridge-unreachable = Ponte inacessível
act-start-vm = Iniciar VM
act-stop-vm = Parar VM
act-suspend-vm = Suspender VM
act-resume-vm = Retomar VM
act-restart-vm = Reiniciar VM
act-fullscreen-vm = VM em tela cheia
act-fullscreen-hotkey-unavailable = O atalho de tela cheia não pôde ser registrado (talvez já esteja em uso).
act-force-stop-vm = Forçar parada da VM
act-delete-vm = Excluir VM
dash-stop = Parar
dash-tip-snapshot = Instantâneo (a VM precisa estar parada)
dash-suspend = Suspender
dash-tip-discard = Descartar estado de suspensão
dash-tip-qmp = Atualizar o estado QMP
dash-tip-restart = Reiniciar a VM
dash-tip-force-stop = Forçar parada da VM (desliga na hora)
dash-tip-prepare-installer = Preparar instalador do macOS
dash-boot-installer-title = Inicializar o instalador em vez do seu Mac?
dash-boot-installer-desc = O instalador ainda está anexado e seu disco já usa { $usage }. Iniciar agora inicializará o instalador do macOS (Recuperação), não o sistema instalado.
dash-not-now = Agora não
dash-boot-installer-action = Inicializar instalador
dash-already-in-use = já em uso
dash-restore-title = Restaurar o instantâneo { $name }?
dash-restore-desc = O estado atual do disco será substituído por este instantâneo. As alterações feitas desde então serão perdidas. Essa operação é irreversível.
dash-restore-action = Restaurar disco
dash-delete-title = Excluir o instantâneo { $name }?
dash-delete-desc = Este ponto de restauração será excluído permanentemente. O disco ativo não muda.
dash-delete-action = Excluir instantâneo
dash-create-title = Criar o instantâneo { $name }?
dash-create-desc = O estado atual do disco é salvo como ponto de restauração. O disco ativo não muda.
dash-create-action = Criar instantâneo
dash-delete-vm = Excluir VM…
dash-keep-files = Manter arquivos do disco
dash-delete-vm-title = Excluir esta VM?
dash-delete-vm-desc = A VM, seu disco e seu estado salvo serão removidos permanentemente. Isso não pode ser desfeito.
dash-delete-vm-desc-keep = O registro da VM e o estado salvo serão removidos, mas seus arquivos de disco permanecerão no lugar. Isso não pode ser desfeito.
dash-delete-vm-action = Excluir VM
dash-force-stop-title = Forçar a parada desta VM?
dash-force-stop-desc = A VM desligará imediatamente, sem um encerramento limpo. O trabalho não salvo do convidado será perdido.
dash-force-stop-action = Forçar parada
dash-snap-eyebrow = Instantâneos
dash-snap-title = Pontos de restauração
dash-snap-intro = A restauração substitui o estado atual do disco. Os instantâneos cobrem apenas disk.qcow2.
dash-snap-not-loaded = Os instantâneos não foram carregados
dash-snap-not-loaded-hint = Atualize para listar os pontos de restauração desta VM.
dash-refresh-list = Atualizar lista
dash-snap-list-failed = Não foi possível listar os instantâneos
dash-snap-summary =
    { $used } usados de { $total } · { $count ->
        [one] { $count } instantâneo
       *[other] { $count } instantâneos
    } · a ordem da cadeia é a ordem de criação (#1 é o mais antigo)
dash-snap-none = Nenhum instantâneo ainda.
snap-col-name = Nome
snap-col-created = Criado
snap-col-age = Idade
snap-col-vm-state = Estado da VM
snap-col-actions = Ações
dash-snap-caption = Os instantâneos qcow2 internos compartilham clusters com o disco ativo.
dash-snap-latest = Mais recente
dash-snap-with-state = com estado da VM · { $size }
dash-snap-disk-only = só disco
dash-restore = Restaurar
dash-delete = Excluir
dash-snap-compact-hint = Exclua os instantâneos acima para compactar o disco.
dash-snap-name-ph = nome opcional (automático por padrão)
dash-snap-take = Criar instantâneo
dash-snap-compact = Compactar disco
dash-resize-disk = Redimensionar disco
dash-resize-title = Redimensionar disco
dash-resize-current = Tamanho atual: { $size }
dash-resize-new-size = Novo tamanho
dash-resize-warning = Redimensionar apenas aumenta o disco e não pode ser desfeito diminuindo-o. Faça um instantâneo antes de redimensionar.
dash-resize-confirm = Redimensionar disco
dash-resize-pending = O APFS ainda não foi expandido: { $before } -> { $after }. Expanda-o no Terminal do convidado e depois marque como concluído.
dash-resize-copy-cmd = Copiar comando de expansão
dash-resize-mark-done = Marcar como expandido
dash-resize-preview = { $current } -> { $new } (+{ $delta })
dash-net-title = Rede
dash-net-none = Nenhuma porta encaminhada.
dash-fwd-file-sharing = Compartilhamento de arquivos
dash-fwd-custom-net = Personalizado (sua rede)
dash-fwd-custom-pc = Personalizado (este PC)
dash-fwd-line = { $label }: { $addr } → convidado: { $port }
dash-scope-pc = Só este PC
dash-scope-net = Sua rede
dash-remove = Remover
dash-add-ssh = Adicionar SSH
dash-add-file-sharing = Adicionar compartilhamento de arquivos
dash-add-screen-sharing = Adicionar compartilhamento de tela
dash-host-port = Porta do anfitrião
dash-guest-port = Porta do sistema convidado
dash-every-interface = Todas as interfaces
dash-add-forward = Adicionar encaminhamento
dash-net-note = As mudanças serão aplicadas a partir da próxima inicialização. Os encaminhamentos em todas as interfaces são acessíveis por qualquer dispositivo da sua rede.
dash-net-firewall-note = Seu firewall pode pedir permissão para o QEMU em redes privadas para estes encaminhamentos. Permita apenas as privadas: nenhum encaminhamento é necessário para que este anfitrião alcance o convidado, e nenhum será solicitado enquanto esta seção não contiver encaminhamentos para todas as interfaces.
dash-net-mode-nat = Rede: NAT (rede do usuário)
dash-net-mode-bridge = Rede: em ponte via { $uplink }
dash-net-mode-off = Rede: desativada (apenas link de gestão)
net-mode-title = Modo de rede
net-mode-nat = NAT
net-mode-bridge = Ponte
net-mode-off = Desativado
net-mode-bridge-note = O convidado entra na rede deste PC pelo adaptador escolhido e recebe seu próprio endereço na sua LAN.
net-mode-off-note = O convidado está sem rede: não alcança a rede deste PC nem a internet. A área de transferência e as ferramentas de arquivos continuam funcionando pelo link de gestão.
net-uplink-label = Adaptador de uplink
net-uplink-pick = Escolha um adaptador de uplink…
net-uplink-required = Escolha primeiro um adaptador de uplink com fio — o modo ponte não pode iniciar sem um.
net-uplink-none = Nenhum adaptador listado ainda. Execute as verificações do anfitrião (Doctor) para enumerar os adaptadores de rede deste PC.
net-capture-missing = A rede em ponte precisa de um driver de captura (TAP-Windows ou Npcap) para capturar quadros do adaptador físico, e nenhum está instalado. Instale o driver TAP-Windows e execute as verificações do anfitrião (Doctor) novamente.
net-bridge-linux-missing = Faltam pré-requisitos para a ponte TAP no Linux: { $missing }. Instale o iproute2 e carregue o módulo tun, se forem nomeados, ou aplique a correção bridge-prepare no Doctor para criar a ponte reimsbr0. Os modos NAT e desativado funcionam.
net-wireless-unsupported = Uplink Wi-Fi ainda não suportado
net-forwards-nat-only = O encaminhamento de portas só funciona com a rede NAT, então está desativado neste modo.
net-bridge-stats = Tráfego da ponte: { $sent } enviados · { $received } recebidos · { $dropped } descartados
net-tap-stats = Tráfego TAP: { $sent } bytes enviados · { $received } bytes recebidos · { $dropped } descartados
act-vm-network-saved = Modo de rede salvo — será aplicado na próxima inicialização.
act-vm-network-saved-log = Modo de rede salvo em vm.toml.
act-vm-network-not-saved = Não foi possível salvar o modo de rede: { $error }
dash-dns-title = DNS do anfitrião para o convidado
dash-dns-mode-off = Desativado
dash-dns-mode-system = Sistema
dash-dns-mode-doh = DoH
dash-dns-badge-active = DNS ativo
dash-dns-badge-stale = DNS desatualizado
dash-dns-badge-pending = DNS pendente
dash-dns-badge-off = DNS desativado
dash-dns-badge-still-active = DNS ainda ativo
dash-dns-stale-hint = O proxy DNS do convidado está em execução, mas seu binário ou configuração é anterior à aplicação atual — reaplique-o no convidado.
dash-dns-still-active-hint = O DNS do anfitrião está desativado aqui, mas o proxy do convidado ainda está em execução — execute o comando de desativação no convidado para pará-lo.
dash-dns-pending-hint = O DNS do anfitrião está ativado, mas o proxy do convidado ainda não se reportou ativo — aplique-o no convidado, se ainda não o fez.
dash-dns-off-hint = O convidado resolve os nomes por si só; nada é perguntado ao anfitrião.
dash-dns-endpoint = Endpoint DoH
dash-dns-preset-cloudflare = Cloudflare
dash-dns-preset-google = Google
dash-dns-preset-alidns = AliDNS
dash-dns-preset-custom = Personalizado
dash-dns-save-endpoint = Salvar endpoint
dash-dns-test = Testar resolução
dash-dns-copy-apply = Copiar comando de aplicação
dash-dns-copy-disable = Copiar comando de desativação
dash-dns-saved = Configurações DNS salvas
dash-dns-saved-log = Configuração DNS do anfitrião salva em vm.toml.
dash-dns-not-saved = Não foi possível salvar as configurações DNS: { $error }
dash-dns-endpoint-invalid = Endpoint DNS não salvo: { $error }
dash-dns-test-failed = A consulta DNS de teste falhou: { $error }
dash-bridge-running = Ponte em funcionamento
dash-bridge-starts = A ponte inicia com a VM
dash-clip-active = Sincronização da área de transferência ativa
dash-ime-active = Ponte IME ativa
dash-ime-active-hint = O texto do IME do Windows vai direto ao convidado.
dash-ime-needs-agent = Ponte IME ativa, mas o agente convidado ainda não está conectado
dash-ime-hint = Digitando em japonês ou russo com um IME? Ative a ponte IME nas Configurações (Tela).
dash-clip-active-hint = Copie em um lado: o texto aparece no outro.
dash-clip-needs-setup = A área de transferência precisa de uma configuração única no sistema convidado
dash-clip-setup-hint = Execute uma vez o comando abaixo no Terminal do sistema convidado. Depois, o texto copiado e colado é sincronizado automaticamente nos dois sentidos.
dash-clip-stopped-hint = A sincronização da área de transferência começa com a VM; o comando de configuração única do sistema convidado se encontra abaixo.
dash-clip-off = Área de transferência desativada
dash-agent-outdated = Agente convidado desatualizado: o convidado reporta { $reported }, o programa contém { $expected }
dash-agent-legacy = O agente convidado é a compilação shell legada
dash-agent-reinstall = Reinstalar agente convidado
dash-clip-summary = Área de transferência: { $detail }
dash-tools-intro = Sincronização da área de transferência e transferência de arquivos pela rede privada do sistema convidado.
dash-tools-clipboard = Área de transferência
dash-copy-command = Copiar comando
dash-guest-network = Rede do sistema convidado
dash-kv-frontmost = App em primeiro plano
dash-kv-guest-windows = Janelas do sistema convidado
dash-tools-share-title = Pasta compartilhada
dash-kv-on-this-pc = Neste PC
dash-share-mount-note = Montado no macOS em ~/ReimsShare.
dash-kv-incoming = Entrada
dash-share-incoming-note = No macOS, eles aparecem em ~/ReimsShare/incoming.
dash-open-share = Abrir pasta compartilhada
dash-open-incoming = Abrir pasta de entrada
dash-send-to-guest = Enviar ao app convidado em primeiro plano
dash-send-to-guest-picker = Escolher arquivos para enviar
dash-kv-guest-url = URL do sistema convidado
dash-bridge-portal-note = Portal da ponte no macOS (área de transferência e arquivos).
dash-kv-dav = Endereço WebDAV no macOS
dash-dav-note = Endereço da pasta compartilhada no macOS; o agente do sistema convidado a monta automaticamente.
dash-tools-eyebrow = Ferramentas do sistema convidado
dash-tools-title = Arquivos e área de transferência
dash-insp-no-vm-toml = sem vm.toml
dash-insp-cpu = { $l } lógicas / { $p } físicas
dash-insp-not-sampled = ainda sem medição
dash-insp-qmp-no-reply = ainda sem resposta
dash-insp-qmp-not-queried = ainda não consultado
act-yes = sim
act-no = não
dash-kv-graphics = Gráficos
dash-kv-disk = Disco
dash-kv-cpu = CPU
dash-kv-qmp = QMP
dash-kv-suspended = Suspensa
dash-insp-eyebrow = Inspetor
dash-insp-title = Detalhes da sessão
dash-log-hide = Ocultar registro do programa
dash-log-show = Mostrar registro do programa
dash-log-empty = Nenhuma entrada ainda.
dash-log-pause = Pausar
dash-log-resume = Retomar
dash-log-latest = Última
dash-log-title = Registro do programa
dash-log-tab-app = App
dash-log-tab-qemu = QEMU
dash-log-tab-serial = Serial
dash-log-search-placeholder = Pesquisar nos logs…
dash-log-errors-only = Somente erros
dash-log-matches =
    { $count ->
        [one] { $count } correspondência
       *[other] { $count } correspondências
    }
dash-log-match-prev = Correspondência anterior
dash-log-match-next = Correspondência seguinte
dash-log-copy-visible = Copiar visível
dash-log-copy-all = Copiar tudo
dash-log-refresh = Atualizar
dash-log-export = Exportar diagnósticos
dash-log-empty-app = Nenhuma entrada ainda.
dash-log-empty-qemu = Nenhum log do QEMU ainda.
dash-log-empty-serial = Nenhum log serial ainda.
dash-log-truncated = Log truncado — linhas antigas foram descartadas.
dash-log-showing-last = Mostrando as últimas { $shown } de { $total } linhas.
dash-log-vm-launch = Inicialização da VM
dash-log-unseen =
    { $count ->
        [one] 1 erro não visto
       *[other] { $count } erros não vistos
    }
dash-log-large-copy-title = Copiar um log grande?
dash-log-large-copy-body =
    { $count ->
        [one] Este texto de log é grande (1 linha). Copiá-lo coloca o texto inteiro na área de transferência.
       *[other] Este texto de log é grande ({ $count } linhas). Copiá-lo coloca o texto inteiro na área de transferência.
    }
dash-log-large-copy-anyway = Copiar mesmo assim
dash-log-resize-hint = Arraste para redimensionar; clique duplo para a altura padrão.
diag-export-title = Pacote de diagnóstico exportado
diag-export-running = Exportando diagnósticos…
diag-export-host = Verificações do anfitrião (Doctor)
diag-export-log = Achados nos logs
diag-export-files = Arquivos incluídos
diag-export-summary = Resumo
diag-export-checklist = Antes de enviar
diag-export-check-attach = Anexe o arquivo .zip exportado como está.
diag-export-check-steps = Descreva as etapas que reproduzem o problema.
diag-export-check-vmjson = O vm.json dentro do arquivo já tem os segredos removidos.
diag-export-check-secrets = Não anexe settings.toml nem tokens separadamente.
diagfinding-gpu-device-lost-title = Dispositivo gráfico perdido
diagfinding-gpu-device-lost-desc = O dispositivo gráfico relatou um erro de perda de dispositivo e parou de responder. Reiniciar a VM geralmente resolve uma perda pontual do dispositivo.
diagfinding-gpu-vulkan-floor-title = Nenhum dispositivo gráfico adequado
diagfinding-gpu-vulkan-floor-desc = Nenhuma GPU física ou driver atendia aos requisitos mínimos do Vulkan, então a tela não pôde iniciar corretamente.
diagfinding-whpx-unavailable-title = Aceleração de hardware indisponível
diagfinding-whpx-unavailable-desc = O Windows relatou o hipervisor WHPX indisponível, então a aceleração de virtualização por hardware não pode ser usada.
diagfinding-qmp-closed-title = Canal de controle fechado
diagfinding-qmp-closed-desc = O canal de controle QMP foi fechado durante o uso da VM, o que pode interromper operações de início, parada ou prévia.
diagfinding-host-memory-limit-title = Limite de memória do anfitrião atingido
diagfinding-host-memory-limit-desc = Uma alocação foi recusada além do limite de memória do anfitrião da VM, derivado da RAM do convidado. Aumentar a RAM da VM aumenta o limite.
diagfinding-low-memory-hint-title = Falta de memória nos logs
diagfinding-low-memory-hint-desc = Os logs mencionam falta de memória ou falhas de alocação. Fechar aplicativos que consomem muita memória no anfitrião ou aumentar a RAM da VM pode ajudar.
diag-export-copy-summary = Copiar resumo
diag-export-copy-path = Copiar caminho do arquivo
diag-export-show-folder = Mostrar pasta de relatórios
diag-export-no-log-findings = Nenhuma assinatura conhecida encontrada nos logs.
diag-export-host-ok = As verificações do anfitrião estão bem — sem bloqueios ou avisos.
dash-preview-waiting = Aguardando o primeiro quadro ao vivo…
dash-preview-stopped-tip = A VM está parada
dash-preview-no-frame = Nenhum quadro ao vivo ainda
dash-preview-error = Pré-visualização indisponível: { $error }
dash-preview-live = Pré-visualização ao vivo · captura de tela QMP
dash-preview-last = Último quadro · mantido enquanto a VM está parada
dash-preview-starts = Último quadro · exibido ao iniciar a VM
dash-preview-title = Pré-visualização ao vivo

# --- Catalog line ---

catalog-line = { $id } · { $size } · macOS { $range }
engine-built-label = { $name } de { $date }
cfg-image-browse = Procurar…
cfg-fwd-ssh-tip = Seguro: acessível apenas deste PC via 127.0.0.1 — nada é exposto à sua rede. SSH para o convidado a partir do anfitrião.
cfg-fwd-smb-tip = Permite que outros dispositivos da sua rede acessem as pastas compartilhadas ReimsShare (compartilhamento de arquivos).
cfg-fwd-screen-tip = Permite que outros dispositivos da sua rede vejam e controlem a tela do convidado (Compartilhamento de tela).
doctor-engine-after-choice = Motor: verificado novamente após você escolher um motor na próxima etapa — nada para corrigir ainda em uma instalação nova.
month-1 = jan.
month-2 = fev.
month-3 = mar.
month-4 = abr.
month-5 = mai.
month-6 = jun.
month-7 = jul.
month-8 = ago.
month-9 = set.
month-10 = out.
month-11 = nov.
month-12 = dez.

# --- Host fixes (localized at display by code/variant/params) ---

fix-whpx-title = Windows Hypervisor Platform
fix-whpx-done = Já ativado. As VMs funcionam com WHPX.
fix-whpx-pending = O Windows pedirá direitos de administrador; reinicie depois de ativar.
fix-tap-windows-title = Driver de pacotes TAP-Windows
fix-tap-windows-done = Um driver de captura já está instalado. A rede em modo ponte pode capturar quadros.
fix-tap-windows-pending = Instala o driver TAP-Windows silenciosamente (preparação do driver, criação do adaptador e união ao adaptador físico; direitos de administrador solicitados uma vez); sem assistente de instalação.
help-tap-windows-title = Instalar o driver de pacotes TAP-Windows
help-tap-windows-description = O modo de rede em ponte captura quadros do adaptador físico por meio de um driver de pacotes (Npcap ou TAP-Windows). Sem ele, as VMs em modo ponte se recusam a iniciar (os modos NAT e desligado não são afetados). A correção instala o driver TAP-Windows silenciosamente a partir da cópia incluída no programa e une o adaptador ao físico automaticamente (um prompt de administrador no máximo na primeira inicialização em modo ponte).
help-tap-windows-step-1 = Pressione Instalar o TAP-Windows (no Doctor ou na seção de ponte do assistente) e confirme o prompt de administrador do Windows.
help-tap-windows-step-2 = Quando concluir, execute as verificações novamente. As VMs em modo ponte com adaptador TAP alcançarão então a LAN diretamente em velocidade de cabo — downloads do instalador ≈4× mais rápidos que com NAT, medido.
help-tap-windows-doc-1 = TAP-Windows upstream (OpenVPN)
net-tap-install = Instalar driver TAP-Windows
net-tap-speed-note = TAP direto: ≈4× downloads do instalador do macOS mais rápidos que com NAT, medidos no anfitrião de referência (~210 MB/min vs. ~50 MB/min de crescimento do disco durante a cópia do payload).
fix-hyperv-hypervisor-title = Microsoft Hyper-V Hypervisor
fix-hyperv-hypervisor-done = Já ativado. O WHPX tem seu hipervisor.
fix-hyperv-hypervisor-pending = O Windows pedirá direitos de administrador; reinicie depois de ativar.
fix-udmabuf-title = Carregar o módulo udmabuf
fix-udmabuf-detail = A memória do sistema convidado chega à GPU via /dev/udmabuf; sem ele, o convidado pode falhar em resolução 4K.
fix-kvm-title = Adicionar este usuário ao kvm
fix-kvm-detail = Entre novamente após esta alteração para acessar /dev/kvm.
fix-kvm-ignore-msrs-title = Ativar kvm.ignore_msrs
fix-kvm-ignore-msrs-detail = kvm.ignore_msrs está desativado: o passthrough USB pode falhar quando o kernel encontra um MSR que ele não trata. A correção escreve Y no parâmetro do módulo e persiste options kvm ignore_msrs=Y no modprobe.d.
fix-vm-max-map-count-title = Aumentar vm.max_map_count
fix-vm-max-map-count-detail = Valor atual { $current }; mínimo necessário { $want }: numa GPU NVIDIA, sem isso as visões do sistema convidado são copiadas.
fix-lru-gen-min-ttl-ms-title = Desativar a proteção MGLRU
fix-lru-gen-min-ttl-ms-detail = min_ttl_ms é { $value }: o núcleo pode encerrar o QEMU mesmo com RAM livre. O valor 0 desativa a proteção.
fix-usb-title = Regra de acesso direto por USB
fix-usb-detail = Permite que o QEMU abra os dispositivos USB do anfitrião sem privilégios de root; é necessário fazer novo login ou reconectar o dispositivo.
fix-raw-disks-title = Regra de acesso a discos brutos
fix-raw-disks-detail = Permite que o QEMU abra discos brutos sem root: adiciona sua conta ao grupo disk e instala uma regra udev para dispositivos de disco. Entre novamente depois de aplicar.
fix-bridge-prepare-title = Criar a ponte reimsbr0
fix-bridge-prepare-detail = Cria a ponte do kernel vazia reimsbr0 à qual as VMs em modo ponte no Linux conectam seu dispositivo TAP. Ao iniciar uma VM em ponte, seu uplink escolhido se junta a esta ponte uma vez. Precisa do iproute2 (o comando ip).
fix-restart-title = Reiniciar o PC
fix-restart-detail = Reinicie para que as novas configurações do anfitrião entrem em vigor.

# --- Toast finish ---

toast-done = { $label } — concluído
toast-failed = { $label } — falhou
toast-action-review = Revisar
toast-action-reinstall = Reinstalar
toast-dismiss = Dispensar notificação
act-completed-in = Concluído em { $ms } ms

# --- Tray ---

tray-open = Abrir o Reims Studio
tray-quit = Sair
tray-state-running = Em execução
tray-state-stopped = Parada
tray-state-suspended = Suspensa
tray-state-busy = Ocupada
tray-screenshot = Captura de tela

# --- Fix-help modal entries ---

help-generic-title = Como corrigir este problema detectado
help-generic-description = Esta verificação precisa de uma mudança fora do programa. Siga a descrição mostrada com o problema.
help-generic-step-1 = Leia atentamente o texto do problema acima.
help-generic-step-2 = Aplique a mudança recomendada no anfitrião.
help-generic-step-3 = Pressione Repetir verificações no Doctor para verificar o resultado.
help-generic-doc-1 = Arquivos de instalação do projeto original
help-virtualization-title = Ativar a virtualização por hardware
help-virtualization-description = VT-x (Intel) ou AMD-V/SVM precisam estar ligados no firmware do PC. O Reims Studio não pode mudar configurações do firmware por você.
help-virtualization-step-1 = Salve seu trabalho e reinicie o PC.
help-virtualization-step-2 = Entre na configuração do firmware com Del, F2, F10 ou Esc ao aparecer a primeira tela de inicialização.
help-virtualization-step-3 = Encontre Advanced / CPU Configuration / Northbridge e ative Intel Virtualization Technology (VT-x) ou AMD-V / SVM.
help-virtualization-step-4 = Salve e saia. Deixe o PC iniciar normalmente.
help-virtualization-step-5 = Abra o Reims Studio de novo e pressione Repetir verificações no Doctor.
help-virtualization-doc-1 = Microsoft: ativar a virtualização
help-virtualization-doc-2 = Intel: artigo de suporte VT-x
help-virtualization-doc-3 = AMD: AMD-V
help-whpx-title = Ativar o Windows Hypervisor Platform
help-whpx-description = WHPX é o recurso que o Windows usa para executar VMs QEMU. O programa pode ativá-lo, mas o Windows pedirá direitos de administrador e será preciso reiniciar.
help-whpx-step-1 = Pressione Aplicar correção abaixo deste problema.
help-whpx-step-2 = Confirme a solicitação de administrador do Windows (UAC). O Reims Studio nunca eleva privilégios silenciosamente.
help-whpx-step-3 = Quando o programa oferecer Reiniciar o PC, clique duas vezes para confirmar, ou reinicie o Windows você mesmo.
help-whpx-step-4 = Após a reinicialização, abra o Reims Studio e pressione Repetir verificações.
help-whpx-doc-1 = Microsoft: visão geral da API WHPX
help-whpx-doc-2 = Microsoft: ativar o Hyper-V
help-whpx-doc-3 = install.ps1 do projeto original (referência)
help-hyperv-hypervisor-title = Ativar o Microsoft Hyper-V Hypervisor
help-hyperv-hypervisor-description = O WHPX roda no próprio hipervisor Microsoft Hyper-V Hypervisor, então o Windows Hypervisor Platform sozinho não basta. O programa pode ativar os dois, mas o Windows pedirá direitos de administrador e será preciso reiniciar.
help-hyperv-hypervisor-step-1 = Pressione Aplicar correção abaixo deste problema.
help-hyperv-hypervisor-step-2 = Confirme a solicitação de administrador do Windows (UAC). O Reims Studio nunca eleva privilégios silenciosamente.
help-hyperv-hypervisor-step-3 = Quando o programa oferecer Reiniciar o PC, clique duas vezes para confirmar, ou reinicie o Windows você mesmo.
help-hyperv-hypervisor-step-4 = Após a reinicialização, abra o Reims Studio e pressione Repetir verificações.
help-hyperv-hypervisor-doc-1 = Microsoft: visão geral da API WHPX
help-hyperv-hypervisor-doc-2 = Microsoft: ativar o Hyper-V
help-vulkan-title = Instalar um driver de GPU com suporte a Vulkan
help-vulkan-description = O sistema convidado gera a imagem por meio do driver Vulkan da sua GPU. Sem ele, a VM não tem com o que desenhar.
help-vulkan-step-1 = Instale o driver mais recente da NVIDIA, AMD ou Intel para sua GPU.
help-vulkan-step-2 = Reinicie se o instalador pedir.
help-vulkan-step-3 = Opcionalmente, instale o SDK Vulkan para obter vulkaninfo, que permite ao Doctor listar suas GPUs.
help-vulkan-step-4 = Pressione Repetir verificações no Doctor. Se apenas a ferramenta vulkaninfo estiver faltando, isso não é mais um erro.
help-vulkan-doc-1 = Khronos: SDK Vulkan
help-vulkan-doc-2 = Banco de dados de hardware compatível com Vulkan
help-vulkan-doc-3 = install-ctl.sh do projeto original (referência)
help-udmabuf-title = Carregar o módulo de kernel udmabuf
help-udmabuf-description = A memória do convidado chega à GPU por /dev/udmabuf. Sem ele, o convidado pode travar em resoluções 4K.
help-udmabuf-step-1 = Clique em Aplicar correção neste achado.
help-udmabuf-step-2 = Se /dev/udmabuf continuar ausente, reinicie o PC e clique em Repetir verificações.
help-kvm-title = Obter acesso a /dev/kvm
help-kvm-description = O grupo kvm dá acesso ao dispositivo de virtualização por hardware. Sem ele, a VM não inicia ou fica muito lenta.
help-kvm-step-1 = Clique em Aplicar correção para adicionar seu usuário ao grupo kvm.
help-kvm-step-2 = Saia e entre de novo (ou reinicie) e clique em Repetir verificações.
help-vm-max-map-count-title = Aumentar vm.max_map_count
help-vm-max-map-count-description = Os mapeamentos de memória do convidado precisam de um map count maior, principalmente com GPU NVIDIA.
help-vm-max-map-count-step-1 = Clique em Aplicar correção: o valor é elevado agora e persistido em /etc/sysctl.d para o próximo boot.
help-vm-max-map-count-step-2 = Clique em Repetir verificações no Doctor para conferir o novo valor.
help-lru-gen-min-ttl-ms-title = Desativar a proteção MGLRU contra thrashing
help-lru-gen-min-ttl-ms-description = Um min_ttl_ms diferente de zero deixa o kernel recuperar memória do QEMU mesmo com RAM livre, o que pode matar a VM.
help-lru-gen-min-ttl-ms-step-1 = Clique em Aplicar correção para definir 0 e persistir via tmpfiles.
help-lru-gen-min-ttl-ms-step-2 = Clique em Repetir verificações no Doctor para conferir a mudança.
help-kvm-ignore-msrs-title = Ativar kvm.ignore_msrs
help-kvm-ignore-msrs-description = Com kvm.ignore_msrs desativado, o kernel recusa acessos MSR que ele não trata, o que pode fazer o passthrough USB falhar.
help-kvm-ignore-msrs-step-1 = Clique em Aplicar correção para escrever Y em /sys/module/kvm/parameters/ignore_msrs e persistir options kvm ignore_msrs=Y em /etc/modprobe.d/reims-studio-kvm-ignore-msrs.conf.
help-kvm-ignore-msrs-step-2 = Clique em Repetir verificações no Doctor para conferir a mudança.
help-usb-title = Configurar o passthrough USB no anfitrião
help-usb-description = No Linux, uma regra udev permite ao QEMU abrir os dispositivos USB do anfitrião sem root. No Windows, instale o UsbDk ou vincule o dispositivo ao driver WinUSB (por exemplo com o Zadig); sem um deles, o QEMU não consegue abrir o dispositivo.
help-usb-step-1 = No Linux, clique em Aplicar correção para gravar a regra udev e recarregar o udev. No Windows, instale o UsbDk ou use o Zadig para vincular o dispositivo ao WinUSB.
help-usb-step-2 = Reconecte o dispositivo ou entre de novo e clique em Repetir verificações.
help-raw-disks-title = Abrir discos brutos para repasse no Linux
help-raw-disks-description = O QEMU precisa de acesso de leitura e escrita ao dispositivo de disco bruto. No Linux, esse acesso vem do grupo disk mais uma regra udev; sem eles o dispositivo permanece fechado e nenhum disco bruto pode ser oferecido.
help-raw-disks-step-1 = Pressione Aplicar correção: sua conta é adicionada ao grupo disk e a regra udev para dispositivos de disco é instalada e recarregada.
help-raw-disks-step-2 = Entre novamente (ou reinicie) e pressione Repetir verificações no Doctor.
help-bridge-prepare-title = Preparar a rede em ponte no Linux
help-bridge-prepare-description = No modo ponte no Linux, a NIC do convidado se conecta a um dispositivo TAP do kernel em uma ponte do anfitrião, então o anfitrião precisa de iproute2, /dev/net/tun e uma interface de ponte. Sem eles, uma VM em ponte não iniciará (NAT e desativado funcionam).
help-bridge-prepare-step-1 = Pressione Aplicar correção: a ponte vazia reimsbr0 é criada e ativada (uma solicitação de elevação).
help-bridge-prepare-step-2 = Depois inicie a VM em ponte: seu dispositivo TAP e o uplink escolhido se juntam a reimsbr0 automaticamente na primeira inicialização.
help-restart-title = Reiniciar o PC
help-restart-description = Algumas mudanças do anfitrião só valem depois de reiniciar.
help-restart-step-1 = Salve seu trabalho e feche os programas abertos.
help-restart-step-2 = Clique em Reiniciar PC (duas vezes para confirmar) e abra o Reims Studio de novo.
guest-window-wayland-unavailable = As opções de janela do convidado não funcionam numa sessão Wayland nativa: o Wayland não expõe as janelas de outros aplicativos. Entre com X11 ou XWayland para usar o modo sem bordas ou a trava de proporção.

# --- About page ---

about-title = macOS no Windows e no Linux
about-body = Um programa portátil para executar macOS no QEMU com OpenCore, uma ponte para a área de transferência do sistema convidado e uma pré-visualização ao vivo da tela. Sem instalador e sem chaves de registro: tudo se encontra na pasta ao lado do executável.
about-install-eyebrow = Instalação
about-install-title = Esta pasta portátil
about-meta-paths = caminhos
about-kv-root = Pasta raiz
about-kv-settings = Configurações
about-kv-vm-state = Estado da VM
about-kv-bridge = Ponte
about-bridge-healthy = operacional
about-bridge-unreachable = inacessível
about-bridge-not-running = não está em execução
about-kv-suspend = Suspensão
about-suspend-supported = suportado por este motor
about-suspend-not-supported = não suportado por este motor
about-kv-theme = Tema
about-open-folder = Abrir pasta portátil
about-copy-diagnostics = Copiar diagnóstico
about-export-diagnostics = Exportar pacote de diagnóstico
act-export-diagnostics-done = Pacote de diagnóstico salvo em { $path }
act-export-diagnostics-failed = Não foi possível exportar o diagnóstico: { $error }
act-drop-too-many = A pasta arrastada tem arquivos demais (limite de { $limit } arquivos)
act-drop-too-large = O arquivo arrastado é grande demais para ser enviado ao convidado: { $path }
act-guest-files-delivered-log = Arquivos do convidado entregues em { $path }
act-clipboard-files-applied-log =
    Arquivos da área de transferência do convidado copiados para a área de transferência do anfitrião ({ $count ->
        [one] { $count } arquivo em { $path }
        *[other] { $count } arquivos em { $path }
    })
act-clipboard-files-staged = Arquivos do convidado salvos em { $path }
act-clipboard-files-not-applied = Não foi possível copiar os arquivos do convidado para a área de transferência do anfitrião; haverá nova tentativa (salvos em { $path })
act-clipboard-text-not-applied = Não foi possível copiar o texto do convidado para a área de transferência do anfitrião; haverá nova tentativa ({ $error })
act-clipboard-text-skipped = O texto do convidado não pôde ser colocado na área de transferência do anfitrião após { $attempts } tentativas; ele é ignorado para o próximo conteúdo prosseguir
act-clipboard-image-applied-log = Imagem da área de transferência do convidado copiada para a área de transferência do anfitrião
act-clipboard-image-not-applied = Não foi possível copiar a imagem do convidado para a área de transferência do anfitrião
act-clipboard-image-staged = Imagem do convidado salva em { $path } (copiar imagens para a área de transferência do anfitrião está indisponível aqui)
settings-display-eyebrow = Tela e compartilhamento
settings-display-title = Tela do convidado e área de transferência
cfg-display-title = Tela e área de transferência
cfg-display-lock-aspect = Travar a proporção de aspecto da janela
cfg-display-lock-aspect-note = A janela do convidado mantém a forma da resolução do convidado em passos inteiros; ela abre a no máximo 1080px de altura, então um 3840x2160 ou 2560x1440 travado abre em 1920x1080; vale a partir da próxima inicialização.
cfg-display-lock-aspect-fallback = A forma desta resolução precisa de passos maiores do que o motor permite, então a trava passa a ajustar a janela; a forma válida mais próxima é { $shape }.
cfg-resolution-shape-note = Com «Travar a proporção de aspecto da janela» ativada, a janela abre nessa forma em passos inteiros, no máximo 1080px de altura — um 3840x2160 ou 2560x1440 travado abre em 1920x1080. Sem trava, o tamanho escolhido é usado exatamente.
cfg-display-count = Telas
cfg-display-count-note = Todas as telas usam a mesma resolução por enquanto; a quantidade vale a partir da próxima inicialização.
cfg-display-auto-res = Resolução automática conforme a tela de destino
cfg-display-auto-res-note = Ajusta a resolução do convidado à tela escolhida em cada inicialização; o seletor de resolução continua disponível como alternativa.
cfg-display-borderless = Janela do convidado sem borda
cfg-display-borderless-note = Oculta a moldura da janela do convidado enquanto a VM está em execução; a moldura é restaurada quando a VM é encerrada.
cfg-display-host-drop = Enviar ao convidado os arquivos arrastados para a janela do convidado
cfg-display-host-drop-note = Arquivos arrastados para a janela do motor são entregues ao convidado como um arrastar nativo na posição do ponteiro; vale a partir da próxima inicialização.
cfg-display-host-drop-unsupported = O motor instalado não suporta arrastar do host — atualize o motor para usar isto.
cfg-display-ime-bridge = Ponte IME do Windows
cfg-display-ime-bridge-note = Envia o texto composto com um IME do Windows (CJK, emoji, voz) direto ao convidado em vez da janela do QEMU. Requer o agente convidado; um hook de teclado de baixo nível é instalado enquanto a VM roda.
cfg-display-ime-bridge-windows-only = Somente Windows.
cfg-fullscreen-hotkey = Atalho de tela cheia
cfg-fullscreen-hotkey-note = Enquanto a janela do convidado está em foco, este atalho alterna a tela cheia (somente Windows; no Linux, nenhum atalho global é registrado ainda). Ele nunca envia teclas ao convidado. Esc também sai da tela cheia enquanto a janela do convidado está em foco (somente Windows), para que um convidado em tela cheia em um único monitor nunca vire uma armadilha.
cfg-fullscreen-hotkey-invalid = Esse atalho é inválido ou reservado pelo Windows (um modificador é obrigatório, exceto em F1-F12).
cfg-fullscreen-hotkey-windows-only = O atalho de tela cheia funciona apenas no Windows.
settings-clipboard-eyebrow = Área de transferência
settings-clipboard-title = Política de sincronização da área de transferência
cfg-clipboard-enabled = Sincronização da área de transferência ativada
cfg-clipboard-enabled-note = Desativada, nenhum conteúdo se move entre o anfitrião e o convidado em nenhuma direção.
cfg-clipboard-direction = Direção
cfg-clipboard-direction-bidirectional = Ambas as direções
cfg-clipboard-direction-host-to-guest = Anfitrião → convidado
cfg-clipboard-direction-guest-to-host = Convidado → anfitrião
cfg-clipboard-text = Sincronizar texto
cfg-clipboard-text-note = Copia texto simples entre as áreas de transferência do anfitrião e do convidado.
cfg-clipboard-files = Sincronizar arquivos
cfg-clipboard-files-note = Copia arquivos entre as áreas de transferência do anfitrião e do convidado, não apenas texto.
cfg-clipboard-images = Sincronizar imagens
cfg-clipboard-images-note = Copia imagens PNG entre as áreas de transferência do anfitrião e do convidado, não apenas texto.
settings-shared-title = Pastas compartilhadas adicionais
settings-vm-eyebrow = Máquina
settings-vm-title = Tamanho e dispositivos da VM
settings-vm-ram = RAM (MiB)
settings-vm-vcpus = vCPUs
settings-vm-save-sizing = Salvar tamanho
settings-vm-disk-controller = Controlador de disco
cfg-disk-controller-nvme = NVMe
cfg-disk-controller-ahci = SATA (AHCI)
settings-vm-graphics = Gráficos
settings-vm-graphics-reims = reims-vgpu (acelerado)
settings-vm-graphics-svga = VMware SVGA (modo seguro)
settings-vm-graphics-lavapipe = Lavapipe (diagnóstico)
settings-vm-graphics-lavapipe-note = Lavapipe é um modo de diagnóstico salvo em vm.toml. Ele não pode ser selecionado aqui: o reims-ctl não tem um valor de gráficos para ele, então a VM iniciada usa o dispositivo padrão do motor. Escolha Reims ou Modo seguro para alterar o modo salvo.
settings-vm-resolution = Resolução
settings-vm-audio = Áudio (dispositivos de som)
settings-vm-audio-note = Dois dispositivos de som virtio: um alto-falante e um microfone. Aplica-se na próxima inicialização.
settings-vm-next-start = As alterações se aplicam na próxima inicialização. O controlador de disco só pode mudar sem um instalador anexado.
settings-shared-default = Apenas a pasta padrão ReimsShare é compartilhada.
settings-shared-readonly = somente leitura
act-display-saved = Configurações de tela salvas
act-display-saved-log = Configurações de tela salvas no arquivo vm.toml.
act-ime-hook-started-log = Hook da ponte IME do Windows instalado.
act-ime-hook-failed-log = Falha ao instalar o hook da ponte IME do Windows: { $error }
act-ime-dispatch-dropped-log = A ponte IME descartou { $count } frase(s): o transporte do convidado estava indisponível.
act-display-not-saved = Não foi possível salvar as configurações de tela: { $error }
act-display-save-failed-log = Falha ao salvar as configurações de tela.
act-clipboard-policy-saved = Política da área de transferência salva
act-clipboard-policy-saved-log = Política da área de transferência salva em vm.toml.
act-clipboard-policy-not-saved = Não foi possível salvar a política da área de transferência: { $error }
act-vm-sizing-saved = Tamanho da VM salvo — aplica-se na próxima inicialização.
act-vm-sizing-saved-log = Tamanho da VM salvo em vm.toml.
act-vm-sizing-not-saved = Não foi possível salvar o tamanho da VM: { $error }
act-vm-disk-bus-saved = Controlador de disco salvo — aplica-se na próxima inicialização.
act-vm-disk-bus-saved-log = Controlador de disco salvo em vm.toml.
act-vm-disk-bus-not-saved = Não foi possível salvar o controlador de disco: { $error }
act-vm-disk-bus-installer = Ejete o instalador antes de trocar o controlador de disco.
act-vm-graphics-saved = Modo gráfico salvo — aplica-se na próxima inicialização.
act-vm-graphics-saved-log = Modo gráfico salvo em vm.toml.
act-vm-graphics-not-saved = Não foi possível salvar o modo gráfico: { $error }
act-vm-audio-saved = Configuração de áudio salva — aplica-se na próxima inicialização.
act-vm-audio-saved-log = Configuração de áudio salva em vm.toml.
act-vm-audio-not-saved = Não foi possível salvar a configuração de áudio: { $error }
act-vm-resolution-saved = Resolução salva — aplica-se na próxima inicialização.
act-vm-resolution-saved-log = Resolução salva em vm.toml.
act-vm-resolution-not-saved = Não foi possível salvar a resolução: { $error }
act-applies-next-start = Aplica-se na próxima inicialização da VM
act-importing-disk = Importando disco existente…
act-importing-disk-desc = Convertendo o disco para qcow2 na pasta da VM.
act-cancelling-import = Cancelando a importação do disco…
act-disk-import-failed = A importação do disco não foi concluída
act-disk-import-failed-status = A importação do disco falhou: { $error }
act-disk-import-failed-log = A importação do disco falhou: { $error }
act-bridge-agent-prepare-failed-log = Não foi possível atualizar os arquivos do agente convidado: { $error }
act-bridge-folders-log = Não foi possível atualizar o manifesto de pastas compartilhadas para o agente convidado: { $error }
about-no-engine = Nenhum motor selecionado
about-diagnostics =
    Reims Studio { $version }
    anfitrião: { $host } ({ $arch })
    pasta raiz portátil: { $root }
    motor: { $engine }
    VM: { $vm }
    RAM: { $ram } MiB · vCPUs: { $vcpus }
    suspensão possível: { $suspend }
about-hl-eyebrow = O que você pode fazer
about-hl-title = Destaques
about-meta-features = recursos
about-hl-lifecycle = Ciclo de vida da VM
about-hl-lifecycle-desc = Iniciar, parar, suspender e retomar pelo reims-ctl incluído; o programa nunca constrói seu próprio comando QEMU.
about-hl-snapshots = Instantâneos
about-hl-snapshots-desc = Pontos de restauração internos do disco, com uma tabela com datas, confirmação de restauração e compactação QCOW2 sem copiar o disco.
about-hl-guest-tools = Ferramentas do sistema convidado
about-hl-guest-tools-desc = Sincronização bidirecional da área de transferência e uma pasta compartilhada WebDAV montada no macOS no caminho ~/ReimsShare; solte arquivos sobre esta janela para enviá-los.
about-hl-diagnostics = Diagnóstico
about-hl-diagnostics-desc = Capturas de tela QMP em tempo real, verificações do anfitrião com correções guiadas e um diagnóstico copiável para relatórios de erro.
about-hl-portable = Portátil
about-hl-portable-desc = Sem instalador e sem chaves de registro: motores, VMs, configurações e dados em cache se encontram nesta pasta e se movem com ela.
about-docs-eyebrow = Documentação
about-docs-title = Guias neste repositório
about-meta-docs = docs
about-docs-body = Início rápido, arquitetura, compilações do motor e solução de problemas: as mesmas páginas para as quais as outras telas remetem, reunidas em um só lugar.
about-doc-quick-start = Início rápido
about-doc-architecture = Arquitetura
about-doc-engine-builds = Compilações do motor
about-doc-troubleshooting = Solução de problemas
about-doc-ui-style = Estilo da interface
about-doc-changelog = Registro de alterações
about-project-eyebrow = Projeto
about-project-title = Links e suporte
about-project-body = O código-fonte, as notas de versão e o sistema de rastreamento de problemas estão no GitHub.
about-repository = Repositório
about-releases = Releases
about-report-issue = Comunicar um problema
about-credits-eyebrow = Créditos
about-credits-title = Construído sobre código aberto
about-meta-upstream = projeto original
about-credits-body = iced e shadcn-iced para a interface, QEMU para o emulador, OpenCore para o carregador de inicialização e a bifurcação reims-vgpu para a GPU virtual.
about-credits-body2 = A CI deste repositório compila os motores a partir de steelbrain/reims-vgpu (drivers do sistema convidado e GPU) e steelbrain/qemu-reims-vgpu (QEMU com correções incorporadas). O próprio programa nunca compila um motor.
about-credit-vgpu = reims-vgpu (drivers)
about-credit-qemu = qemu-reims-vgpu (bifurcação do QEMU)
about-credit-pins = Versões fixadas do motor e documento de compilação
about-trademark = macOS é uma marca da Apple Inc. Reims Studio não inclui nenhum software da Apple.

# --- Engine page ---

ep-summary-title = Compilação ativa e proveniência
ep-summary-meta = De onde vem esta compilação?
ep-kv-active = Ativo para a VM
ep-kv-installed-here = Instalado aqui
ep-kv-catalog = Catálogo
ep-no-engine = nenhum motor instalado ainda
ep-src-remote = Versão do GitHub (atualizada)
ep-src-cached = Cópia local (sem rede)
ep-src-empty = ainda não baixado
ep-summary-body = Um motor é um pacote compilado pela CI: os drivers do sistema convidado do reims-vgpu e a GPU virtual (steelbrain/reims-vgpu), além do QEMU com correções incorporadas (steelbrain/qemu-reims-vgpu). Este programa nunca compila um motor; ele o baixa, verifica e seleciona.
ep-build-docs = Documentação de compilação
ep-builds-title = Compilações publicadas
ep-badge-active = Ativo
ep-badge-newer = Há uma mais recente
ep-row-meta = { $size } · macOS { $range }
ep-undated = sem data
ep-none-title = Nenhuma compilação selecionada
ep-detail-empty-title = Nada para mostrar ainda
ep-detail-empty-hint = Atualize o catálogo do GitHub e escolha uma compilação à esquerda.
ep-active-vm = Ativo para a VM
ep-not-installed = Não instalado
ep-ready = Pronto para uso
ep-use-for-vm = Usar para a VM
ep-detail-title = Compilação selecionada
ep-detail-meta = Detalhes e notas de versão
ep-provenance = Proveniência — revisões fixadas do projeto original a partir das quais este pacote foi compilado:
ep-kv-archive = Arquivo
ep-kv-qemu-fork = Bifurcação do QEMU
ep-release-page = Página do GitHub Releases

# --- Settings: remaining cards ---

set-engine-title = Compilação ativa
set-engine-meta = Navegue e instale na página Motor
set-engine-none-line = Nenhum motor selecionado ainda.
set-ready-vm = Pronto para a VM
set-manage-engines = Gerenciar motores
set-checks-meta = Elas são executadas automaticamente a cada inicialização
set-no-report = Nenhum relatório ainda.
set-probes-busy = As verificações do anfitrião são executadas em segundo plano; a janela continua disponível.
set-probes-pending = As verificações do anfitrião são executadas em segundo plano e aparecerão aqui quando terminarem.
set-last-run = Última execução: { $when }
ago-not-run = ainda não executado
set-checking = Verificando…
set-run-checks = Executar verificações do anfitrião
set-blockers-note = Problemas bloqueantes são sempre considerados; avisos são orientativos.
set-tuning-eyebrow = Ajustes do anfitrião
set-tuning-title = Alterações opcionais no sistema
set-tuning-meta = Elevação de privilégios necessária
set-no-tweaks = A última verificação não propôs ajustes do anfitrião.
set-fix-all = Corrigir tudo que for possível
set-fix-all-note = Aplique cada correção rápida por vez; seu sistema operacional pedirá direitos de administrador a cada etapa.
set-applied = Aplicado
set-needs-attention = Precisa de atenção
set-apply-elevation = Aplicar com elevação de privilégios
set-ports-eyebrow = Avançado
set-ports-title = Portas e GPU
set-bridge-port = Porta da ponte
set-qmp-port = Porta QMP
set-vulkan-gpu = GPU compatível com Vulkan
set-gpu-placeholder = 10de:2204 (vazio = valor padrão do anfitrião)
set-ports-note = Altere as portas somente se outro programa já estiver usando a porta padrão.
settings-keymap-eyebrow = Entrada do convidado
settings-keymap-title = Atalhos de teclado
settings-keymap-preset = Predefinição
settings-keymap-preset-raw = Como nomeadas
settings-keymap-preset-mac = Atalhos do macOS
settings-keymap-preset-custom = Personalizado
settings-keymap-ctrl = Control
settings-keymap-alt = Alt / Option
settings-keymap-super = Tecla Windows / Super
settings-keymap-shift = Shift
settings-keymap-target-ctrl = Ctrl
settings-keymap-target-alt = Option (Alt)
settings-keymap-target-meta = ⌘ Cmd
settings-keymap-target-none = Ignorar
settings-keymap-preview = { $from } → { $to } no convidado
settings-keymap-note = As combinações exatas são aplicadas primeiro, depois as linhas de modificadores acima. Aplica-se apenas ao comando key da CLI — a digitação da configuração do convidado e a janela do QEMU não são afetadas.
settings-keymap-target-shift = Shift
settings-keymap-bindings-vm = Combinações próprias — esta VM
settings-keymap-bindings-empty-vm = Ainda não há combinações para esta VM — adicione uma abaixo.
settings-keymap-binding-host = Combinação do anfitrião
settings-keymap-binding-guest = Combinação do convidado
settings-keymap-binding-add = Adicionar regra
settings-keymap-binding-delete = Excluir regra
settings-keymap-binding-error = Esta combinação não pode ser enviada como está — corrija-a ou exclua a linha.
settings-keymap-chip-alt-space = Alt+Space → Cmd+Space
settings-keymap-chip-alt-tab = Alt+Tab → Cmd+Tab
set-save-settings = Salvar configurações
set-render-command = Gerar o comando QEMU
set-maint-eyebrow = Manutenção
set-maint-title = Configuração e pastas
set-maint-meta = Raramente necessário
set-maint-body = Executar novamente a configuração mostra o assistente outra vez, sem apagar a VM.
set-rerun-setup = Executar novamente a configuração
set-create-arm = Criar VM arm64

# --- Actions: shell / tray / settings form ---

act-setup-incomplete = A configuração ainda não está concluída: a VM precisa iniciar com sucesso.
act-setup-complete = Configuração concluída. Agora você pode usar o painel.
act-setup-skipped = Configuração pulada — VMs existentes abertas no painel
act-setup-flag-written = não foi possível escrever setup_done.flag: { $error }
act-setup-complete-log = configuração concluída
act-setup-flag-removed = não foi possível remover setup_done.flag: { $error }
act-opened-doc = Documentação aberta: { $url }
act-browser-failed = O navegador não pôde iniciar: { $error }
act-copied = Copiado para a área de transferência.
act-opened-path = Aberto: { $path }
act-could-not-open = Não foi possível abrir { $path }: { $error }
act-log-paused = registro pausado
act-log-resumed = registro retomado
act-cancelling-update = Cancelando o download da atualização…
act-window-minimized-log = fechamento da janela solicitado; minimizada para a bandeja do sistema em vez de sair
act-tray-hidden-log = fechamento da janela solicitado; oculta na bandeja do sistema em vez de sair
act-tray-hide-failed-log = ocultação real indisponível; minimizada para a bandeja do sistema em vez de sair
act-tray-start-hidden-unavailable-log = iniciado com --background mas nenhum ícone de bandeja disponível; a janela permanece visível
act-tray-hide-on = Ao fechar, a janela será oculta na bandeja (ou minimizada onde ocultar não estiver disponível).
act-tray-hide-off = Ao fechar, a janela encerrará o programa.
act-tray-screenshot-copied = Captura de tela copiada para a área de transferência.
act-tray-screenshot-failed = Captura de tela falhou: { $error }
act-tray-autostart-on = O Reims Studio abrirá oculto no login.
act-tray-autostart-off = O Reims Studio não abrirá mais no login.
act-tray-autostart-vm-on = A VM iniciará ao abrir o app.
act-tray-autostart-vm-off = A VM não iniciará mais automaticamente ao abrir o app.
act-tray-autostart-failed = Não foi possível gravar a entrada de inicialização: { $error }
act-settings-tray-unavailable-hint = Nenhum host da bandeja do sistema detectado nesta área de trabalho; a janela minimiza para a barra de tarefas em vez de se ocultar na bandeja (um host StatusNotifier, ex. plugin de painel ou extensão GNOME AppIndicator, fornece o ícone).
act-settings-tray-unavailable-hint-generic = Nenhum ícone de bandeja está disponível neste sistema; a janela será minimizada para a barra de tarefas em vez de se ocultar na bandeja.
act-tray-not-saved = A configuração da bandeja do sistema não foi salva: { $error }
act-creating-vm = Criando a VM
act-writing-vm = Escrevendo { $name } e sua imagem OpenCore
act-vm-not-created = VM não criada
act-forward-saved = Encaminhamento salvo — será aplicado a partir da próxima inicialização.
act-forwards-saved-log = encaminhamentos da VM salvos
act-forward-not-saved = O encaminhamento não foi salvo: { $error }
act-forwards-save-failed-log = falhou o salvamento dos encaminhamentos: { $error }
act-keymap-saved = Mapa de teclas salvo — os comandos key da CLI o usam a partir do próximo comando.
act-keymap-saved-log = mapa de teclas da VM salvo
act-keymap-not-saved = O mapa de teclas não foi salvo: { $error }
act-keymap-save-failed-log = falhou o salvamento do mapa de teclas da VM: { $error }
act-forward-exists = Esse encaminhamento já existe.
act-remove-forward-log = encaminhamento removido { $hostfwd }
act-forward-ports-invalid = As portas de um encaminhamento são números de 1 a 65535.
act-settings-saved-status = Configurações salvas em settings.toml.
act-settings-saved-log = configurações salvas
act-settings-saved-title = Configurações salvas
act-settings-not-saved-status = As configurações não foram salvas: { $error }
act-settings-not-saved-title = Configurações não salvas

# --- Actions: Doctor ---

act-doctor-fresh = As verificações do anfitrião ainda estão atuais; não é preciso repeti-las.
act-applying-fix = Aplicando { $title }…
act-fix-queue-restart-left = Todas as correções rápidas foram aplicadas; as alterações com reinicialização permanecem para aplicação manual.
act-no-quick-fixes = Nenhuma correção rápida pendente.
act-fix-applied-status = { $label } aplicado. { $output }
act-done-word = Concluído.
act-fix-applied-log = correção do anfitrião aplicada: { $label }
act-restart-required-log = uma reinicialização é necessária para aplicar as novas configurações do anfitrião
act-fix-rerunning = Correção aplicada. As verificações do anfitrião estão sendo repetidas…
act-no-restart-pending = Nenhuma reinicialização pendente.
act-restart-confirm = Clique de novo em Reiniciar o PC para confirmar.
act-restart-requested = Reinicialização solicitada. O PC vai reiniciar.
act-all-quick-applied = Todas as correções rápidas aplicadas.
act-applying-fix-elevation = Aplicando { $title }: seu sistema operacional pedirá direitos de administrador.
act-checking-title = Verificando este PC
act-checking-desc = Verificando o anfitrião, a GPU e as ferramentas instaladas
act-doctor-done-log = Verificações Pre-Flight concluídas com as verificações do anfitrião
act-doctor-complete = Verificações do anfitrião concluídas. Revise os resultados mais abaixo.
act-doctor-new-first =
    { $count ->
        [one] 1 novo problema: { $cause }
       *[other] { $count } novos problemas. Primeiro: { $cause }
    }
act-no-autofix-virtualization = Ative VT-x ou AMD-V no firmware do PC (BIOS/UEFI), salve e reinicie. Isso não pode ser alterado pelo programa.
act-no-autofix-vulkan = Instale o ambiente de execução Vulkan para o driver da sua GPU (ou as ferramentas do SDK Vulkan para diagnóstico). Uma GPU é necessária para a janela do sistema convidado.
act-no-autofix-generic = Este problema não tem correção automática; siga sua descrição.
act-guest-network-not-restored = a rede do sistema convidado não foi restaurada: { $error }

# --- Actions: catalog & install ---

act-catalog-downloading = Baixando o catálogo de motores do GitHub…
act-refreshing-engines = Atualizando motores
act-downloading-index = Baixando o índice da versão publicada
act-catalog-refreshed-log =
    { $count ->
        [one] catálogo atualizado em segundo plano: 1 compilação
       *[other] catálogo atualizado em segundo plano: { $count } compilações
    }
act-catalog-refresh-failed-log = a atualização em segundo plano do catálogo falhou (o cache foi mantido): { $error }
act-engine-selected = Motor selecionado { $id }
act-engine-selected-log = motor selecionado { $id }
act-stop-vm-engine = Pare a VM antes de trocar a compilação do motor.
act-select-engine-first = Selecione um motor primeiro.
act-no-vm-to-update = Nenhuma VM para atualizar: { $error }
act-vm-now-uses = A VM agora usa { $id }
act-vm-reprovisioned-log = VM reconfigurada com { $id }
act-channel-cached = Canal de motores: { $channel } (cópia local)
act-select-engine-url = Selecione um motor antes de copiar sua URL.
act-opened-release = Página do GitHub Releases aberta: { $url }
act-no-release-url = Este motor não tem URL da página do GitHub Releases.
act-catalog-loaded =
    { $count ->
        [one] 1 compilação de motor carregada da versão publicada no GitHub.
       *[other] { $count } compilações de motor carregadas da versão publicada no GitHub.
    }
act-catalog-log =
    { $count ->
        [one] catálogo: 1 compilação
       *[other] catálogo: { $count } compilações
    }
act-offline-cached = Sem rede: exibindo o catálogo armazenado. { $error }
act-catalog-unavailable = Catálogo indisponível: { $error }
act-catalog-refresh-failed = a atualização do catálogo falhou: { $error }
act-select-engine-install = Selecione um motor antes de instalá-lo.
act-downloading-engine = Baixando { $id }…
act-installing-engine = Instalando motor
act-downloading = Baixando { $id }
act-remove-installer-failed = Não foi possível remover o instalador antigo: { $error }
act-vm-registered-starting = VM registrada no reims-ctl; iniciando…
act-starting-vm = Iniciando a VM
act-restarting-vm = Reiniciando a VM
act-deleting-vm = Excluindo a VM
act-registering-launching = Registrando e lançando o QEMU
act-installer-failed-status = O instalador falhou: { $error }
act-installer-failed = O instalador falhou
act-installer-prep-failed-log = a preparação do instalador falhou: { $error }
act-cancelling-download = Cancelando o download…
act-engine-installed-status = Motor baixado, verificado e instalado.
act-engine-installed-log = motor instalado
act-engine-install-failed = A instalação do motor falhou: { $error }
act-engine-install-failed-log = a instalação do motor falhou: { $error }
act-engine-installed-title = Motor instalado
act-engine-install-failed-title = A instalação do motor falhou
act-downloading-installer = Baixando o instalador do macOS { $version }…
act-preparing-installer = Preparando o instalador do macOS
act-starting-download = Iniciando download…

# --- Actions: VM lifecycle ---

act-vm-saved-log = VM { $name } salva: { $ram } MiB, { $vcpus } vCPUs
act-host-settings-applied-log = configurações do OpenCore do anfitrião aplicadas automaticamente
act-host-settings-failed-log = as configurações do OpenCore do anfitrião falharam: { $error }
act-vm-created-title = VM criada
act-vm-created-desc = { $name } · { $ram } MiB, { $vcpus } vCPUs
act-vm-not-created-status = A VM não foi criada: { $error }
act-eject-suspended-first = Retome ou descarte o estado de suspensão antes de ejetar o instalador.
act-installer-ejected = Instalador ejetado para a próxima inicialização da VM.
act-installer-ejected-log = instalador ejetado da VM
act-eject-failed = Não foi possível ejetar o instalador: { $error }
act-command-rendered = Comando QEMU gerado; veja os registros.
act-command-failed = O comando falhou: { $error }
act-vm-started-title = VM iniciada
act-qemu-running-installer = O QEMU está em execução com o instalador do macOS anexado.
act-vm-resumed-msg = VM retomada do estado salvo
act-vm-did-not-start-status = A VM não iniciou: { $error }
act-vm-did-not-start = A VM não iniciou
act-snap-list-failed-log = falhou a listagem dos instantâneos: { $error }
act-suspended-status = VM suspensa · { $size } salvos
act-suspend-failed = A suspensão falhou: { $error }
act-resume-failed = A retomada falhou: { $error }
act-compacted-status = Disco compactado: { $reclaimed } recuperados ({ $before } -> { $after })
act-compaction-failed = A compactação do disco falhou: { $error }
act-snap-failed = O instantâneo ({ $verb }) falhou: { $error }
act-snap-verb-create = criação
act-snap-verb-restore = restauração
act-snap-verb-delete = exclusão
act-snap-working-create = Criando instantâneo
act-snap-working-restore = Restaurando instantâneo
act-snap-working-delete = Excluindo instantâneo
snap-op-create = instantâneo { $tag } criado
snap-op-restore = instantâneo { $tag } restaurado
snap-op-delete = instantâneo { $tag } excluído
act-snap-name-required = o nome do instantâneo é obrigatório
act-snap-name-too-long = o nome do instantâneo deve ter no máximo 64 caracteres
act-snap-name-invalid = o nome do instantâneo contém caracteres inválidos
act-arm-created = VM arm64 criada; veja os registros para ver o estado dela.
ctl-label-stop = Parada da VM
ctl-label-status = Estado da VM
ctl-label-arm = VM arm64
ctl-label-force-stop = Parada forçada da VM
ctl-success-stop = VM parada
ctl-success-status = Estado da VM
ctl-success-arm = VM arm64
ctl-success-force-stop = VM parada à força
act-ctl-reply = { $label }: { $reply }
act-ctl-failed = { $label } falhou: { $error }
act-arm-needs-host = VMs arm64 precisam de um Mac arm64 ou um computador Linux como anfitrião.
act-install-engine-first = Instale um motor primeiro.
act-no-arm-ctl = Este pacote de motor não contém reims-ctl para VMs arm64.
act-creating-arm = Criando a VM arm64 com o reims-ctl…
act-qemu-not-found = Processo QEMU ainda não encontrado; o ajuste do anfitrião foi ignorado
act-host-tuning-failed-log = o ajuste do anfitrião falhou: { $error }
act-screen-blank-log = a captura de tela estava em branco; o último quadro da pré-visualização foi mantido
act-flag-cleared-log = ui_booting.flag apagado após 3 s
act-flag-not-cleared-log = não foi possível apagar ui_booting.flag: { $error }
act-qemu-stopped-unexpectedly = O QEMU parou inesperadamente; a pré-visualização mantém o último quadro.
act-qemu-gone-log = O processo QEMU desapareceu; a VM não está mais em execução
act-vm-adopted-log = VM já em execução adotada

# --- Actions: snapshots / suspend ---

act-no-engine-snapshots = Nenhum motor selecionado para instantâneos.
act-resume-first-snapshots = Retome ou descarte o estado de suspensão antes de modificar os instantâneos.
act-stop-vm-snapshots = Pare a VM antes de modificar os instantâneos.
act-stop-vm-delete = Pare a VM antes de excluí-la.
act-resume-first-restart = Retome ou descarte o estado de suspensão antes de reiniciar.
act-vm-deleted-log = VM excluída
act-delete-vm-failed = Não foi possível excluir a VM: { $error }
act-suspend-unsupported = Esta compilação do motor não pode suspender o sistema convidado: ela não declara compatibilidade com vm-suspend.
act-suspend-space = Espaço livre insuficiente para suspender: são necessários cerca de { $need } de espaço livre, mas só há { $free }.
act-suspending-vm = Suspendendo a VM
act-saving-guest-state = Salvando o estado do sistema convidado no disco
act-no-engine-resume = Nenhum motor selecionado para retomar a VM.
act-resuming-vm = Retomando a VM
act-restoring-state = Restaurando o estado salvo do sistema convidado
act-suspend-discarded = Estado de suspensão descartado.
act-suspend-discarded-log = estado de suspensão descartado
act-discard-failed = Não foi possível descartar o estado de suspensão: { $error }
act-discard-failed-log = falhou o descarte do estado de suspensão: { $error }
act-resume-first-compact = Retome ou descarte o estado de suspensão antes de compactar o disco.
act-stop-vm-compact = Pare a VM antes de compactar seu disco.
act-no-engine-compact = Nenhum motor selecionado para compactação do disco.
act-compacting-disk = Compactando o disco
act-compacting-desc = Reconstruindo disk.qcow2 sem blocos excluídos
act-resume-first-resize = Retome a VM ou descarte o estado de suspensão antes de redimensionar o disco.
act-stop-vm-resize = Pare a VM antes de redimensionar o disco dela.
act-no-engine-resize = Nenhum motor selecionado para redimensionar o disco.
act-resizing-disk = Redimensionando o disco
act-resized-status = Disco redimensionado: { $before } -> { $after }
act-resize-expanded-marked = Expansão do APFS do convidado marcada como concluída.

# --- Actions: bridge ---

act-bridge-stopped-log = serviço de ponte do sistema convidado foi parado
act-bridge-failed-status = A ponte do sistema convidado falhou: { $error }
act-bridge-failed-log = a ponte do sistema convidado falhou: { $error }
act-clipboard-pushed-log = área de transferência do anfitrião enviada ao sistema convidado
act-clipboard-push-failed-log = falhou o envio da área de transferência: { $error }
act-paste-failed-log = falha ao colar no sistema convidado: { $error }
act-guest-frontmost-log = app em primeiro plano no sistema convidado: { $app }
act-clipboard-applied-log = { $count } bytes da área de transferência recebidos do sistema convidado
act-guest-agent-reinstall-copied = Instalador do agente convidado copiado para a área de transferência. No convidado: foque o Terminal, cole (Cmd+V), pressione Enter — e clique em Permitir em qualquer solicitação de permissão do macOS.
act-guest-agent-reinstall-failed = Não foi possível preparar os arquivos do agente convidado para a reinstalação: { $error }
act-guest-agent-reinstall-no-port = A porta da ponte é inválida — defina uma porta de ponte numérica nas Configurações e tente a reinstalação novamente.
act-drop-copy-failed = Não foi possível copiar o arquivo arrastado: { $error }
act-drop-copy-failed-log = falhou a cópia do arquivo arrastado: { $error }
act-drop-stage-partial =
    { $count ->
        [one] 1 arquivo solto não foi entregue
       *[other] { $count } arquivos soltos não foram entregues
    }
act-bridge-port-invalid-log = ponte do sistema convidado não iniciada: porta da ponte inválida
act-bridge-port-agent-stale = O agente convidado ainda usa a porta { $old } até que as ferramentas do convidado sejam reinstaladas
act-bridge-started-log = serviço de ponte do sistema convidado iniciado no processo do programa
act-files-copied =
    { $count ->
        [one] 1 arquivo copiado para ReimsShare/incoming
       *[other] { $count } arquivos copiados para ReimsShare/incoming
    }
act-drop-gone = { $path } não existe mais
act-drop-create-folder = não foi possível criar a pasta de entrada: { $error }
act-drop-read = não foi possível ler { $path }: { $error }
act-drop-create = não foi possível criar { $path }: { $error }
act-drop-list = não foi possível listar { $path }: { $error }
act-drop-list-folder = não foi possível listar a pasta arrastada: { $error }
act-drop-copy = não foi possível copiar { $path }: { $error }
act-frontmost-vm-off = Inicie primeiro a máquina virtual — os arquivos vão para o convidado em execução.
act-frontmost-agent-off = O agente convidado ainda não se conectou — execute a configuração única em Ferramentas do convidado.
act-frontmost-clipboard-off = A sincronização de arquivos da área de transferência está desativada para esta VM — ative primeiro os arquivos na política da área de transferência.
act-frontmost-no-files = Ainda não há arquivos na pasta de entrada — coloque arquivos lá ou use o seletor.
act-frontmost-sending = Enviando arquivos para a área de transferência do convidado…
act-frontmost-sent =
    { $count ->
        [one] 1 arquivo enviado para a área de transferência do convidado
       *[other] { $count } arquivos enviados para a área de transferência do convidado
    }
act-frontmost-clip-write-failed = Não foi possível colocar os arquivos na área de transferência deste PC: { $error }
act-frontmost-paste-failed = Não foi possível pressionar Cmd+V no convidado: { $error }
act-frontmost-paste-timeout = Os arquivos nunca chegaram à área de transferência do convidado — verifique a sincronização da área de transferência e cole com Cmd+V no convidado você mesmo.
act-frontmost-not-syncable = Nenhum destes arquivos cabe nos limites de tamanho da área de transferência do convidado — envie arquivos menores.
act-frontmost-pick-unavailable = Nenhum seletor de arquivos está disponível neste sistema — copie os arquivos para a pasta de entrada.

# --- Actions: self-update ---

act-update-dismissed-log = atualização v{ $version } dispensada; permanece silenciosa
act-update-available-log = atualização disponível: v{ $version }
act-update-check-none-log = verificação de atualizações: nenhuma versão mais nova para este sistema
act-update-check-failed-log = a verificação de atualizações falhou: { $error }
act-downloading-update-log = baixando atualização v{ $version }
act-update-downloaded-log = atualização v{ $version } baixada e verificada: { $path }
act-update-no-candidate = o download da atualização não produziu nenhum candidato
act-update-downloaded-status = Atualização baixada e verificada.
act-update-cancelled-log = o download da atualização foi cancelado
act-update-download-failed-log = o download da atualização falhou: { $error }
act-update-download-failed-status = O download da atualização falhou: { $error }
act-update-staged-log = atualização preparada ({ $script }); será reiniciado para instalá-la
act-update-install-failed-status = A instalação da atualização falhou: { $error }
act-update-install-failed-log = a instalação da atualização falhou: { $error }
act-autoupdate-on = Verificações automáticas de atualização ativadas.
act-autoupdate-off = Verificações automáticas de atualização desativadas.
act-autoupdate-not-saved = A configuração de verificação de atualizações não foi salva: { $error }
act-update-channel = Canal de atualização do programa: { $channel }.
act-update-ready-discarded-log = atualização v{ $version } pronta descartada após trocar de canal
act-engine-update-available-log = atualização do motor disponível: { $new } (atual: { $current })
act-engine-update-skipped-incompatible-log = atualização do motor { $id } ignorada: incompatível com esta versão do programa
act-engine-incompatible = O motor é incompatível com este programa: { $error }
act-engine-update-check-failed-log = a verificação do catálogo de motores falhou: { $error }
act-engine-autoupdate-not-saved = A assinatura de atualizações do motor não foi salva: { $error }
act-engine-channel-subscribed = Atualizações do motor de { $channel } ativadas.
act-engine-channel-unsubscribed = Atualizações do motor de { $channel } desativadas.

# --- Boot ---

boot-settings-recreated-failed = não foi possível recriar settings.toml: { $error }
boot-settings-invalid-backup = settings.toml era inválido; uma cópia de segurança foi salva em { $path }
boot-folder-unavailable = pasta portátil indisponível: { $error }
boot-settings-not-written = não foi possível escrever settings.toml: { $error }
act-boot-started-log = Reims Studio iniciado com { $backend }
act-boot-channel-log = canal de motores: { $channel }
act-boot-settings-present-log = o settings.toml padrão está presente
act-boot-catalog-count-log =
    { $count ->
        [one] 1 compilação de motor disponível localmente
       *[other] { $count } compilações de motor disponíveis localmente
    }
act-boot-catalog-unavailable-log = catálogo local indisponível: { $error }
act-boot-catalog-loaded = Catálogo local de motores carregado.
act-boot-no-catalog = Ainda não há catálogo local. Escolha um motor para baixar.
act-boot-language-log = idioma: { $tag } (sistema: { $system })
act-boot-pipe-unavailable-log = pipe de instância única indisponível: canal de transferência não vinculado (comandos continuam executando diretamente)
act-boot-tray-watcher-absent-log = Nenhum host da bandeja do sistema encontrado (StatusNotifierWatcher ausente): o ícone da bandeja ficará oculto até um aparecer (por exemplo, a extensão GNOME AppIndicator). Fechar a janela a minimizará para a barra de tarefas em vez de ocultá-la na bandeja.
act-boot-tray-unverified-log = Não foi possível verificar o host da bandeja do sistema na inicialização; tentando novamente em segundo plano.
act-boot-tray-ready-log = O host da bandeja do sistema apareceu; o ícone da bandeja está disponível.

# --- Progress detail ---

act-progress-downloaded = { $done } baixados
act-progress-line = { $pct }% · { $done } / { $total }

# --- Installer worker errors ---

inst-no-engine = nenhum motor selecionado para o instalador
inst-cannot-run-util = não foi possível executar o reims-util: { $error }
inst-cannot-read-progress = não foi possível ler o progresso do reims-util
inst-cannot-read-output = não foi possível ler a saída do reims-util: { $error }
inst-cannot-wait = não foi possível aguardar o reims-util: { $error }
inst-exited = o reims-util terminou com { $status }
inst-no-image = o reims-util não produziu nenhuma imagem de instalador
inst-no-binary = o pacote do motor não contém o executável reims-util
inst-image-not-found = não foi encontrada a imagem do instalador: { $path }
inst-convert-cannot = não foi possível converter o instalador: { $error }
inst-convert-failed = falhou a conversão do instalador: { $error }
act-vm-start-task-failed = A tarefa de inicializar a VM falhou: { $error }
vm-invalid-ram = RAM inválida: { $error }
vm-invalid-disk-size = tamanho de disco inválido: { $error }
vm-invalid-vcpus = contagem de vCPU inválida: { $error }
vm-resolution-format = a resolução deve estar no formato LARGURA×ALTURA
vm-invalid-width = largura inválida
vm-invalid-height = altura inválida
vm-no-engine-selected = nenhum motor instalado foi selecionado

# --- Sync worker errors (vm/disk/snapshot/bridge) ---

disk-only-qcow2 = só discos qcow2 podem ser compactados (formato encontrado: { $format })
disk-unknown-format = formato desconhecido
disk-overlay = não é possível compactar um disco vinculado a uma imagem base; compacte a VM base
disk-snapshots-first =
    { $count ->
        [one] exclua primeiro o instantâneo; a compactação o descartaria
       *[other] exclua primeiro os { $count } instantâneos; a compactação os descartaria
    }
disk-space = espaço livre insuficiente para compactar com segurança: são necessários cerca de { $need } de espaço livre, mas há apenas { $free }
disk-img-run = não foi possível executar o qemu-img: { $error }
disk-img-info = o qemu-img info falhou: { $error }
disk-convert-run = não foi possível executar o qemu-img convert: { $error }
disk-convert-no-pipe = o qemu-img convert não retornou um canal de saída
disk-convert-output = a leitura da saída do qemu-img convert falhou: { $error }
disk-convert-wait = o qemu-img convert falhou: { $error }
disk-convert-failed = o qemu-img convert (compactação) falhou: { $detail }
disk-check-run = não foi possível executar o qemu-img check: { $error }
disk-check-failed = a imagem compactada não passou na verificação de integridade: { $detail }
disk-aside = não foi possível mover o disco original para outro local: { $error }
disk-install = não foi possível instalar o disco compactado: { $error }
disk-resize-only-qcow2 = só discos qcow2 podem ser redimensionados (formato encontrado: { $format })
disk-resize-overlay = não é possível redimensionar um disco vinculado a uma imagem base; redimensione o disco da VM base
disk-resize-shrink = o novo tamanho { $new } deve ser maior que o atual { $current }
disk-resize-too-large = o novo tamanho excede o máximo de 16 TiB
disk-resize-invalid = tamanho de disco inválido "{ $value }": esperado, por exemplo, 256G ou +64G
disk-resize-zero = o tamanho do disco é informado como zero; não é possível redimensionar
disk-resize-run = não é possível executar o qemu-img resize: { $error }
disk-resize-failed = o qemu-img resize falhou: { $detail }
disk-resize-verify = o tamanho do disco redimensionado não corresponde: esperado { $expected }, encontrado { $actual }
disk-import-format = somente discos vmdk, raw ou qcow2 podem ser importados (encontrado { $format })
disk-import-raw-device = um dispositivo bruto não pode ser importado; informe um arquivo de imagem de disco
disk-import-backing = não é possível importar um disco overlay vinculado; importe o disco base
disk-import-snapshots = exclua os instantâneos internos do disco antes de importar; a importação copia apenas o estado atual
disk-import-source-is-destination = esse é o disco desta VM (ou um arquivo em sua pasta); escolha uma imagem de disco em outro lugar
disk-import-donor-running = esse disco pertence a uma VM em execução; pare-a primeiro ou escolha outro disco
disk-import-destination-exists = a VM já tem um disk.qcow2; importar o sobrescreveria
disk-import-missing = disco de origem não encontrado: { $path }
disk-import-convert-failed = a importação do disco falhou: { $detail }
disk-import-check-failed = o disco importado falhou na verificação de integridade: { $detail }
disk-import-verify = tamanho do disco importado não confere: esperado { $expected }, encontrado { $actual }
disk-import-install = não foi possível instalar o disco importado: { $error }
disk-import-cancelled = importação do disco cancelada
img-no-binary = o pacote do motor não contém o executável qemu-img
img-no-disk = a VM não possui o arquivo disk.qcow2
vm-start-incoming = falhou a inicialização da VM entrante: { $error }
vm-restore-args = falhou a restauração dos argumentos de inicialização da VM: { $error }
vm-kexts-list = não foi possível listar os kexts do sistema convidado: { $error }
vm-util-opencore-failed = falhou o reims-util opencore: { $detail }
vm-firmware-missing = o pacote do motor não contém firmware/{ $name }
vm-disk-create-run = não foi possível criar o disco do sistema: { $error }
vm-disk-create-failed = não foi possível criar o disco do sistema: { $detail }
clip-write-failed = falhou a escrita da área de transferência da ponte: { $error }
clip-read-failed = falhou a leitura da área de transferência da ponte: { $error }
clip-body-failed = o conteúdo da área de transferência transmitido pela ponte falhou: { $error }
clip-network-read-failed = falhou a leitura de rede pela ponte: { $error }
clip-network-body-failed = falhou o conteúdo recebido pela rede através da ponte: { $error }
snap-op-failed = qemu-img snapshot { $flag } falhou: { $detail }
# VM settings fields: clipboard limits, shared folders, target
# display, verbose boot, MAC address and USB passthrough.
settings-clipboard-limit-text = Tamanho máximo de texto (MiB)
settings-clipboard-limit-image = Tamanho máximo de imagem (MiB)
settings-clipboard-limit-files = Tamanho máximo de arquivos (MiB)
settings-clipboard-limits-save = Salvar limites de tamanho
settings-clipboard-limits-max = Os limites são verificados nos intervalos da política salva ao salvar (texto até { $text } MiB, imagens até { $image } MiB, arquivos até { $files } MiB) e são aplicados imediatamente.
vm-invalid-clipboard-limit = limite de tamanho da área de transferência inválido: { $error }
vm-invalid-clipboard-limit-overflow = o limite de tamanho da área de transferência é grande demais
settings-shared-id = Id da pasta
settings-shared-path = Caminho dentro da pasta portátil
settings-shared-writable = Gravável pelo convidado
settings-shared-add = Adicionar pasta
settings-shared-note = Os caminhos são relativos à pasta portátil e devem permanecer nela. As alterações valem a partir da próxima inicialização.
act-vm-shared-saved = Pastas compartilhadas salvas — valem a partir da próxima inicialização.
act-vm-shared-saved-log = Pastas compartilhadas salvas em vm.toml.
act-vm-shared-not-saved = Não foi possível salvar as pastas compartilhadas: { $error }
settings-display-target = Tela de destino (opcional)
settings-display-target-placeholder = Tela principal
settings-display-target-save = Salvar tela de destino
settings-display-target-note = Vazio segue a tela principal; usado com a resolução automática na próxima inicialização.
settings-vm-verbose = Inicialização detalhada
settings-vm-verbose-note = Adiciona -v à inicialização do convidado para ver as mensagens iniciais. Vale a partir da próxima inicialização.
act-vm-verbose-saved = Configuração de inicialização detalhada salva — vale a partir da próxima inicialização.
act-vm-verbose-saved-log = Configuração de inicialização detalhada salva em vm.toml.
act-vm-verbose-not-saved = Não foi possível salvar a configuração de inicialização detalhada: { $error }
settings-vm-mac = Endereço MAC
settings-vm-mac-note = Seis pares de bytes hexadecimais, por exemplo 52:54:00:11:22:33. Vale a partir da próxima inicialização.
settings-vm-save-mac = Salvar endereço MAC
act-vm-mac-saved = Endereço MAC salvo — vale a partir da próxima inicialização.
act-vm-mac-saved-log = Endereço MAC salvo em vm.toml.
act-vm-mac-not-saved = Não foi possível salvar o endereço MAC: { $error }
settings-vm-usb-title = Dispositivos USB (passagem)
settings-vm-usb-none = Nenhum dispositivo USB é passado.
settings-vm-usb-device = Dispositivo USB (VID:PID)
settings-vm-usb-add = Adicionar dispositivo
settings-vm-usb-note = IDs de fabricante e produto com quatro dígitos hexadecimais cada, por exemplo 1234:5678. Vale a partir da próxima inicialização. No Linux, o QEMU precisa de uma regra udev para abrir o dispositivo sem root; no Windows, instale o UsbDk ou vincule o dispositivo ao WinUSB (por exemplo com o Zadig), caso contrário o QEMU não conseguirá abri-lo.
act-vm-usb-saved = Dispositivos USB salvos — valem a partir da próxima inicialização.
act-vm-usb-saved-log = Dispositivos USB salvos em vm.toml.
act-vm-usb-not-saved = Não foi possível salvar os dispositivos USB: { $error }
cfg-disk-extended-l2 = Entradas L2 estendidas
cfg-disk-extended-l2-tip = Acesso mais rápido em discos grandes; aplica-se ao criar ou compactar o disco do sistema.
dash-snap-extended-l2 = Ativar L2 estendida ao compactar
dash-snap-extended-l2-note = Reescreve o disco com entradas L2 estendidas ao compactar.
dash-raw-hint = Esta VM inicia de um disco bruto do anfitrião: instantâneos, compactação e redimensionamento não estão disponíveis.
settings-vm-disk-cache = Cache do disco
cfg-disk-cache-default = Padrão
cfg-disk-cache-writeback = Writeback
cfg-disk-cache-none = Nenhum
cfg-disk-cache-unsafe = Inseguro
cfg-disk-cache-note = Modo de cache do disco do sistema. Inseguro pula os flushes do anfitrião e pode corromper o sistema de arquivos do convidado se faltar energia; pede confirmação. Modos de cache podem exigir um motor compatível.
settings-vm-disk-cache-windows = No Windows, com os motores atuais, apenas o Padrão funciona — os outros modos de cache precisam de um motor com suporte a win32-native-aio.
act-vm-disk-cache-saved = Cache do disco salvo — aplica-se na próxima inicialização.
act-vm-disk-cache-saved-log = Cache do disco salvo em vm.toml.
act-vm-disk-cache-not-saved = Não foi possível salvar o cache do disco: { $error }
act-vm-disk-cache-unsafe-warn = O cache inseguro pede confirmação: falhas do anfitrião podem corromper o sistema de arquivos do convidado.
dash-disk-cache-unsafe-title = Usar o cache de disco inseguro?
dash-disk-cache-unsafe-desc = O cache inseguro pula todos os flushes do anfitrião. Se faltar energia, o sistema de arquivos do convidado pode ser corrompido. Use apenas se aceitar esse risco.
dash-disk-cache-unsafe-action = Usar cache inseguro
cfg-raw-disk-toggle = Passagem direta de disco bruto
cfg-raw-disk-tip = Iniciar esta VM de um disco inteiro do anfitrião ou de uma partição não montada (por exemplo um volume APFS do Boot Camp) em vez de importar uma imagem. O disco do anfitrião é usado como está.
cfg-raw-disk-path = Caminho do dispositivo
cfg-raw-disk-path-placeholder = <path>/to/device
cfg-raw-disk-probe = Procurar discos brutos
cfg-raw-disk-select = Discos brutos disponíveis
cfg-raw-disk-note = Discos do sistema e do portátil, volumes montados e partições EFI/MSR/WinRE nunca são oferecidos. O caminho do dispositivo também pode ser digitado.
act-raw-disks-found = { $count } candidato(s) a disco bruto encontrado(s).
act-raw-disks-probe-failed = A procura de discos brutos falhou: { $error }
act-raw-disks-probe-failed-log = A procura de discos brutos falhou: { $error }
disk-raw-unsupported = Discos brutos do anfitrião não têm imagem qcow2: instantâneos, compactação e redimensionamento não se aplicam.
act-compacted-l2-log = As entradas L2 estendidas estão ativadas no disco compactado.

# --- Instalação automática (somente Recovery) ---
cfg-autoinstall = Instalar o macOS automaticamente na Recovery
cfg-autoinstall-tip = O Reims Studio inicializa a Recovery, apaga o disco e inicia o instalador a partir do terminal offline, depois entrega a você no Assistente de Configuração.
cfg-autoinstall-sla = Confirmo os termos de licença de software da Apple para a instalação automática
cfg-autoinstall-sla-tip = Obrigatório: a instalação automática aceita os termos de licença da Apple em seu nome para executar o instalador.
cfg-autoinstall-lang = Idioma do convidado (Recovery)
cfg-autoinstall-lang-tip = Tag de idioma escolhida na Recovery (padrão en-US). A digitação no convidado sempre usa o layout de teclado dos EUA, então um script em outro idioma pode ser digitado incorretamente.
cfg-provision = Criar a conta de convidado offline
cfg-provision-tip = O Reims Studio gera uma imagem de provisionamento para uma única inicialização que cria a conta de convidado durante a instalação e depois a apaga. A senha nunca é armazenada.
cfg-provision-note = A conta é criada offline antes do Assistente de Configuração; aqui você escolhe o nome e a senha dela.
cfg-provision-full-name = Nome completo
cfg-provision-full-name-placeholder = ex.: Alex Smith
cfg-provision-account = Nome da conta
cfg-provision-account-placeholder = ex.: alex (minúsculas)
cfg-provision-password = Senha
cfg-provision-password-placeholder = Senha do convidado (pelo menos 4 caracteres)
cfg-provision-appearance = Aparência
cfg-provision-appearance-auto = Automática
cfg-provision-appearance-light = Clara
cfg-provision-appearance-dark = Escura
cfg-provision-appearance-tip = A aparência que o script de provisionamento aplica ao criar a conta.
cfg-provision-sla = Confirmo os termos de licença de software da Apple para a criação de contas offline
cfg-provision-sla-tip = Obrigatório: o provisionamento offline cria a conta sob os termos de licença da Apple aceitos aqui.
dash-autoinstall-eyebrow = Instalação automática
dash-autoinstall-title = Instalação automática (Recovery)
dash-autoinstall-not-configured = A instalação automática não está ativada para esta VM. Ative-a acima (ou no assistente) e aceite os termos de licença.
dash-autoinstall-not-started = Ainda não iniciada.
dash-autoinstall-stage-label = Etapa
dash-autoinstall-updated-label = Atualizado
dash-autoinstall-pause-reason = Pausada: { $reason }
dash-autoinstall-start = Iniciar instalação
dash-autoinstall-pause = Pausar
dash-autoinstall-resume = Retomar
dash-autoinstall-stop = Parar
dash-autoinstall-status-idle = Ociosa
dash-autoinstall-status-running = Em execução
dash-autoinstall-status-paused = Pausada
dash-autoinstall-status-completed = Concluída
dash-autoinstall-status-failed = Falhou
dash-autoinstall-status-stopped = Parada
act-autoinstall-started = Instalação automática iniciada.
act-autoinstall-started-log = Worker de instalação automática iniciado para { $name }.
act-autoinstall-paused = Instalação automática pausada.
act-autoinstall-resumed = Instalação automática retomada.
act-autoinstall-stopped = Parada da instalação automática solicitada.
act-autoinstall-no-config = A instalação automática não está ativada para esta VM.
act-autoinstall-sla-required = Aceite primeiro os termos de licença da Apple para a instalação automática.
act-autoinstall-vm-stopped = Inicie a VM primeiro: a instalação automática controla o convidado em execução.
act-autoinstall-no-worker = Nenhum worker de instalação automática está em execução.
act-autoinstall-saved = Configurações de instalação automática salvas.
act-autoinstall-saved-log = Configurações de instalação automática salvas.
act-autoinstall-not-saved = As configurações de instalação automática não foram salvas: { $error }
act-autoinstall-already-running = A instalação automática já está em execução.
act-autoinstall-no-engine = Nenhum motor está selecionado para a instalação automática.
act-autoinstall-suspended = Retome ou descarte a VM suspensa antes da instalação automática.
finding-data-paths-stale-warning = Alguns arquivos de registro ainda apontam para a pasta de dados anterior ({ $count } arquivo(s) afetado(s)). Reiniciar o aplicativo os repara automaticamente, ou execute: reims-studio --cli data migrate --repair-only
finding-data-migrate-incomplete-warning = Esta pasta de dados tem o marcador de migração incompleta. Uma migração para esta pasta não terminou; retome-a ou remova a pasta.
act-guest-window-fullscreen-unsupported = A tela cheia não é compatível nesta sessão (por exemplo, uma sessão Wayland nativa não expõe nenhuma janela para tela cheia)
act-guest-window-borderless-unsupported = O modo sem bordas não pôde ser aplicado nesta sessão (a plataforma recusou redesenhar a janela do convidado)
act-boot-data-repaired-log = Caminhos da pasta de dados reparados na inicialização: { $count } arquivo(s) atualizado(s).
act-boot-data-repair-failed-log = O reparo dos caminhos da pasta de dados foi ignorado: { $error }
act-boot-migration-incomplete-log = Esta pasta tem o marcador de migração incompleta; uma migração para ela não terminou. A pasta continua em uso como pasta de dados.
set-data-eyebrow = Pasta de dados
set-data-title = Local da pasta de dados
set-data-meta = Raiz portátil
set-data-current = Pasta atual: { $path }
set-data-vms = Pastas de VM nesta pasta de dados: { $count }
set-data-note = A movimentação copia toda a pasta portátil (motores, VMs, caches e configurações) para o novo local e repara lá os caminhos absolutos armazenados. Nada é excluído da pasta atual, a menos que você peça abaixo.
set-data-dest-label = Nova pasta
set-data-dest-placeholder = Caminho para a nova pasta de dados
set-data-browse = Procurar…
set-data-move = Mover pasta de dados…
set-data-running = Movendo… { $done } de { $total } copiado.
set-data-cancel = Cancelar movimentação
set-data-delete-old = Excluir os dados da pasta antiga após uma movimentação bem-sucedida
set-data-delete-old-note = Desativado por padrão. Quando ativado, a pasta atual mantém apenas o executável; seus dados são removidos após a verificação da movimentação. Esta compilação não pode excluir o executável em execução.
set-data-delete-old-confirm = Excluir os dados da pasta antiga após a movimentação? A cópia na nova pasta é verificada primeiro; as VMs e configurações desta pasta serão removidas.
set-data-delete-old-yes = Excluir dados antigos
set-data-delete-old-no = Manter dados antigos
set-data-done = Movimentação concluída. Feche o Reims Studio e inicie-o a partir da nova pasta ({ $path }) para continuar lá.
set-data-done-cleaned = Os dados da pasta antiga foram removidos.
set-data-done-warnings = Avisos durante a movimentação: { $count }. Veja o log.
act-data-migrate-no-dest = Escolha primeiro uma pasta de destino.
act-data-migrate-vm-running = Pare a VM em execução antes de mover a pasta de dados.
act-data-migrate-started-log = Migração da pasta de dados iniciada: { $src } → { $dst }
act-data-migrate-done-log = Migração da pasta de dados concluída: { $files } arquivo(s), { $bytes } byte(s) copiados para { $dst }.
act-data-migrate-failed = Falha ao mover a pasta de dados: { $error }
act-data-migrate-failed-log = Falha na migração da pasta de dados: { $error }
act-data-migrate-cancelled = Movimentação da pasta de dados cancelada. O destino mantém seu marcador de migração incompleta e pode ser retomado.
act-data-migrate-cancelled-log = Migração da pasta de dados cancelada.
act-data-migrate-cancelling = Cancelando a movimentação da pasta de dados…
# Guest tools switch (per VM)
cfg-guest-tools = Ferramentas do convidado
cfg-guest-tools-tip = Instala e mantém atualizados o agente da área de transferência e os auxiliares no convidado. Desative para parar a automação; os arquivos já instalados permanecem.
settings-vm-guest-tools = Ferramentas do convidado
settings-vm-guest-tools-note = Ativado por padrão. Desativado deixa de servir as ferramentas e suas atualizações; nada é desinstalado do convidado. Aplica-se na próxima inicialização.
act-vm-guest-tools-saved = Configuração das ferramentas do convidado salva - aplica-se na próxima inicialização.
act-vm-guest-tools-saved-log = Configuração das ferramentas do convidado salva em vm.toml.
act-vm-guest-tools-not-saved = A configuração das ferramentas do convidado não foi salva: { $error }
dash-guest-tools-off = Ferramentas do convidado desativadas
dash-guest-tools-off-hint = Nenhuma ferramenta ou atualização é servida para esta VM. O agente já instalado no convidado continua funcionando; reative as ferramentas para gerenciá-lo.
act-guest-agent-reinstall-disabled = As ferramentas do convidado estão desativadas para esta VM; ative-as antes de reinstalar o agente.
act-bridge-folder-tools-overlap-log = A pasta compartilhada { $id } se sobrepõe ao diretório guest-tools e não foi montada: o convidado nunca deve poder substituir as ferramentas que executa.

act-stream-failed = A sessão Stream falhou: { $error }
act-stream-waiting-login = Aguardando o login do macOS: alterne para Mac mode e entre
act-stream-suspend-refused = Suspender não está disponível enquanto a sessão Stream estiver ativa. Pare a VM primeiro.
# --- Host integration ---

set-host-integration-eyebrow = Integração com o sistema
set-host-integration-title = Alterações no sistema
set-host-integration-meta = Alterações registradas fora da pasta portátil
set-host-integration-note = As alterações no sistema feitas pelo Reims Studio (inicialização automática, privilégios e similares) são registradas em host-mutations.json para que a limpeza remova apenas o que este iniciador criou.
set-host-integration-refresh = Atualizar
set-host-integration-loading = Verificando a integração com o sistema registrada…
set-host-integration-empty = Nenhuma integração com o sistema registrada.
set-host-integration-summary = Removíveis: { $removable }; ignorados: { $skipped }.
set-host-integration-cleanup-action = Limpar integração com o sistema
set-host-integration-running = Limpando a integração com o sistema…
set-host-integration-confirm-note = Remover as alterações registradas no sistema listadas abaixo? Apenas entradas pertencentes ao manifesto são removidas; isso não pode ser desfeito. Pare as VMs em execução antes da limpeza.
set-host-integration-confirm-cancel = Cancelar
set-host-integration-confirm-apply = Remover alterações registradas
set-host-integration-report = Limpeza concluída: removidos { $removed }, já ausentes { $already_absent }, ignorados { $skipped }, falharam { $failed }.
set-host-integration-report-failed = Algumas entradas não puderam ser removidas. Veja o registro para detalhes.
set-host-integration-status-applied = Aplicado
set-host-integration-status-present = Presente
set-host-integration-status-missing = Ausente
set-host-integration-status-stale = Desatualizado
set-host-integration-status-failed = Falhou
set-host-integration-error = Falha na verificação da integração com o sistema: { $error }
act-host-integration-load-failed = Não foi possível carregar a integração com o sistema: { $error }
act-host-integration-load-failed-log = falha ao carregar a integração com o sistema: { $error }
act-host-integration-clean-failed = Falha na limpeza da integração com o sistema: { $error }
act-host-integration-clean-failed-log = falha na limpeza da integração com o sistema: { $error }
act-host-integration-nothing = Não há nada para limpar.
act-host-integration-cleaned = Integração com o sistema limpa: removidos { $removed }, ignorados { $skipped }, já ausentes { $already_absent }.
act-host-integration-cleaned-with-failures = A limpeza da integração com o sistema terminou com falhas: removidos { $removed }, ignorados { $skipped }, falharam { $failed }.
act-host-integration-cleaned-log = integração com o sistema limpa: removidos { $removed }, ignorados { $skipped }, já ausentes { $already_absent }
# --- Apps page and Stream views ---
page-apps = Apps
apps-title = Biblioteca de apps
apps-subtitle = Instale e abra apps nesta máquina virtual.
apps-refresh = Atualizar
apps-refresh-tooltip = Recarregar a lista de apps do convidado
apps-install = Instalar…
apps-install-tooltip = Instalar um .dmg, .pkg ou pacote .app no convidado
apps-install-title = Instalar um app
apps-install-busy = Outra tarefa de app está em andamento. Tente novamente quando ela terminar.
apps-install-not-connected = { $file } foi selecionado, mas a instalação de apps no convidado ainda não está conectada. Nada foi enviado para a VM.
apps-refresh-not-connected = Recarregar apps do convidado ainda não está conectado.
apps-refresh-failed = Não foi possível atualizar os apps: { $error }
apps-actions-not-connected = Abrir e gerenciar apps ficará disponível quando o serviço de apps do convidado estiver conectado.
apps-count =
    { $count ->
        [one] { $count } app
       *[other] { $count } apps
    }
apps-search-placeholder = Pesquisar apps
apps-search-empty = Nenhum app corresponde a “{ $query }”.
apps-search-clear = Limpar pesquisa
apps-empty-title = Nenhum app encontrado
apps-empty-body = Nenhum aplicativo foi encontrado em /Applications ou ~/Applications. Instale um app com Instalar… ou verifique se as ferramentas do convidado estão atualizadas.
apps-loading = Carregando apps do convidado…
apps-badge-running = Em execução
apps-badge-installing = Instalando…
apps-badge-failed = Falhou
apps-action-open = Abrir
apps-action-show = Mostrar
apps-action-uninstall = Desinstalar…
apps-tile-window-count =
    { $count ->
        [one] { $count } janela
       *[other] { $count } janelas
    }
apps-tile-installing-name = Instalando { $name }…
apps-tile-removing-name = Removendo { $name }…
apps-error-inline = { $error }
apps-dismiss-error = Dispensar
apps-view-label = Visualização
apps-view-window-tooltip = Usar a janela clássica do mecanismo para a tela do macOS
apps-view-app-windows-tooltip = Cada janela de app do convidado aparece como sua própria janela no host
apps-view-mac-mode-tooltip = Mostrar toda a área de trabalho do macOS em uma janela
apps-gate-no-capability-title = Este mecanismo não oferece suporte a janelas de apps
apps-gate-no-capability-body = O pacote do mecanismo instalado não anuncia a capacidade window-stream. Instale um mecanismo mais novo para usar App windows.
apps-gate-open-engine = Abrir mecanismos
apps-gate-start-stream-title = Iniciar no Stream
apps-gate-start-stream-body = Esta VM usa o perfil Window. Iniciá-la no Stream torna App windows disponível e memoriza Stream como visualização preferida.
apps-gate-start-stream = Iniciar no Stream
apps-gate-needs-stream-title = App windows precisa do perfil de exibição Stream
apps-gate-needs-stream-body = Esta VM está em execução no perfil Window. Mudar para Stream reinicia a máquina virtual.
apps-gate-switch-stream = Mudar para Stream…
apps-gate-vm-stopped-title = A máquina virtual não está em execução
apps-gate-vm-stopped-body = Inicie a VM no Stream para abrir e gerenciar apps.
apps-gate-session-title = App windows não está conectado
apps-gate-session-body = Esta máquina virtual está em execução sem uma sessão de janelas de apps. Reinicie-a para conectar uma.
apps-gate-login-title = Aguardando login no macOS
apps-gate-login-body = App windows precisa de um usuário do macOS conectado e esta VM está na tela de login. Mude para Mac mode para entrar uma vez ou configure o login automático.
apps-gate-login-auto-note = O provisionamento ativa o login automático; para esta VM, entre uma vez no Mac mode.
apps-gate-stream-failed-title = O fluxo de exibição não está conectado
apps-gate-stream-failed-body = Reinicie a máquina virtual para iniciar o fluxo de exibição novamente.
apps-gate-agent-title = O agente do convidado não está respondendo
apps-gate-agent-body = Verifique se a VM terminou de inicializar, se as ferramentas do convidado estão ativas e se o agente está atualizado. Depois pressione Atualizar.
apps-gate-paused-note = A VM está pausada. Abrir um app ou pressionar Atualizar a acorda.
apps-gate-mac-mode-note = Você está no Mac mode. Mude para App windows para ver cada app como uma janela separada no host.
view-profile-label = Perfil de exibição
view-profile-window = Window
view-profile-stream = Stream
view-preferred-label = Visualização preferida ao iniciar
view-preferred-window = Window
view-preferred-app-windows = App windows
view-preferred-mac-mode = Mac mode
view-pref-saved = Visualização preferida salva
view-pref-saved-log = Visualização preferida salva em vm.toml: { $mode }
view-preferred-note-running = Salvo. O novo perfil de exibição será aplicado na próxima vez que a VM iniciar.
view-preferred-restart-now = Reiniciar agora…
view-restart-required = Reinicie a VM para aplicar o novo perfil de exibição.
view-switch-restart-title = Reiniciar para mudar o perfil de exibição?
view-switch-restart-body = Alternar entre Window e Stream reinicia a máquina virtual. Apps em execução são fechados. O disco e os arquivos são mantidos.
view-switch-restart-to-stream = Reiniciar no Stream
view-switch-restart-to-window = Reiniciar no Window
view-mode-switched-app-windows = Mudou para App windows
view-mode-switched-mac-mode = Mudou para Mac mode
stream-status-session = Sessão do App windows
stream-status-stopped = Parado
stream-status-connecting = Conectando…
stream-status-connected = Conectado
stream-status-paused = Pausado
stream-status-paused-idle = Pausado (ocioso)
stream-status-waking = Acordando…
stream-status-hibernating = Hibernando…
stream-status-hibernated = Hibernado
stream-status-reconnecting = Reconectando…
stream-status-stale-windows = A lista de janelas está desatualizada
stream-status-waiting-login = Aguardando login no macOS
stream-status-failed = O fluxo de exibição falhou
stream-status-stopping = Parando…
stream-status-fps = { $fps } fps
stream-status-windows =
    { $count ->
        [one] { $count } janela
       *[other] { $count } janelas
    }
stream-step-starting = Iniciando a VM…
stream-step-connecting = Conectando ao fluxo de exibição…
stream-step-syncing = Aguardando o primeiro quadro…
stream-step-hibernating = Salvando a memória da VM no disco…
stream-step-resuming = Restaurando a memória da VM…
stream-step-waiting-login = Aguardando login no macOS…
stream-status-manual-pause = Pausar agora
stream-status-resume = Retomar
stream-pause-tooltip = Pausa o convidado com QMP stop; ele acorda com entrada
stream-retry = Tentar novamente
stream-switch-mac-login = Mudar para Mac mode
stream-capability-supported = compatível
stream-capability-absent = não compatível
stream-notice-no-aqua-session = O macOS está na tela de login. App windows precisa de um usuário conectado; mude para Mac mode para entrar ou ative o login automático.
stream-notice-aqua-session-ready = Conectado; as janelas de apps estão disponíveis
stream-notice-paused-idle = VM pausada após ficar ociosa sem janelas de apps.
stream-notice-reconnecting = Fluxo de exibição perdido; reconectando…
stream-notice-reconnected = Fluxo de exibição reconectado
stream-notice-windows-stale = O convidado parou de enviar sua lista de janelas.
stream-notice-windows-fresh = A lista de janelas está sendo atualizada novamente.
stream-notice-hibernating = Hibernando a VM…
stream-notice-hibernated = VM hibernada
stream-notice-wake-by-input = Clique em uma janela de app para acordar a VM.
stream-notice-resumed = VM retomada
power-paused-idle-hint = Pausado após { $minutes } min sem janelas de apps
stream-error-no-capability = Este mecanismo não pode executar o perfil Stream (falta a capacidade window-stream).
stream-error-vnc-auth = O fluxo de exibição não conseguiu autenticar com a VM.
stream-error-vnc-protocol = O protocolo do fluxo de exibição falhou.
stream-error-vnc-connect = Não foi possível conectar ao fluxo de exibição da VM.
stream-error-qmp = A conexão com o monitor da VM falhou.
stream-error-engine-start = Não foi possível iniciar a VM no modo Stream.
stream-error-timeout = O fluxo de exibição não ficou pronto a tempo.
stream-error-notice = Fluxo de janelas de apps: { $error }
set-stream-eyebrow = Exibição
set-stream-title = App windows
set-stream-no-vm = Crie uma máquina virtual para editar as configurações de janelas de apps.
set-stream-headless-res = Resolução headless máxima
set-stream-headless-res-note = Limite superior da exibição do macOS no Stream. Resoluções maiores usam mais CPU e memória. Aplica-se na próxima inicialização.
set-stream-headless-res-option = { $width } × { $height }
set-stream-capability = Capacidade do mecanismo window-stream: { $state }
act-stream-saved = Configurações de janelas de apps salvas
act-stream-saved-log = Configurações de janelas de apps salvas em vm.toml.
act-stream-save-failed = As configurações de janelas de apps não foram salvas: { $error }
set-power-eyebrow = Ociosidade e energia
set-power-title = Energia
set-power-idle-pause = Pausar quando ocioso
set-power-idle-pause-note = Pausa o convidado quando não há janelas de apps abertas, nenhuma entrada chega e nenhuma tarefa de app está ativa. Aplica-se apenas na visualização App windows.
set-power-delay = Pausar após
set-power-delay-option = { $minutes } min
set-power-wake = Acordar com entrada
set-power-wake-note = Clicar ou digitar em uma janela de app retoma uma VM pausada. Isso está sempre ativo.
set-power-scope-note = A pausa por ociosidade se aplica apenas na visualização App windows; Mac mode nunca pausa automaticamente.
set-power-saved = Configurações de energia salvas
set-power-saved-log = Configurações de energia salvas em vm.toml.
set-power-save-failed = As configurações de energia não foram salvas: { $error }
act-host-integration-cleaned-with-failures-log = a limpeza da integração com o sistema terminou com falhas: removidos { $removed }, ignorados { $skipped }, falharam { $failed }
tray-state-attention = Ação necessária
stream-launch-needs-stream-profile = Esta VM está em execução no perfil Window. Mude para Stream para abrir apps em janelas do host.
stream-launch-app-failed = Não foi possível abrir { $target }: { $error }
stream-launch-app-not-found = App não encontrado no convidado: { $target }
stream-launch-app-not-wired = A abertura de { $target } será conectada ao registro de apps.
stream-launch-vm-not-found = Nenhuma máquina virtual chamada { $vm } foi encontrada.
stream-launch-hibernated = { $vm } está hibernada. Retome-a ou descarte o estado salvo no Reims Studio antes de abrir apps.
stream-launch-vm-start-failed = Não foi possível iniciar { $vm } no Stream: { $error }
stream-launch-timeout = A máquina virtual não ficou pronta para apps a tempo.
stream-launch-busy = Há muitos lançamentos de apps na fila. Tente novamente em instantes.
stream-launch-invalid-target = ID de app ou caminho .app inválido: { $target }
tray-notify-launch-failed-title = Reims Studio
tray-notify-launch-failed-body = { $error }
tray-notify-stream-profile-title = Janelas de apps precisam do Stream
tray-notify-stream-profile-body = { $vm } está em execução no perfil Window. Abra o Reims Studio para alterná-la.
tray-notify-no-capability-title = Janelas de apps precisam de um mecanismo mais novo
tray-notify-no-capability-body = Este mecanismo não pode executar o perfil de exibição Stream (falta a capacidade window-stream).
tray-notify-login-required-title = Entre no macOS
tray-notify-login-required-body = { $vm } está aguardando na tela de login do macOS. Abra o Reims Studio e mude para o Mac mode para entrar.
apps-toast-refreshed = Lista de apps atualizada
apps-toast-installed = Instalado: { $app }
apps-toast-uninstalled = Desinstalado: { $app }
apps-toast-launched = Aberto: { $app }
apps-toast-install-started = Instalando { $name }…
apps-toast-uninstall-started = Desinstalando { $app }…
apps-installer-staged-log = Instalador preparado em share/.apps-inbox para { $name } ({ $bytes } bytes)
apps-installer-cleanup-failed-log = Nao foi possivel remover a pasta de preparo { $dir }: { $error }
apps-install-body = Os arquivos sao copiados para a pasta compartilhada do convidado, instalados dentro do convidado e removidos da pasta compartilhada depois.
apps-install-from-file = Escolher arquivo .dmg ou .pkg…
apps-install-from-bundle = Escolher pacote .app…
apps-install-pkg-note = Instalar um .pkg executa o instalador da Apple como administrador dentro do convidado pelo auxiliar de pacotes. Faca isso apenas com pacotes confiaveis.
apps-install-pkg-helper-off = Instalar pacotes .pkg precisa do auxiliar de pacotes do convidado. Ative-o primeiro em Configuracoes → App windows.
apps-goto-pkg-helper = Ativar em Configuracoes
apps-install-dmg-note = Imagens de disco e pacotes .app sao instalados como seu usuario convidado sem direitos de administrador; a imagem e montada somente leitura e sempre desmontada depois.
apps-install-start = Instalar
apps-uninstall-confirm-title = Desinstalar { $app }?
apps-uninstall-confirm = { $app } sera movido para a Lixeira dentro do convidado. Dados do usuario em ~/Library sao mantidos.
apps-uninstall-confirm-action = Desinstalar
apps-tile-pkg-wait = Instalando com direitos de administrador no convidado…
apps-action-open-tooltip = Abrir { $app } no convidado
apps-action-show-tooltip = Trazer a janela de { $app } para frente
apps-action-uninstall-tooltip = Mover { $app } para a Lixeira no convidado
apps-updated-now = Atualizado agora
apps-last-refresh = Atualizado { $time }
apps-error-unsupported-arch = Este app so suporta { $arch }; o convidado e { $guest_arch } e nao pode executa-lo.
apps-error-invalid-path = O arquivo de instalacao foi rejeitado porque o caminho nao e seguro.
apps-error-invalid-bundle = O arquivo nao contem um pacote .app valido.
apps-error-not-found = O app nao foi encontrado no convidado.
apps-error-already-exists = Um app com o mesmo nome ja esta instalado no convidado.
apps-error-not-managed = Somente apps instalados pelo Reims Studio podem ser desinstalados aqui.
apps-error-hash-mismatch = O arquivo de instalacao mudou depois de preparado para o convidado. Tente novamente.
apps-error-needs-elevation = Esta operacao precisa de direitos de administrador pelo auxiliar de pacotes do convidado. Ative-o em Configuracoes → App windows ou verifique as permissoes no convidado.
apps-error-needs-accessibility = O agente do convidado precisa da permissao de Acessibilidade no convidado para controlar essa janela.
apps-error-no-aqua-session = Nenhum usuario esta conectado ao macOS no convidado. Mude para Mac mode para entrar ou ative o login automatico.
apps-error-timeout = A operacao no convidado expirou.
apps-error-busy = O convidado esta ocupado com outra operacao. Tente novamente em instantes.
apps-error-too-large = O arquivo e grande demais para instalar ou o resultado excedeu o limite de tamanho.
apps-error-unsupported = Este agente do convidado nao suporta essa operacao. Atualize as ferramentas do convidado.
apps-error-failed = A operacao falhou no convidado: { $error }
set-stream-pkg-helper = Permitir instalacoes .pkg como administrador no convidado
set-stream-pkg-helper-note = Executa o instalador da Apple apenas para arquivos .pkg preparados na caixa compartilhada do convidado, pelo auxiliar dentro do daemon raiz guest-tools. Requer ferramentas do convidado atuais. Desativado por padrao.
set-stream-pkg-helper-status-on = Auxiliar de pacotes ativo
set-stream-pkg-helper-status-off = Auxiliar de pacotes desativado
set-stream-pkg-helper-outdated = As ferramentas do convidado sao antigas demais para o auxiliar de pacotes. Reinstale as ferramentas do convidado na VM primeiro.
shortcuts-eyebrow = Integracao com o host
shortcuts-title = Atalhos e tipos de arquivo
shortcuts-meta = Atalhos de aplicativos e tipos de instalador neste computador
shortcuts-note = Os atalhos abrem aplicativos na VM pelo Reims Studio. Atalhos e tipos de arquivo sao registrados em host-mutations.json, assim a limpeza remove apenas o que o launcher criou.
shortcuts-unavailable = Atalhos do host nao estao disponiveis neste sistema.
shortcuts-loading = Verificando atalhos do host:
shortcuts-busy = Atualizando atalhos do host:
shortcuts-failed = Falha nos atalhos do host: { $error }
shortcuts-nothing = Nao ha atalhos do host para remover.
shortcuts-status-none = Sem atalhos do host
shortcuts-status-active = { $count } ativos
shortcuts-status-needs-repair = Precisa de reparo
shortcuts-status-failed = Falhou
shortcuts-state-off = Nao criado
shortcuts-state-active = Ativo
shortcuts-state-repair = Precisa de reparo
shortcuts-state-conflict = Conflito
shortcuts-state-failed = Falhou
shortcuts-state-unsupported = Indisponivel
shortcuts-windows-start = Atalhos no menu Iniciar para apps instalados
shortcuts-windows-start-note = Cria um atalho no menu Iniciar para cada app instalado que o abre no Reims Studio.
shortcuts-windows-filetypes = Associar .dmg e .pkg ao Reims Studio
shortcuts-windows-filetypes-note = Clicar duas vezes em uma imagem de disco ou pacote o abre no Reims Studio para esta VM (somente o usuario atual).
shortcuts-windows-appverb = Adicionar "Install in Reims Studio" para pastas .app
shortcuts-windows-appverb-note = .app e uma pasta, nao uma extensao: adiciona um verbo no menu de contexto classico do Explorer e so corresponde a pastas cujo nome termina em .app. E registrado junto com as associacoes .dmg e .pkg.
shortcuts-linux-desktop = Entradas de area de trabalho para apps instalados
shortcuts-linux-desktop-note = Escreve uma entrada .desktop por app instalado que o abre no Reims Studio.
shortcuts-linux-mime = Abrir arquivos .dmg e .pkg com o Reims Studio
shortcuts-linux-mime-note = Registra tipos MIME XDG e manipuladores padrao; recusa se outro manipulador ja estiver definido. Requer xdg-mime e update-mime-database.
shortcuts-linux-launcher-note = Ao rodar como AppImage ou por um wrapper Nix, os atalhos apontam para esse arquivo em vez do executavel interno.
shortcuts-per-app-title = Atalhos de apps em { $vm }
shortcuts-per-app-empty = Nenhum app registrado para esta VM ainda. Atualize a pagina Apps apos instalar apps.
shortcuts-per-app-not-installed = Nao instalado nesta VM
shortcuts-per-app-create = Criar atalho
shortcuts-per-app-remove = Remover
shortcuts-repair = Reparar atalhos
shortcuts-remove = Remover todos os atalhos
shortcuts-remove-title = Remover atalhos do host?
shortcuts-remove-body = Isso remove os atalhos do menu Iniciar, entradas de area de trabalho, associacoes de arquivo e verbos de menu de contexto criados pelo Reims Studio. Nada criado por outros apps e tocado.
shortcuts-remove-confirm = Remover atalhos
shortcuts-applied = Atalhos do host atualizados: { $count } ativos.
shortcuts-removed = Atalhos e entradas do host removidos: { $count }.
shortcuts-repair-done = Atalhos do host reparados.
shortcuts-saved-log = atalhos do host: { $message }
stream-install-invalid = Instalador invalido: { $target }
stream-install-failed = Nao foi possivel instalar { $target }: { $error }

dash-snap-compress = Comprimir clusters (zstd)
dash-snap-compress-note = Reescreve os clusters com compressao zstd; apenas nesta execucao, nao e salvo.
act-compacted-status-compressed = Disco compactado (comprimido com zstd): { $reclaimed } liberados ({ $before } -> { $after })
act-compacted-compressed-log = A compressao de clusters zstd esta ativada no disco compactado.
dash-snap-trim = Recuperar espaco livre no macOS
dash-snap-trim-hint = Limpa o espaco livre dentro do convidado em execucao. Depois pare a VM e compacte o disco para devolver o espaco ao host.
dash-snap-trim-busy = Limpando espaco livre no convidado...
dash-snap-trim-unavailable = O servico de aplicativos do convidado ainda nao esta conectado.
dash-snap-trim-last = Ultima limpeza: { $trimmed } liberados ({ $free } livres antes, { $volume })
dash-snap-trim-last-unsupported = Ultima limpeza: { $volume } nao pode ser limpo ({ $free } livres)
disk-trim-not-running = Inicie a VM antes de limpar espaco livre no convidado.
disk-trim-no-service = O servico de aplicativos do convidado nao esta conectado; aguarde a ponte do convidado e tente novamente.
disk-trim-busy = Ja existe uma limpeza do convidado em andamento.
disk-trim-done = Foram liberados { $trimmed } no convidado em { $volume } ({ $free } livres antes da limpeza). Pare a VM e compacte o disco para devolver o espaco ao host.
disk-trim-done-log = limpeza do convidado: { $trimmed } liberados em { $volume } (metodo { $method }, { $free } livres antes da limpeza)
disk-trim-not-apfs = { $volume } nao e um volume APFS; a limpeza so e suportada em APFS.
disk-trim-unsupported = O volume do convidado { $volume } nao suporta trim; nao e possivel recuperar espaco com trimspace.
disk-trim-failed = A limpeza do convidado falhou: { $error }
disk-trim-failed-log = falha na limpeza do convidado: { $error }
vms-remove-installer = Remover imagem do instalador...
dash-remove-installer-title = Remover imagem do instalador?
dash-remove-installer-desc = Isso exclui installer.img e libera { $size }. Reinstalar o macOS depois exigira a imagem do instalador novamente.
dash-remove-installer-action = Remover imagem do instalador
act-remove-installer-missing = Nao ha imagem do instalador para remover.
act-remove-installer-running = Pare a VM antes de remover a imagem do instalador.
act-remove-installer-suspended = Retome ou descarte o estado suspenso antes de remover a imagem do instalador com a qual ele foi salvo.
act-remove-installer-detach-failed = Nao foi possivel desconectar o instalador: { $error }
act-remove-installer-image-failed = Nao foi possivel remover a imagem do instalador: { $error }
act-remove-installer-failed-log = falha ao remover a imagem do instalador: { $error }
act-remove-installer-done = installer.img removido e { $size } liberados.
act-remove-installer-already = A imagem do instalador ja tinha sido removida.
act-remove-installer-done-log = imagem do instalador removida de { $path } ({ $size } liberados)
