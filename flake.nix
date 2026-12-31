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
          cantarell-fonts
          dejavu_fonts
          noto-fonts-cjk-sans
          noto-fonts-color-emoji
        ];
      };
      # The smoke fixture needs a font with ligatures to compare the shaped
      # glyphs with the plain ones. The package keeps its own font set.
      smokeFonts = pkgs.makeFontsConf {
        fontDirectories = with pkgs; [
          cantarell-fonts
          dejavu_fonts
          fira-code
          noto-fonts-cjk-sans
          noto-fonts-color-emoji
        ];
      };
      terminal = pkgs.rustPlatform.buildRustPackage {
        pname = "rterm";
        RTERM_FC_MATCH = "${pkgs.fontconfig.bin}/bin/fc-match";
        version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package.version;
        src = lib.fileset.toSource {
          root = ./.;
          fileset = lib.fileset.unions [
            ./Cargo.toml
            ./Cargo.lock
            ./build.rs
            ./assets
            ./scripts/shell-integration
            ./src
            ./tests
            ./docs/design/Lucide-LICENSE.txt
            ./docs/design/GPUI-LICENSE-APACHE
          ];
        };
        strictDeps = true;
        cargoLock = {
          lockFile = ./Cargo.lock;
          outputHashes = {
            "gpui-0.3.0" = "sha256-puTko3x55MHIAKZALLJg9pU9ZsgrQtlY+KjAah5TsUw=";
            "meniscus-core-0.3.0" = "sha256-TsgptwjGCVpS6xTdOq3yqRa5zcjvqp8ZMa3W7dfzI4M=";
            "zed-font-kit-0.14.1-zed" = "sha256-KXygi0olNQi5yM8eaJVykNDtbPMDjT+cWPBF8UrtXR4=";
            "wasm_thread-0.3.3" = "sha256-+lRLCIk0S6Y5ORYjDKsYYHia2FtoSoh+rWkQh7mnPBE=";
            "naga-31.0.1" = "sha256-HRs6Dox2zZZ60++39Jh/uQ/QnpaforxqbCOHxdyVrX4=";
          };
        };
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
          pkgs.fish
          pkgs.zsh
          pkgs.dbus
          pkgs.coreutils
          pkgs.gitMinimal
        ];
        preCheck = ''
          export SHELL=${pkgs.bashInteractive}/bin/bash
          export HOME="$TMPDIR/home"
          mkdir -p "$HOME"
          export FONTCONFIG_FILE=${fonts}
        '';
        postInstall = ''
          install -Dm644 -t "$out/share/rterm/shell-integration" scripts/shell-integration/rterm.{bash,fish,zsh}
          install -Dm644 docs/design/Lucide-LICENSE.txt "$out/share/licenses/rterm/Lucide-LICENSE.txt"
          install -Dm644 docs/design/GPUI-LICENSE-APACHE "$out/share/licenses/rterm/GPUI-LICENSE"
          mkdir -p "$out/share/applications"
          cat > "$out/share/applications/rterm.desktop" <<EOF
          [Desktop Entry]
          Type=Application
          Name=rterm
          GenericName=Terminal
          Exec=$out/bin/rterm
          Icon=utilities-terminal
          Categories=System;TerminalEmulator;
          Terminal=false
          EOF
          wrapProgram "$out/bin/rterm" \
            --suffix PATH : "${lib.makeBinPath [ pkgs.libnotify pkgs.xdg-utils ]}" \
            --set RTERM_SHELL_INTEGRATION_DIR "$out/share/rterm/shell-integration" \
            --run 'if [[ -z "$FONTCONFIG_FILE" && ! -r /etc/fonts/fonts.conf ]]; then export FONTCONFIG_FILE=${fonts}; fi'
        '';
        meta.mainProgram = "rterm";
      };
    in
    {
      packages.${system}.default = terminal;
      overlays.default = final: prev: { rterm = self.packages.${system}.default; };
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
              sccache
              mold
              dbus
              libnotify
              fish
              zsh
              nushell
              zig_0_16
              git
              fontconfig.bin
            ]);
          buildInputs = libraries;
          LD_LIBRARY_PATH = lib.makeLibraryPath libraries;
          RUSTC_WRAPPER = "sccache";
          CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C link-arg=-fuse-ld=mold";
          # The stdenv bash is built without interactive prompt decoding.
          # Shell-integration tests need the real interactive build.
          shellHook = ''
            export PATH=${pkgs.bashInteractive}/bin:$PATH
            export SCCACHE_DIR="''${XDG_CACHE_HOME:-$HOME/.cache}/sccache"
          '';
        };
        smoke = pkgs.mkShell {
          RTERM_TEST_FONTS = "${pkgs.dejavu_fonts}:${pkgs.cantarell-fonts}";
          LD_LIBRARY_PATH = lib.makeLibraryPath libraries;
          FONTCONFIG_FILE = smokeFonts;
          inputsFrom = [ self.devShells.${system}.default ];
          packages = with pkgs; [
            sway-unwrapped
            hyprland
            wtype
            grim
            fish
            zsh
            nushell
            nodejs
            vim
            htop
            ncurses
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
