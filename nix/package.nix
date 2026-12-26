# Source build of the Reims Studio launcher for NixOS and other Nix systems,
# wrapped in an FHS environment so the prebuilt engine bundles the launcher
# downloads at runtime (QEMU, qemu-img, reims-ctl and friends) find the
# shared libraries they link or dlopen on an FHS distribution.
#
# The prebuilt x86_64 macOS guest binaries (guest-agent, wingeom, overlayd)
# are committed under crates/app/assets-prebuilt/ and embedded by default, so
# the package ships the macOS guest tools just like the release bundles.
# guestAssets is an optional override directory containing a replacement set
# of those three binaries:
#
#   reims-studio.override { guestAssets = ./guest-assets; }
#
# The launcher keeps its portable data in $XDG_DATA_HOME/reims-studio
# (default ~/.local/share/reims-studio); set REIMS_PORTABLE_DIR to relocate it.
{
  lib,
  stdenv,
  rustPlatform,
  pkg-config,
  buildFHSEnv,
  # Launcher window stack: winit loads these with dlopen, plus the Vulkan
  # loader.
  vulkan-loader,
  libxkbcommon,
  libx11,
  libxcursor,
  libxrandr,
  libxi,
  libxext,
  libxfixes,
  libxcb,
  wayland,
  aws-lc,
  zstd,
  # Prebuilt engine runtime libraries: everything QEMU, qemu-img and the other
  # downloaded engine tools link or dlopen (see the engine CI build on
  # Ubuntu 22.04).
  alsa-lib,
  bzip2,
  cairo,
  dbus,
  dtc,
  fribidi,
  gdk-pixbuf,
  glib,
  gtk3,
  libdecor,
  libdrm,
  libepoxy,
  libgbm,
  libgcrypt,
  libglvnd,
  libjpeg8,
  libpng,
  libpulseaudio,
  libslirp,
  libusb1,
  libva,
  libxscrnsaver,
  libxtst,
  ncurses,
  pixman,
  spice,
  udev,
  xkeyboard-config,
  zlib,
  src,
  guestAssets ? null,
}:

let
  inherit (lib) optionalString;

  version = (lib.importTOML "${src}/crates/app/Cargo.toml").package.version;

  # cargoBuildHook builds with an explicit --target, so artifacts land under
  # target/<rustc target spec>/release rather than target/release.
  releaseDir = "target/${stdenv.hostPlatform.rust.rustcTargetSpec}/release";

  # Everything the launcher loads with dlopen at runtime: the X11/Wayland
  # stack, libxkbcommon-x11 and the Vulkan loader. The FHS root also provides
  # them under /usr/lib; keeping the store paths ahead of it on LD_LIBRARY_PATH
  # pins the nix-built launcher's dlopens to the libraries it linked against.
  launcherRuntimeLibs = [
    libxkbcommon
    libx11
    libxcursor
    libxrandr
    libxi
    libxext
    libxfixes
    libxcb
    wayland
    vulkan-loader
  ];

  launcherLibPath = lib.makeLibraryPath launcherRuntimeLibs;

  # Nix builds these with different SONAMEs than the FHS distros the prebuilt
  # engine targets: nixpkgs ncurses aliases libtinfo.so.6 to libncursesw.so.6
  # and bzip2 sets SONAME libbz2.so.1, so ldconfig does not index
  # libtinfo.so.6 / libbz2.so.1.0 under those names. LD_LIBRARY_PATH resolves
  # them by file name before the loader cache.
  engineCompatLibs = [
    bzip2
    ncurses
  ];

  engineCompatLibPath = lib.makeLibraryPath engineCompatLibs;

  reims-studio-unwrapped = rustPlatform.buildRustPackage {
    pname = "reims-studio";
    inherit version src;

    cargoLock = {
      lockFile = "${src}/Cargo.lock";
      outputHashes = {
        "cosmic-text-0.19.0" = "sha256-93zdZ04BRwQTKqsdwYtFOaQkOsTzp2Aq4VQhNwFE8cQ=";
        "cryoglyph-0.1.0" = "sha256-KOKHPv+PZkwdMkGoR2nNixUAatUR23VYPW0hLHFQ08M=";
        "iced-0.15.0-dev" = "sha256-jFoLPrZ++SRNwxbb4VX2KYPiCQnptbCN+c3sXV+KYzQ=";
        "shadcn-iced-0.3.2" = "sha256-0JC6K01bsAhnZkglhKFURplK+NWQPCPWiHrP2AttnYw=";
        "winit-0.30.13" = "sha256-XoB5tbWXkynHe8s5ZSkQRbQb3Lmq+RPi2UtLqh53Q/M=";
      };
    };

    cargoBuildFlags = [
      "-p"
      "reims-studio"
      "-p"
      "vk-gpu-select"
      "-p"
      "reims-clip-tool"
    ];

    # The CI gates run the test suite; the package build keeps only the
    # compile-and-install path so it works offline in the sandbox.
    doCheck = false;

    nativeBuildInputs = [ pkg-config ];

    buildInputs = launcherRuntimeLibs ++ [
      aws-lc
      zstd
    ];

    preBuild = optionalString (guestAssets != null) ''
      mkdir -p crates/app/assets-prebuilt
      cp ${guestAssets}/guest-agent crates/app/assets-prebuilt/guest-agent
      cp ${guestAssets}/wingeom crates/app/assets-prebuilt/wingeom
      cp ${guestAssets}/overlayd crates/app/assets-prebuilt/overlayd
    '';

    installPhase = ''
      runHook preInstall

      mkdir -p $out/libexec $out/lib/reims-studio
      install -Dm755 ${releaseDir}/reims-studio $out/libexec/reims-studio
      # The launcher resolves reims-clip-tool next to its executable; the FHS
      # wrapper also links it into bin/ for headless use.
      install -Dm755 ${releaseDir}/reims-clip-tool $out/libexec/reims-clip-tool
      install -Dm644 ${releaseDir}/libvk_gpu_select.so \
        $out/lib/reims-studio/VkLayer_reims_gpu_select.so
      install -Dm644 ${src}/crates/vk-gpu-select/VkLayer_reims_gpu_select_linux.json \
        $out/lib/reims-studio/VkLayer_reims_gpu_select.json

      install -Dm644 ${src}/crates/app/assets/reims-studio.desktop \
        $out/share/applications/reims-studio.desktop
      install -Dm644 ${src}/crates/app/assets/reims-studio.png \
        $out/share/icons/hicolor/256x256/apps/reims-studio.png
      install -Dm644 ${src}/crates/app/assets/reims-studio.svg \
        $out/share/icons/hicolor/scalable/apps/reims-studio.svg
      install -Dm644 ${src}/LICENSE $out/share/licenses/reims-studio/LICENSE
      install -Dm644 ${src}/NOTICE $out/share/licenses/reims-studio/NOTICE

      runHook postInstall
    '';

    meta = {
      description = "GPU-accelerated macOS virtual machine launcher";
      homepage = "https://github.com/Fellmonkey/reims-studio";
      license = lib.licenses.asl20;
      mainProgram = "reims-studio";
      platforms = lib.platforms.linux;
    };
  };
in
buildFHSEnv {
  pname = "reims-studio";
  inherit version;

  # The prebuilt engine bundles are built on Ubuntu 22.04 and link against the
  # FHS library layout, so every runtime dependency (including transitive ones
  # such as GTK3's stack or spice-server's gnutls) goes into /usr/lib.
  includeClosures = true;

  targetPkgs = _: [
    alsa-lib
    bzip2
    cairo
    dbus
    dtc
    fribidi
    gdk-pixbuf
    glib
    gtk3
    libdecor
    libdrm
    libepoxy
    libgbm
    libgcrypt
    libglvnd
    libjpeg8
    libpng
    libpulseaudio
    libslirp
    libusb1
    libva
    libx11
    libxcb
    libxcursor
    libxext
    libxfixes
    libxi
    libxkbcommon
    libxrandr
    libxscrnsaver
    libxtst
    ncurses
    pixman
    spice
    udev
    vulkan-loader
    wayland
    xkeyboard-config
    zlib
    zstd
  ];

  # buildFHSEnv sources /etc/profile before exec'ing runScript; the env the
  # old makeWrapper exported lives here now.
  profile = ''
    export REIMS_PACKAGE_MANAGER=nix
    export REIMS_PORTABLE_DIR="''${REIMS_PORTABLE_DIR:-''${XDG_DATA_HOME:-$HOME/.local/share}/reims-studio}"
    export LD_LIBRARY_PATH="${launcherLibPath}:${engineCompatLibPath}''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}:/run/opengl-driver/lib"
  '';

  runScript = "${reims-studio-unwrapped}/libexec/reims-studio";

  # buildFHSEnv mounts a tmpfs on /etc and only symlinks a fixed allowlist of
  # host files, so Doctor's /etc/udev/rules.d reads (the USB passthrough and
  # raw-disk rules installed by hostTuning) failed inside the FHS root. Bind
  # the host's /etc/udev through.
  extraBwrapArgs = [ "--ro-bind-try /etc/udev /etc/udev" ];

  extraInstallCommands = ''
    mkdir -p $out/share $out/lib
    cp -r ${reims-studio-unwrapped}/share/. $out/share/
    cp -r ${reims-studio-unwrapped}/lib/. $out/lib/
    ln -s ${reims-studio-unwrapped}/libexec/reims-clip-tool $out/bin/reims-clip-tool

    # buildFHSEnv installs bin/reims-studio as a symlink straight to the
    # bubblewrap script. Replace it with a tiny wrapper that exports the
    # launcher path for launch-at-login entries: inside the FHS environment
    # current_exe() is the inner store binary, so without this the autostart
    # entry would bypass the FHS environment and the engine would fail again.
    fhs_wrapper="$(readlink "$out/bin/reims-studio")"
    rm "$out/bin/reims-studio"
    cat > "$out/bin/reims-studio" <<EOF
#!${stdenv.shell}
export REIMS_LAUNCH_TARGET="$out/bin/reims-studio"
exec "$fhs_wrapper" "\$@"
EOF
    chmod +x "$out/bin/reims-studio"
  '';

  meta = {
    description = "GPU-accelerated macOS virtual machine launcher";
    homepage = "https://github.com/Fellmonkey/reims-studio";
    license = lib.licenses.asl20;
    mainProgram = "reims-studio";
    platforms = lib.platforms.linux;
  };
}
