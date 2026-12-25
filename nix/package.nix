# Source build of the Reims Studio launcher for NixOS and other Nix systems.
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
  makeWrapper,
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
  # stack, libxkbcommon-x11 and the Vulkan loader. The wrapper exports these
  # through LD_LIBRARY_PATH so NixOS needs no FHS /usr/lib; both the xkbcommon
  # and Vulkan loader probes search LD_LIBRARY_PATH, and the NixOS module also
  # adds vulkan-loader to /run/opengl-driver/lib for other consumers.
  runtimeLibs = [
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
in
rustPlatform.buildRustPackage {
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

  nativeBuildInputs = [
    pkg-config
    makeWrapper
  ];

  buildInputs = runtimeLibs ++ [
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

    mkdir -p $out/bin $out/libexec $out/lib/reims-studio
    install -Dm755 ${releaseDir}/reims-studio $out/libexec/reims-studio
    # The launcher resolves reims-clip-tool next to its executable; keep a
    # PATH symlink for headless use.
    install -Dm755 ${releaseDir}/reims-clip-tool $out/libexec/reims-clip-tool
    ln -s ../libexec/reims-clip-tool $out/bin/reims-clip-tool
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

    makeWrapper $out/libexec/reims-studio $out/bin/reims-studio \
      --prefix LD_LIBRARY_PATH : "${lib.makeLibraryPath runtimeLibs}" \
      --suffix LD_LIBRARY_PATH : "/run/opengl-driver/lib" \
      --set REIMS_PACKAGE_MANAGER nix \
      --run 'export REIMS_PORTABLE_DIR="''${REIMS_PORTABLE_DIR:-''${XDG_DATA_HOME:-$HOME/.local/share}/reims-studio}"'

    runHook postInstall
  '';

  meta = {
    description = "GPU-accelerated macOS virtual machine launcher";
    homepage = "https://github.com/Fellmonkey/reims-studio";
    license = lib.licenses.asl20;
    mainProgram = "reims-studio";
    platforms = lib.platforms.linux;
  };
}
