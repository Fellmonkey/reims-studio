self:
{ config, lib, pkgs, ... }:
let
  cfg = config.programs.reims-studio;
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
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ cfg.package ];
    hardware.graphics.enable = lib.mkDefault true;
    hardware.graphics.extraPackages = [ pkgs.vulkan-loader ];
  };
}
