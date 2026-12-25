{
  description = "Reims Studio - GPU-accelerated macOS virtual machines on Windows and Linux";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = function:
        nixpkgs.lib.genAttrs systems (system:
          function {
            inherit system;
            pkgs = nixpkgs.legacyPackages.${system};
          });
    in
    {
      packages = forAllSystems ({ pkgs, ... }: {
        reims-studio = pkgs.callPackage ./nix/package.nix {
          src = ./.;
        };
        default = self.packages.${pkgs.stdenv.hostPlatform.system}.reims-studio;
      });

      apps = forAllSystems ({ system, ... }: {
        default = {
          type = "app";
          program = "${self.packages.${system}.reims-studio}/bin/reims-studio";
        };
        reims-studio = self.apps.${system}.default;
      });

      overlays.default = final: prev: {
        reims-studio =
          self.packages.${final.stdenv.hostPlatform.system}.reims-studio;
      };

      nixosModules.default = import ./nix/module.nix self;
    };
}
