# rterm implementation plan

This is a work plan, not a release inventory. The baseline is `08870d6`.
Finish and verify the in-progress blur patch separately. Recheck the current
tree before each batch. Preserve concurrent changes. Start with B01 after
the blur work lands. Use one bounded assignment per batch or smaller part.
Each batch ends with a review of its diff and the evidence below.

## Current behavior to preserve

The app already has multiple windows, tabs, two-pane splits, a draggable
divider, focus routing, font aliases, zoom, search, selection, IME, clipboard
actions, mouse reporting, ANSI and truecolour. Tabs inherit the local working
directory when available. The status strip can show the foreground process,
RSS, PID and grid size. See [usage](usage.md) and [pane integration](integration.md).

Keep the pane embeddable without a workspace. One worker owns each PTY and
VT. New features must preserve bounded input, coalesced redraws, terminal
replies, scroll position, and child cleanup. Keep I/O off the UI thread.
Use public APIs of the pinned libghostty-vt. Check its headers and symbols
before adding bindings. Record unsupported cases instead of guessing.

## Delivery order

The arrows show required interfaces. Branches can proceed independently
when they have different file owners.

```mermaid
flowchart TD
    A[B01 Command state] -->|events and marks| B[B02 History and alerts]
    A -->|pane status| C[B03 Context and appearance]
    D[B04 Preferences and actions] -->|profile schema| E[B05 Launch profiles]
    E -->|launch identity| F[B06 Containers and SSH]
    F -->|context evidence| C
    D -->|shortcuts| G[B07 Workspace tree]
    G -->|stable IDs| H[B08 Tab management]
    H -->|layout format| I[B09 Restore layouts]
    E -->|profile references| I
    B -->|logical history| J[B10 Search and export]
    D -->|input policy| K[B11 Links and drops]
    D -->|font and palette settings| L[B12 Typography]
    L -->|cell metrics| M[B13 Graphics]
    D -->|launch action| N[B14 Quick terminal]
```

B03 can ship the appearance client before B06 adds context evidence.
B01 starts with runtime defaults and needs no settings migration. B04 can
start alongside B01. Integrate preferences into earlier features after B04.
The batch numbers identify work, not a requirement to serialize all tasks.

| Batch | Status | First files to inspect | Completion evidence |
| --- | --- | --- | --- |
| B01 | Planned | `src/core.rs`, `src/core/{vt.c,vt.rs,pty.rs,tests.rs}`, `src/ui.rs`, `src/ui/status.rs` | Per-pane command state and error chrome in three shells |
| B02 | Planned | `src/core/search.rs`, `src/pane.rs`, `src/ui/popup.rs` | Prompt navigation, output actions, duration and notifications |
| B03 | Producer available, client planned | `src/theme.rs`, `src/ui/controls.rs`, `docs/interop/` | Bus races, fallback and context precedence |
| B04 | Implemented | `src/main.rs`, `src/ui.rs`, `src/ui/{popup,status}.rs`, `src/fonts.rs` | Durable settings, editable shortcuts, palettes and history limits |
| B05 | Implemented | `src/main.rs`, `src/window.rs`, `src/core.rs`, `src/core/pty.rs` | Profile launches and literal argument tests |
| B06 | Implemented | Launch path from B05, `src/ui/popup.rs` | Local, container and remote identities with bounded discovery and evidence |
| B07 | Implemented | `src/ui.rs`, `src/ui/notebook.rs`, `src/ui/popup.rs` | Nested splits, focus, resizing and pane zoom |
| B08 | Implemented | `src/ui/notebook.rs`, `src/ui/{popup,tree}.rs`, `src/window.rs` | Keyboard overview, title prefixes, drag and keyboard reorder, live window transfer |
| B09 | Implemented | Workspace tree, window and profile modules | Versioned atomic state, fresh local restore, profile and cwd fallbacks, multi-window crash recovery |
| B10 | Implemented | `src/core/{search.rs,vt.c,vt.rs}`, `src/pane.rs` | Wrapped Unicode matches, large history and export |
| B11 | Implemented, verification pending | `src/links.rs`, `src/pane.rs`, `src/core/vt.c` | Explicit link activation and safe drops |
| B12 | Implemented, verification pending | `src/fonts.rs`, `src/settings/`, `vendor/gpui-pre/src/text_system/line_layout.rs` | Optional ligatures, font features, fallbacks and fixed-cell shaping |
| B13 | Implemented, verification pending | `src/core/{graphics.rs,vt.c,vt.rs}`, `src/pane/grid.rs` | Bounded Kitty image decoding and placement |
| B14 | Implemented, verification pending | `src/quick.rs`, `src/main.rs`, `src/launch.rs` | Repeated Wayland toggles retain one session |

## B01. Make the last command result visible

The unit of state is the PTY session. Use its stable identity, never a tab
index or the currently focused window. Keep a sequence number, monotonic
start time, duration if known and an optional exit code. Publish the latest
state in the immutable snapshot. Preserve start and finish events across
coalesced frames for later notifications. Do not store command strings.

| Input | Result in that session | Focused chrome |
| --- | --- | --- |
| New shell or no reliable integration | Unknown | Normal |
| Command starts | Running, clear previous code | Normal |
| Completion with 0 | Success | Normal |
| Completion with a known nonzero code | Failure | Red wash and accessible exit code |
| Confirmed user interrupt | Interrupted | Normal |
| Completion missing its code, lost synchronization or shell reset | Unknown | Normal |
| Prompt redraw, typing, scrolling or opening a menu | Keep last known result | Unchanged |
| Tab, split or window focus changes | Keep each session's own result | Derive from new focus |
| PTY ends | Exited, distinct from command failure | Neutral |

A nonzero status is a shell result. Never infer failure from stderr,
coloured text, process names, foreground PID changes or a line in the grid.
An application can return 130 itself. Treat it as an interrupt only with
corroborating evidence. Do not swallow Ctrl+C. Keep the previous result while
typing until an actual start marker arrives. An empty prompt refresh must
not invent a successful command.

1. Check whether the pinned public VT API exposes command boundaries and
   status. Prefer that path. Otherwise implement a bounded streaming observer
   on the worker for OSC 133 alongside the unchanged VT input. Handle A/B
   prompt boundaries, C start, D finish with optional status, BEL and ST,
   split writes, cancellation, invalid fields, oversized strings and control
   strings nested in other protocols. Keep every original byte for the VT.
   Treat reported status as an untrusted UI hint.
2. Support Bash, Zsh and Fish. Prefer existing markers. Provide opt-in
   session hooks for shells without them. Preserve startup files, user
   prompt hooks, exit status, pipelines and login behavior. Avoid duplicate
   events. Do not edit user dotfiles or wrap arbitrary executables. Document
   remote shells, multiplexers and unsupported shells as separate cases.
3. Derive a subtle vermilion wash from immutable chrome colours. Transition
   in 160 ms, or immediately for reduced motion. Reuse the existing glass
   layers. Keep the grid, selection and ANSI colours unchanged. Expose
   `Exit 101` in the customizable status strip and accessibility tree.
   Maintain 4.5:1 contrast. Use a text or icon cue in high contrast.
4. Test with real PTYs and fragmented synthetic streams. Run a successful
   command, a failing builtin, a pipeline, an interrupted job, a program
   that prints an error but exits 0, and a program that exits 101 silently.
   In two windows, fail A, visit successful B, return to A, then run a new
   command in A. Repeat across split peers, including a failure that arrives
   while hidden. Check unknown status, prompt redraw, shell exit, lost
   markers, rapid completions, theme changes and a shell without hooks.

## B02. Use the same command boundaries for history and alerts

Track prompt, input and output ranges in logical history coordinates.
Survive reflow and eviction. Invalidate expired ranges. Jump to previous
and next prompts, select the last output, and copy the last command's
output without prompt text, input echo or control sequences. Distinguish
empty output from missing history. Test multiline prompts and repeated
commands. Never infer boundaries from a prompt glyph.

Show command duration where known. Offer off, unfocused and always for
completion notifications, a configurable threshold and a one-shot action.
Proposed default is off. Use monotonic time and emit at most once per
session and sequence. Exclude output and command text. Focus the correct
pane on user activation if it still exists. Test a missing notification
service, cancellation, multiple background tabs and rapid focus changes.

## B03. Resolve appearance and context

The rshell 0.23.0 producer at `a2efa373203082dc11ea2d35adda0c13bb10edb6`
matches the [local XML](interop/org.rshell.Appearance1.xml). The producer
status in the [original proposal](interop/appearance.md) is historical.
Do not assume it is running. Implement only the consumer in rterm.

Use the session bus name and interface `org.rshell.Appearance1` and path
`/org/rshell/Appearance1`. Watch owner changes and subscribe to `Changed`
before `GetSnapshot`. Accept the highest generation per unique owner.
Reject late replies from former owners. Reset on replacement and reconnect
after bus loss. Validate opaque RGB, including black. Keep the file watcher
as the offline fallback. Test signal-before-reply, source-only changes,
slideshow, owner restart and absence on a private bus with two windows.

Proposed tint order, highest first, is command failure, local root (amber),
SSH (violet), container (teal), profile override, session accent. Allow
per-context overrides and disabling tints. Keep independent accessible
labels for simultaneous contexts even during failure. A theme update during
failure must appear when the error clears. Never mutate the global theme to
express a single pane's state. Remote titles and terminal output cannot
establish trusted identity.

## B04–B06. Preferences, launch and environment

- **B04** Add versioned preferences under the XDG config directory with a
  home fallback. Preserve unknown keys. Validate edits, write atomically,
  debounce reloads and retain the last good values after malformed input.
  Document precedence for CLI, environment, profile and global defaults.
  Keep existing font and status overrides. Offer named light and dark ANSI
  palettes, custom colours, configurable scrollback lines and bytes, and
  editable shortcuts with conflicts and reset. Keep current defaults of
  10,000 lines and 32 MiB. Distinguish live changes from next-session
  changes. Never silently truncate existing history. Test restart, read-only
  config, two writers, IME, Tab, Ctrl+C and alternate-screen key routing.
- **B05** Introduce one launch specification for CLI, tabs, splits and
  profiles. Retain `rterm [DIRECTORY]`. Add profile and working directory
  options plus `-e PROGRAM [ARG...]` consuming the remaining literal argv.
  Support shell, arguments, cwd, font family and size, palette, accent,
  environment overrides and target. Use direct process spawning. Test spaces,
  Unicode, empty arguments, leading dashes, missing binaries and invalid
  directories. Do not log environment values or serialize credentials.
- **B06** Add optional Podman, Toolbox and Distrobox discovery off-thread,
  explicit target selection and new-tab inheritance. Support named SSH
  destinations through the user's SSH client. Use normal host verification.
  Detect local effective root identity where reliable. Distinguish a
  configured destination from a verified live session. Handle nested
  contexts, stale evidence, disconnects, missing tools and timeouts.
  Use fake executables and disposable targets for tests.

## B07–B09. Workspace management

- **B07** Replace pair indices with stable window, tab and pane IDs and a
  recursive split tree. Each branch stores axis and ratio. Each leaf refers
  to one live pane. Preserve grouped notebook tabs, independent close
  targets, Alt group close, busy confirmation and one fused active tab.
  Provide keyboard focus traversal, directional movement, draggable dividers,
  minimum sizes and reversible pane zoom. Restore ratios and focus after
  zoom. Check mixed three-level layouts, closing any leaf, narrow widths,
  popup overlap across dividers and error tint after focus changes.
- **B08** Add a keyboard-accessible tab overview, user title prefixes, drag
  reorder, keyboard reorder, detach and transfer between windows. Move the
  live session without respawning it. Rebind focus and subscriptions.
  Verify PID, scrollback, selection, command result and split tree survive
  moves. Handle closing the last pane and cancelling a busy group close.
- **B09** Save versioned layout state atomically under XDG state storage.
  Restore window dimensions where supported, tab order, split ratios, focus,
  profile references and valid local directories. Make restoration optional.
  Start fresh shells. Never replay commands, automatically reconnect remote
  sessions, or save terminal contents, credentials or environment values.
  Handle deleted profiles, unavailable paths, interrupted writes and
  concurrent windows. Live process persistence is separate work.

## B10–B14. Terminal tools and rendering

- **B10** Search logical lines across soft wraps with next, previous,
  case-sensitive and regex modes. Map matches to physical cells after
  resize. Preserve wide and combining characters. Bound regex work and
  cancel stale searches. Export scrollback on explicit request to a file
  or editor using literal argv and a private temporary file with cleanup.
  Test invalid expressions, eviction, wrapped matches and large histories.
- **B11** Support OSC 8 and detected URLs through deliberate activation.
  Display the actual destination. Restrict schemes and reject malformed
  links. Drop files as correctly quoted paths for the active shell, never
  execute them. Preview dangerous multiline or control-containing input.
  Keep bracketed paste and Shift selection. Test multiple paths, quotes,
  spaces, remote panes, application mouse mode and denied clipboard actions.
- **B12** Add optional ligatures, font features and fallback configuration.
  Shape compatible runs within fixed cell advances. Preserve cursor,
  selection and hit testing through ligatures, style changes, CJK, emoji,
  combining marks and fractional scaling. Keep Fontconfig aliases.
- **B13** Audit the pinned Kitty graphics API before enabling image storage.
  Bound decoded dimensions, memory, placements and transfer sizes. Start
  with direct transfers. Reject unsupported host file access. Test malformed
  chunks, deletion, scroll, resize, alternate screens and cleanup. Keep
  snapshots immutable and release textures when no longer referenced.
- **B14** Provide a quick terminal toggle through a documented CLI action
  suitable for a user-defined Hyprland binding. Reuse one session across
  hide and show. Handle concurrent launches, focus return, compositor
  placement constraints and reduced motion. Never edit compositor settings.
  Verify under a disposable compositor and private session bus.

## Review and handoff

Assign one owner per file. Keep public contracts, dependency decisions and
integration under one lead. Implement only the requested batch. Update this
table with evidence when a batch passes. Keep unrelated work uncommitted.
Use separate atomic commits. Do not push without an explicit request.

For each batch run the applicable [development checks](usage.md#development)
including formatting, locked tests and strict Clippy. Run the package build
and flake checks on the combined tree. Use isolated homes and buses. Exercise
real shell programs as well as deterministic fixtures. Compare idle CPU,
input-to-frame latency and output throughput against the same build profile
and machine. Report coverage gaps and failed runs.

Implementation workers use text-only tools and report capture paths without
opening images. The visual reviewer checks native captures at 1360 × 928,
narrow windows and 1×, 4/3×, 5/3× and 2×. Compare tab joins, focus, split
geometry, popup contrast, motion and unchanged ANSI colours. Separate
software rendering evidence from physical GPU measurements.
