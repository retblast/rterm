# Embed a terminal

Create the pane once in a GPUI view constructor. Store the returned entity
in that view. Reuse it in each render. Each call to `Pane::new` starts a
separate shell. The host owns the surrounding sheet and shortcut policy.

```rust
use gpui::{App, AppContext, Entity, Window};
use rterm::{launch::LaunchSpec, pane::Pane};
use std::path::PathBuf;

fn terminal(cwd: PathBuf, window: &mut Window, cx: &mut App) -> Entity<Pane> {
    let spec = LaunchSpec {
        cwd: Some(cwd),
        ..LaunchSpec::local()
    };
    cx.new(|cx| Pane::new(spec, window, cx))
}
```

`Pane::new` uses the built-in session preferences. A host that owns
durable settings can call `Pane::new_with_preferences` and pass the
palette, scrollback budgets, font settings and directory fallback.

Set `LaunchSpec::target` to select a container or SSH context. Use
`LaunchTarget::from_name` for values such as `podman:web` or
`ssh:host/podman:web`. `Pane::target` returns the configured target and
`Pane::target_evidence` returns its current evidence. The host can use
these values for an accessible context label.

Place the entity in a flex container that fills the available space.
Set its background to `#242424`. Give the parent a minimum height and
width of zero so the grid can shrink. Clone the entity handle to place it
in the element tree. Use its GPUI focus handle for keyboard navigation.
Inspect `Pane::busy` before dropping the last handle. The host should ask
before it destroys a busy session. Pane creation needs no standalone
window and no global theme registration.

Meniscus owns notebook tabs. Build terminal or editor tabs with
`meniscus_ui::theme::tab::TabStyle` and `grouped_tabs` or
`tab_folder_styled`; do not copy the strip layout into a host. Use
`ui::notebook::NotebookSurface::Editor` for an editor sheet and
`Terminal` for a charcoal sheet, and place `sheet()` below the host's
Meniscus strip. An embedded pane does not change the owning variant.
`sheet_shadow()` takes the resolved tokens and maps the `TabStyle`
shadow to GPUI.

## Ownership and events

Read the arrows from input to output. Each pane has one worker.

```mermaid
flowchart LR
    UI[GPUI pane] -->|Bounded input queue and wake pipe| W[Session worker]
    W -->|Encoded input and replies| P[PTY master]
    P -->|Output bytes| W
    W -->|VT bytes and measured size| V[Ghostty terminal]
    V -->|Damaged cells and replies| W
    W -->|Immutable snapshot and one pending wake| UI
```

`src/core/pty.rs` allocates the master and slave. The child starts a
session, acquires its controlling terminal and becomes the foreground
process group. A Linux pidfd reports exit. The worker polls the PTY,
pidfd and wake pipe. It sleeps when idle. Dropping the last session
handle closes the wake pipe. The worker reaps the child. An exited
session can still scroll, search and resize until the pane closes.

`src/core/vt.c` includes the public headers. The worker owns one opaque
adapter through `src/core/vt.rs`. The adapter uses Ghostty's default
allocator and pairs each successful allocation with its free function.
It owns the text scratch buffer. Rust copies the title and cell text
before the next operation can invalidate them. The PTY reply callback
borrows a bounded Rust buffer only during a synchronous VT write or
resize. It copies bytes without calling the terminal again. A resize
returns the in-band size report when the application enabled mode
2048. The worker appends every reply to the PTY queue. The adapter
releases encoders, iterators and render state before freeing the
terminal and callback context. No C pointers reach GPUI.

Snapshot rows use shared ownership. The worker replaces damaged rows
and coalesces notifications. GPUI can skip intermediate snapshots
without skipping VT parsing. Input is bounded at 4096 queued operations
and 8 MiB. An oversized request or queue saturation reports an error
instead of blocking the UI. The worker pauses PTY reads if the outgoing
buffer fills. A reply overflow in one call terminates the session with
an error.
Scrollback has a 32 MiB budget and a 10,000-row limit. Ghostty allocates
history in pages, so the available row count can vary.

## Accent source

`theme::install` installs one global provider for the standalone app.
`src/theme/appearance.rs` is a thin adapter over
`meniscus_client::AppearanceClient`, which subscribes to
`org.meniscus.Appearance1` and accepts validated JSON snapshots. The
shared client owns retry, signal ordering and generation filtering. An
accepted snapshot accent overrides the standalone fallback. A snapshot
with no opaque accent leaves the fallback in effect.

The warm fallback remains the `rshell` file watcher. It subscribes before
reading the initial state. It reads `rshell/shell.json` and
`rshell/tokens.toml` under the XDG config directory. It falls back to
`$HOME/.config`. It never writes these files. Invalid edits keep the last
valid result. An explicit manual colour takes precedence over the theme
and the built-in blue. A late file change stays warm while a snapshot
accent is active. Snapshot accessibility flags do not replace rterm's own
settings; the preferences window owns high contrast, reduced motion and
reduced transparency. The VT palette is independent of the provider.

The wire contract, provider boundary and known shared-client limits are
documented in [shared appearance](interop/appearance.md).

## Shared controls

rterm pins `meniscus-core`, `meniscus-client` and `meniscus-ui` 0.3.0 to
`124fde52d778068bbc2c2336aa66c3ecfdf7a9bc`. Both `gpui` and `gpui_platform`
use the same revision as the Meniscus lockfile,
`32e777506226813e1a20199347e121230894e21e`.

Both windows build tokens through `theme::meniscus_tokens` and call
`compositor::configure_window`. Meniscus resolves the solid fallback when
compositor blur is unavailable. The components register their own regions.

- `tab::grouped_tabs` owns tab pressure, pointer light and release motion.
  The terminal sheet and grid stay fixed during a press.
- `button::icon_button`, `button::button` and `pebble::button` share the
  Pebble face and spring. Momentary actions pass `None`. Toggles pass
  `Some(open)`. The F6 target retains a focus wrapper because icon buttons
  do not accept a caller's focus handle.
- The footer uses a compact `widget::status` with a raised circular icon
  for the terminal context. The branch and memory toggles keep the whole
  label clickable. A Widget action would activate only its icon.
- Menus and lists use `row::Row` and `PageScroll`. At this revision a Row
  exposes `aria_label`, `aria_selected` and `aria_toggled`. It lacks
  `aria_keyshortcuts` and `aria_active_descendant`. Menu and binding labels
  include shortcut text even when the visual hint is hidden.
- Preferences uses `panel::frost_panel`, highlighted toggle rows and
  `controls::segmented`. Text size has three discrete commands. No setting
  in this view uses a continuous slider or needs a `level::Well`.

The following stay in rterm because they carry terminal-specific behavior
or use private Meniscus helpers.

- The 18 local SVG icons in `assets/` use Lucide's 1.6 px stroke and feed
  custom chrome controls and icon drawing. Meniscus `icons::IconName` uses
  a 2 px stroke and does not cover these custom assets.
- The terminal sheet in `src/ui/notebook.rs` and its `NotebookSurface`
  variant fills. Meniscus owns the grouped strip, overflow window, drag
  reorder, Alt-hover reveal, title marquee, close controls and tab style;
  rterm maps its pane/group data into `GroupedTabStrip`, keeps the pane
  layout domain and paints the sheet below the strip.
- Popup placement and blur. The menu, branch list and memory panel use
  `panel::emerging_card` during translucent transitions and
  `panel::pressable_frost_panel` at rest. Opaque panels keep the pressable
  frame throughout the transition. Reduced motion snaps to the target.
  rterm blurs a copy of its own terminal cells under the shared face.
  It lightens that copy just enough to account for the light transmitted
  by the sea-glass texture. Only the popup tokens report this local blur.
  High contrast and reduced transparency skip the copy entirely.
- The popup query field key routing and editing model in
  `Workspace::key` and `popup_key`. It serves search, target input and
  title-prefix modes with command-specific limits and does not use
  `meniscus_ui::text_input`.
- The font resolver in `src/fonts.rs`. It resolves `RTERM_FC_MATCH`, grid
  font features, ligatures and fallback families for terminal cells and
  does not use the Meniscus typography role resolver.
- The preferences keyboard cursor and binding capture. The shared
  notification policy control uses `with_highlighted_choice` to show the
  cursor separately from the active policy.
- The window's context and failure washes, edge light and frame gradients.
  These carry terminal state independently of the VT palette.
- The compositor capability monitor in `src/blur.rs`. It reads Wayland
  capability events and reports them to Meniscus; the components own the
  surface hints and opaque fallbacks through `compositor::configure_window`.
- The independent VT/ANSI palette and the Ghostty C adapter.

Keep shared control changes in meniscus and limit rterm to
terminal-specific needs.
