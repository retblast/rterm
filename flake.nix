{
  description = "rterm native Wayland terminal";
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs, ... }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
      inherit (pkgs) lib;
      libraries = with pkgs; [
        libghostty-vt
        fontconfig
        freetype
        libdrm
        libgcc
        libx11
        libxcb
        libxkbcommon
        openssl
        vulkan-loader
        wayland
      ];
      tools = with pkgs; [
        clang
        cmake
        pkg-config
      ];
      fonts = pkgs.makeFontsConf {
        fontDirectories = with pkgs; [
          dejavu_fonts
          noto-fonts-color-emoji
        ];
      };
      terminal = pkgs.rustPlatform.buildRustPackage {
        pname = "rterm";
        version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package.version;
        src = lib.cleanSource ./.;
        strictDeps = true;
        cargoLock.lockFile = ./Cargo.lock;
        nativeBuildInputs = tools ++ [
          pkgs.autoPatchelfHook
          pkgs.makeWrapper
        ];
        buildInputs = libraries;
        # GPUI loads platform libraries dynamically. Keep the search path
        # on the executable so it does not affect programs in the PTY.
        runtimeDependencies = map lib.getLib libraries;
        nativeCheckInputs = [
          pkgs.bashInteractive
          pkgs.coreutils
        ];
        preCheck = ''
          export SHELL=${pkgs.bashInteractive}/bin/bash
          export HOME="$TMPDIR/home"
          mkdir -p "$HOME"
          export FONTCONFIG_FILE=${fonts}
        '';
        postInstall = ''
          wrapProgram "$out/bin/rterm" \
            --set-default FONTCONFIG_FILE ${fonts}
        '';
        meta.mainProgram = "rterm";
      };
    in
    {
      packages.${system}.default = terminal;
      apps.${system}.default = {
        type = "app";
        program = lib.getExe terminal;
        meta.description = "Native Wayland terminal";
      };
      devShells.${system} = {
        default = pkgs.mkShell {
          strictDeps = true;
          packages =
            tools
            ++ (with pkgs; [
              cargo
              rustc
              rustfmt
              clippy
              zig_0_16
              git
            ]);
          buildInputs = libraries;
          LD_LIBRARY_PATH = lib.makeLibraryPath libraries;
          FONTCONFIG_FILE = fonts;
        };
        smoke = pkgs.mkShell {
          LD_LIBRARY_PATH = lib.makeLibraryPath libraries;
          FONTCONFIG_FILE = fonts;
          inputsFrom = [ self.devShells.${system}.default ];
          packages = with pkgs; [
            sway-unwrapped
            wtype
            grim
            vim
            python3
            dbus
            bashInteractive
          ];
          VK_DRIVER_FILES = "${pkgs.mesa}/share/vulkan/icd.d/lvp_icd.x86_64.json";
        };
      };
      checks.${system} = {
        headless = terminal;
        formatting =
          pkgs.runCommand "rterm-format"
            {
              nativeBuildInputs = with pkgs; [
                cargo
                rustfmt
              ];
              src = terminal.src;
            }
            ''
              cd "$src"
              cargo fmt --all -- --check
              touch "$out"
            '';
      };
    };
}
