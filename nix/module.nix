self:
{ config, lib, pkgs, ... }:
let
  cfg = config.programs.reims-studio;

  # Keep these exact lines in sync with UDEV_RULE in
  # crates/app/src/host_facts/mod.rs and DISK_UDEV_RULE in
  # crates/app/src/host_setup/linux.rs: Doctor compares each file line by line.
  usbRule = "SUBSYSTEM==\"usb\", ENV{DEVTYPE}==\"usb_device\", ATTR{bDeviceClass}!=\"09\", GROUP=\"kvm\", MODE=\"0664\", TAG+=\"uaccess\"";
  diskRule = "SUBSYSTEM==\"block\", KERNEL==\"sd*|hd*|nvme*|mmcblk*\", GROUP=\"disk\", MODE=\"0660\", TAG+=\"uaccess\"";

  udevRules = pkgs.runCommand "reims-studio-udev-rules" { } ''
    mkdir -p $out/etc/udev/rules.d
    printf '%s\n' ${lib.escapeShellArg usbRule} \
      > $out/etc/udev/rules.d/70-reims-ctl-usb.rules
    printf '%s\n' ${lib.escapeShellArg diskRule} \
      > $out/etc/udev/rules.d/71-reims-ctl-disk.rules
  '';
in
{
  options.programs.reims-studio = {
    enable = lib.mkEnableOption "Reims Studio, the portable macOS VM launcher";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.reims-studio;
      defaultText = lib.literalExpression
        "reims-studio.packages.\${pkgs.stdenv.hostPlatform.system}.reims-studio";
      description = "The Reims Studio package to install.";
    };

    hostTuning = {
      enable = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = ''
          Configure the Linux host prerequisites Reims Studio's Doctor checks.
          Each fix can be toggled separately below; disable this to manage all
          of them yourself. The defaults are safe to leave on, but they do
          change system-wide settings (graphics, sysctl, modprobe, udev).
        '';
      };

      vulkan = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = ''
          Enable `hardware.graphics` and add `vulkan-loader` to
          `hardware.graphics.extraPackages` so the host Vulkan drivers and
          ICDs live under `/run/opengl-driver` for the Doctor's `vulkan` check.
          The package's FHS root also ships its own Vulkan loader.
        '';
      };

      kvmIgnoreMsrs = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = ''
          Persist `options kvm ignore_msrs=Y` in `boot.extraModprobeConfig`
          for the Doctor's `kvm_ignore_msrs` check. Takes effect after reboot.
        '';
      };

      maxMapCount = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = ''
          Set `vm.max_map_count` to 4194304 for a default 8 GiB guest.
          Doctor only warns about a low value on NVIDIA hosts (where larger
          guests otherwise copy buffers), but raising it is safe on any
          Vulkan GPU. Defined below normal priority so an explicit
          `boot.kernel.sysctl."vm.max_map_count"` value wins, while still
          raising NixOS's own 1048576 default.
        '';
      };

      udevRules = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = ''
          Install the USB passthrough and raw-disk udev rules at the paths
          Reims Studio's Doctor reads
          (`/etc/udev/rules.d/70-reims-ctl-usb.rules` and
          `71-reims-ctl-disk.rules`).
        '';
      };
    };
  };

  config = lib.mkMerge [
    (lib.mkIf cfg.enable {
      environment.systemPackages = [ cfg.package ];
    })
    (lib.mkIf (cfg.enable && cfg.hostTuning.enable && cfg.hostTuning.vulkan) {
      hardware.graphics.enable = lib.mkDefault true;
      hardware.graphics.extraPackages = [ pkgs.vulkan-loader ];
    })
    (lib.mkIf (cfg.enable && cfg.hostTuning.enable && cfg.hostTuning.kvmIgnoreMsrs) {
      boot.extraModprobeConfig = "options kvm ignore_msrs=Y\n";
    })
    (lib.mkIf (cfg.enable && cfg.hostTuning.enable && cfg.hostTuning.maxMapCount) {
      boot.kernel.sysctl."vm.max_map_count" = lib.mkOverride 500 4194304;
    })
    (lib.mkIf (cfg.enable && cfg.hostTuning.enable && cfg.hostTuning.udevRules) {
      services.udev.packages = [ udevRules ];
    })
  ];
}
