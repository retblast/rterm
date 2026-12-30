# rterm development guide

Build a native Linux terminal in Rust with GPUI and libghostty-vt. Target Wayland on Hyprland first. Keep the terminal pane reusable so rcodE can embed it without starting the standalone application.

<!-- rsuite-agent-layers:start -->
## Agent knowledge layers

This guide is one layer of the R-suite instructions. Load the layers in this
order. A later layer adds local rules and overrides an earlier layer only where
it says so.

1. **Shared R-suite guide** — `retblast/meniscus` `AGENTS.md` on `main`. It
   applies to Meniscus and every R-suite application.
2. **Shared topic notes** — `retblast/meniscus` `agents/*.md` on `main`. Read
   `agents/README.md` for the index, then load the notes for the current task.
3. **Repository guide** — `AGENTS.md` in the current repository. It holds entry
   points, local rules, and overrides.
4. **Repository topic notes** — `agents/*.md` in the current repository. Read
   `agents/README.md` for the index, then load the notes for the current task.
5. **Project documents** — `PLAN.md`, `STATUS.md`, `docs/`, and ADRs remain
   canonical for their subjects.

Read shared layers from the `main` branch of `retblast/meniscus`. Use a sibling
checkout at `../meniscus` when it is on `main`. Otherwise read the file from
GitHub `main`:
`https://raw.githubusercontent.com/retblast/meniscus/main/AGENTS.md` and
`https://raw.githubusercontent.com/retblast/meniscus/main/agents/<name>.md`.
Do not use a feature-branch copy or a vendored copy, and do not copy shared
text into another repository.

Shared files can change during a session when `main` moves. Re-read a shared
file when the task touches its topic. Reloading mid-session is safe and
expected.

To add knowledge, put a Markdown file in `agents/` and list it in
`agents/README.md`. Keep the guidance agnostic to the coding tool and model.
<!-- rsuite-agent-layers:end -->

## Start here

- Inspect the working tree and existing implementation before editing. Preserve concurrent changes. Keep changes inside rterm unless the user explicitly requests work in another repository.
- Read the [Meniscus guide](docs/design/meniscus-design-language.md), especially sections 5, 7.1, 7.2, 8 and 9. The application rules below refine the general shell rules.
- For new or updated HTML mocks, reuse the shared meniscus mock kit in `../meniscus/docs/mocks/kit/` (see `../meniscus/docs/mocks/kit/README.md`) instead of rebuilding control styles from scratch.
- Open the [interactive reference](docs/design/rcode-rterm.html#rterm). View 09 shows rterm. View 06 shows the embedded pane. Views 01 and 10 show the menu and empty project. Compare [rterm](docs/design/rterm.png), [rcodE](docs/design/rcode.png), [menu](docs/design/menu.png) and [empty project](docs/design/no-project.png) at 1360 × 928.
- The browser toolbar, sample commands, wallpaper and fake counters are fixtures. Keep them out of the product. Never embed the HTML as the application.
- Use rshell commit `d1226fe70902a5f4f4b71776f891cc5fcc1d3fc9` as the initial comparison baseline. Inspect its `src/theme/`, `src/ui/shell/appearance.rs`, `src/ui/shell/wallpaper.rs`, `src/services/shell_config.rs` and `docs/design/meniscus/desktop-preview.html`. Locate sibling repositories relative to the checkout. Keep local paths out of manifests, builds and documentation.

## Parallel workflow

For work with independent parts, use focused subagents in parallel when available. The lead owns shared interfaces, dependency decisions, integration and the final review. Agree on PTY events, render snapshots, pane boundaries and the theme provider before dividing implementation.

| Role | Responsibility |
| --- | --- |
| Terminal core | Ghostty bindings, input encoding, PTY lifecycle and protocol tests |
| Native UI | GPUI grid, shared controls, notebook tabs, panes and live theme updates |
| Build and performance | Flake, packaging, CI, throughput and frame pacing |
| Verification | Independent fixtures, accessibility, regression tests and visual comparisons |

Assign each file to one owner. Queue remaining roles when slots are full. Use deterministic snapshots for UI work while the PTY is under development. Each handoff lists changed files, checks, evidence and open risks. Integrate the real pane early. Run checks again on the combined tree.

## Terminal architecture

1. Prove one real shell end to end before expanding the interface. Pin compatible Rust, GPUI, Ghostty and Zig revisions. Verify symbols against the pinned Ghostty public C headers. Isolate unsafe FFI in a small adapter. Document pointer lifetimes, callbacks, allocation, thread ownership and cleanup.
2. Give each pane an independent PTY, child process and terminal state owner. Set up the controlling terminal and foreground process group. Handle partial I/O, terminal replies, EOF, cancellation, exit and child reaping. Resize the emulator and PTY together from measured cell dimensions.
3. Keep process, PTY, file and IPC work off the GPUI thread. Bound queues and apply backpressure without losing terminal bytes. Coalesce redraw requests and render stable snapshots. Update damaged rows. Avoid continuous repainting when idle.
4. Preserve styled cells, Unicode widths, combining characters, fallback fonts, cursor modes, scrollback, selection and alternate screens. Keep the viewport anchored while reading older output. Respect application keyboard and mouse modes, IME and bracketed paste.
5. Provide independent tabs and splits, draggable dividers, keyboard navigation, search, copy, paste and zoom. Preserve Ctrl+C for the foreground application. Use Ctrl+Shift+T/W for new and close, Ctrl+Shift+C/V for copy and paste, and Ctrl+Shift+F for search.
6. Treat terminal output as untrusted. Require deliberate action for links and clipboard access. Confirm before closing busy sessions. Keep session contents and credentials out of logs and fixtures.

## Shared Meniscus controls

Compare the public `meniscus_ui` components (from `retblast/meniscus`) with rshell before making new ones. Reuse compatible controls. Put missing defaults in one shared layer. Keep geometry, typography, material colours, contrast and motion in tokens. Avoid per-view copies. Document any dependency gap before proposing changes outside rterm.

- Keep the application window stationary. Only empty space on floating menus, popovers and subordinate windows responds to panel pressure, at 30% strength. A child press moves only the child. Never move the grid during selection, typing or divider drags.
- Omit visible application titles. Keep accessible names and native metadata. In rcodE, centre the project name in the sidebar header. Use muted “No project open” when empty. Keep the area before the first tab clear.
- Align the first tab and sheet on one left edge. Fuse the active tab to the sheet with matching fill, 10 px top corners and 8 px concave feet. Omit the first tab’s left foot. Use equal heights and one exterior shadow. Keep selection, close buttons, overflow and split focus distinct.
- Use charcoal paper (#242424) with #E4E4E0 text for terminal content. Keep ANSI and truecolour output independent of chrome. Clicking the terminal focuses its cell cursor. Never draw a field or accent rectangle around the command line. Preserve visible keyboard focus elsewhere.
- Use Lucide icons with 1.6 px round strokes and 10–16 px artwork inside larger hit targets. Keep the [license notice](docs/design/Lucide-LICENSE.txt). Anchor the menu below its trigger, align trailing edges, group commands and size to content. Opening it must preserve layout. Support arrows, Escape, outside dismissal and focus return.
- Use 16 px panels, 14 px groups, 11 px fields, 10 px buttons and 8 px chips. Keep ordinary button cursors as arrows. Move the existing reflection away from pressure. Tilt labels and icons with the face. Follow held drags and settle on release. Use 90 ms tracking, 160 ms state changes and 260 ms sliding selection.
- Meet 4.5:1 text contrast. Respect reduced motion, reduced transparency and high contrast. Provide an opaque fallback when blur is unavailable. Never change global compositor settings.

## Live accent

Follow rshell by default. Read `shell.json` and `tokens.toml` under `$XDG_CONFIG_HOME/rshell` with the usual `$HOME/.config/rshell` fallback. Never write those files. Resolve an enabled, available wallpaper accent first, then `appearance.accent`, then the theme’s `colors.accent`, then the built-in default.

Subscribe before reading the initial snapshot. Watch directory creation, replacement, deletion and recreation. Debounce changes and parse off-thread. Keep the last valid palette through partial writes. Handle a confirmed reset. Recompute from immutable defaults and update every window, menu and pane through one provider. Preserve focus, sessions, selection and scroll position.

The wallpaper flag alone cannot supply a colour. Verify a live producer and reconnect behaviour before claiming wallpaper sync. Keep manual accent updates functional without rshell. Test with private fixtures and a fake event source.

## Nix development and verification

Provide a reproducible project flake for x86_64-linux with a default development shell, package, app and named checks. Keep toolchains, headers, runtime libraries, fonts and graphics dependencies consistent across development and CI. Use pinned inputs and respect lockfile permissions. Avoid network access during sandboxed builds. Do not install packages persistently or activate system configurations.

Once the flake and project exist, run the applicable checks from the repository root (`rterm` has no `.envrc` yet; use `nix develop -c` unless you add a local `.envrc` with `use flake` and run `direnv allow`, in which case `direnv exec .` can be used for faster edit-test loops):

```sh
nix develop -c cargo fmt --all -- --check
nix develop -c cargo clippy --workspace --all-targets --locked -- -D warnings
nix develop -c cargo test --workspace --locked
nix flake check
nix build .# --no-link
```

Use `nix run .#` for a smoke test inside a disposable compositor with a private session bus and isolated home. Never drive the owner’s desktop or use their configuration as a test fixture.

- Test fragmented VT streams, replies, Unicode width, resizing, input modes, process cleanup, independent panes and live accent changes. Include atomic replacement, invalid input, reset and producer restart.
- Exercise a real shell, full-screen editor and high-output workload. Measure idle CPU, latency and dropped frames. Check cancellation and closure under load.
- Compare native renders with the references at 1×, 4/3×, 5/3× and 2×. Check first, middle and last tabs, narrow windows, menu geometry, terminal focus and corner lighting. Capture timed sequences for motion.
- Report the exact checks run, failures, skipped cases and remaining uncertainty. Distinguish browser checks, native tests and hardware measurements. Keep acceptance claims within the evidence.
