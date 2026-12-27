{
  description = "nyar — lightweight ops & team communication hub";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
    }:
    let
      system = "x86_64-linux";
      pkgs = import nixpkgs {
        inherit system;
        overlays = [ (import rust-overlay) ];
      };
      rustToolchain = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
      rustPlatform = pkgs.makeRustPlatform {
        cargo = rustToolchain;
        rustc = rustToolchain;
      };
      runtimeLibs = with pkgs; [
        libxkbcommon
        wayland
        vulkan-loader
        libGL
        expat
        fontconfig
        freetype
        openssl
        aws-lc
        sqlcipher
      ];

      nyar-cosmic = rustPlatform.buildRustPackage {
        pname = "nyar-cosmic";
        version = "0.1.0";
        src = self;
        cargoRoot = "apps/cosmic";
        buildAndTestSubdir = "apps/cosmic";
        cargoLock = {
          lockFile = ./apps/cosmic/Cargo.lock;
          allowBuiltinFetchGit = true;
        };
        doCheck = false;

        nativeBuildInputs = with pkgs; [
          pkg-config
          makeWrapper
        ];
        buildInputs = runtimeLibs;

        postInstall = ''
          install -Dm644 apps/cosmic/data/io.nyar.Cosmic.desktop \
            $out/share/applications/io.nyar.Cosmic.desktop
          install -Dm644 assets/icons/io.nyar.Cosmic.png \
            $out/share/icons/hicolor/256x256/apps/io.nyar.Cosmic.png
          wrapProgram $out/bin/nyar-cosmic \
            --prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath runtimeLibs}
        '';

        meta = with pkgs.lib; {
          description = "Native COSMIC desktop client for nyar";
          homepage = "https://github.com/constXife/nyar";
          license = licenses.asl20;
          mainProgram = "nyar-cosmic";
          platforms = [ system ];
        };
      };

      nyar-cli = rustPlatform.buildRustPackage {
        pname = "nyar-cli";
        version = "0.1.0";
        src = self;
        cargoLock.lockFile = ./Cargo.lock;
        cargoBuildFlags = [
          "--package"
          "nyar-cli"
          "--bin"
          "nyar-cli"
        ];
        doCheck = false;

        nativeBuildInputs = [ pkgs.pkg-config ];
        buildInputs = with pkgs; [
          openssl
          aws-lc
        ];

        meta = with pkgs.lib; {
          description = "CLI client for nyar";
          homepage = "https://github.com/constXife/nyar";
          license = licenses.asl20;
          mainProgram = "nyar-cli";
          platforms = [ system ];
        };
      };
    in
    {
      packages.${system} = {
        default = nyar-cosmic;
        inherit nyar-cosmic nyar-cli;
      };

      apps.${system}.default = {
        type = "app";
        program = "${nyar-cosmic}/bin/nyar-cosmic";
      };

      devShells.${system}.default = pkgs.mkShell {
        nativeBuildInputs = with pkgs; [
          rustToolchain
          curl
          gcc
          pkg-config
          weston
        ];
        buildInputs = runtimeLibs;
        LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath runtimeLibs;
      };
    };
}
