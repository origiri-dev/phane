{
  flake-parts,
  ...
}@inputs:
flake-parts.lib.mkFlake { inherit inputs; } {
  imports = [
    ./base.nix
  ];

  perSystem =
    {
      pkgs,
      craneLib,
      system,
      ...
    }:
    {
      _module.args.pkgs = import inputs.nixpkgs {
        inherit system;
        config.allowUnfree = true;
      };

      packages = rec {
        default = orie;
        orie = pkgs.callPackage ./pkgs/orie.nix { inherit craneLib; };
      };
    };
}
