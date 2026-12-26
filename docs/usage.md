# Build and run rterm

rterm is a native Linux terminal built with GPUI and libghostty-vt.
Run `nix run .# -- DIRECTORY` to start your shell in that directory.
If you omit the directory, the terminal uses the current directory.
The shell comes from `$SHELL` with a fallback to `/bin/sh`.

The flake targets x86_64 Linux. Use a Wayland session with a working
Vulkan driver. The package provides the Vulkan loader. The driver comes
from the host. The package also includes a desktop entry.

## Quick start

From the repository root, run the following commands as needed.

```sh
nix build .# --no-link
nix run .#
nix run .# -- "$HOME"
RTERM_UI_FONT=sans RTERM_FONT=monospace nix run .#
RTERM_STATUS=directory,process,pid,memory,grid nix run .#
```

At startup, rterm uses Fontconfig to resolve `system-ui` for controls and
`monospace` for the grid. Set `RTERM_UI_FONT` or `RTERM_FONT` to a family
name or an alias such as `sans` or `serif`. Use a fixed-width font for
the grid. Each column uses the advance of M rounded to device pixels.
Restart rterm to pick up a change to font aliases. The package respects
`FONTCONFIG_FILE` and the desktop configuration. It provides fallback
fonts for machines without a system configuration.

The rounded frame requests Wayland blur when available. Popups use
solid frost unless the compositor can blur the terminal behind them.
High contrast and reduced transparency make both surfaces opaque.
The terminal grid stays opaque.

## Saved workspace layout

rterm saves the workspace layout under the XDG state directory. The default
path is `$XDG_STATE_HOME/rterm/layout.toml`. If `XDG_STATE_HOME` is not set,
the path is `$HOME/.local/state/rterm/layout.toml`. Set `RTERM_LAYOUT_STATE`
to use a different file for one process.

The saved state contains window dimensions, notebook tab order, split axes
and ratios, focus, profile names, and local working directories. The file
uses a versioned schema and an atomic replace. One writer keeps concurrent
windows in one state file.

```sh
nix run .#                 # Restore the saved workspace when possible
nix run .# -- --restore    # Require restoration
nix run .# -- --no-restore # Start with a fresh workspace
```

A launch option, such as a directory, profile, target, or `-e` command,
turns off automatic restoration. `--restore` cannot be combined with a
launch option.

Restored panes always start fresh local sessions. rterm does not restore
terminal output, command text, process identifiers, environment values,
credentials, or remote connections. A deleted profile uses the default
local shell. A remote profile also starts a local shell. A removed profile
program falls back to the default shell. A missing working directory falls
back to the default launch directory.

## Quick terminal

`rterm --toggle` opens a quick terminal window. The window holds one
pane. A second request hides it, and a third request shows it again.
The shell session keeps running while the window is hidden, so the
working directory, the scrollback and the running programs stay.

The first request starts the process that owns the quick terminal.
Later requests go to that process through a socket in the runtime
directory, so only one quick terminal runs at a time. The owner keeps
the socket and the lock file under `$XDG_RUNTIME_DIR/rterm`, or under
`$TMPDIR/rterm-UID` when the session has no runtime directory. Both
files are owner-only. The session ends when the owner process ends.

The window asks for the full width of the usable area of the display
and about 42 percent of its height. The usable area leaves out the
panels of the compositor. The compositor owns the placement: rterm
never changes a compositor setting, so a panel rule, a window rule or
a float rule still applies. The window opens with a short slide. The
slide is instant when the settings file asks for reduced motion. The
focus returns to the window that had it when the quick terminal hides.

Bind the action in Hyprland. Put the binding in
`~/.config/hypr/hyprland.conf`.

```ini
bind = $mainMod, grave, exec, rterm --toggle
```

A window rule can turn the quick terminal into a panel. The rule of the
compositor wins over the size that rterm asks for.

```ini
windowrulev2 = float, class:^(rterm)$, 1
windowrulev2 = move 40 60, class:^(rterm)$, 1
windowrulev2 = size 760 300, class:^(rterm)$, 1
```

Use `rterm` from the installed package. A development build needs the
full path to the binary.

The action stands alone. It cannot be combined with a directory, a
profile, a target, `-e`, `--restore` or `--no-restore`. It never
restores the saved workspace layout and never writes one.

The quick terminal shows the grid of one pane. It has no notebook tabs,
no splits and no status strip. It reads the settings file when it
starts. A later change to the settings file applies to the next start
of the quick terminal.

## Containers and SSH

Use `--target` to select a launch context. The menu also has an
`Open target` action. It lists containers found from Podman, Toolbox and
Distrobox and accepts an SSH destination.

```sh
nix run .# -- --target podman:web
nix run .# -- --target toolbox:fedora
nix run .# -- --target distrobox:web
nix run .# -- --target ssh:host
nix run .# -- --target ssh:host/podman:web
```

A target chain runs from left to right. The example runs `podman` on
`host` through SSH. Each layer must be one of these values:

- `local` runs on this host.
- `podman:NAME` runs in a Podman container.
- `toolbox:NAME` runs in a Toolbox container.
- `distrobox:NAME` runs in a Distrobox container.
- `ssh:HOST` runs through the user's `ssh` client. `user@host` and SSH
  config aliases work.

rterm does not disable SSH host verification. It uses the normal
`known_hosts` rules and the user's SSH configuration. An interactive
launch can ask for a password in the terminal. The short verification
probe does not ask for a password.

Container discovery runs on a worker thread. A missing client, a failed
client or a timeout does not block the interface. The target menu shows
which optional tools were unavailable. The inventory refreshes when the
menu opens.

New tabs and splits inherit the active target and command payload. A
local session also inherits its live directory. A container or SSH
session does not copy a local path into the remote context. Remote
launches do not accept a host working directory or non-`PATH`
environment overrides.

The footer reports the target identity and its evidence. `configured`
means that the destination is selected but the full target chain was
not verified. `live` means that a bounded probe reached the chain and
the session is still running. `disconnected` means that the session
ended. Local root status comes from the launcher's effective user ID.
It never comes from remote titles or terminal output.

## Preferences

Open the menu and select Preferences to change the palette, chrome
options, notification policy, status fields and keyboard shortcuts.
rterm stores the changes in `config.toml` under the XDG config directory.
It keeps unknown file keys and uses an atomic write. See
[preferences](preferences.md) for the file format, precedence rules and
the settings that apply only to the next session.

## Status strip

Open Preferences to toggle the directory, grid dimensions, foreground
process, memory, PID and command exit status. The change is stored in the
settings file and applies to the running windows and later launches. Set
`RTERM_STATUS` to a comma-separated list to override the file for one
process. It defaults to `directory,grid,process,memory,exit`. Add `pid`
to show the process ID. The strip hides less important fields on narrow
windows.

The name, PID and resident memory (RSS) describe the foreground process
group leader in the focused pane. At the prompt this is usually the
shell. In a pipeline the figure excludes other processes. It also
excludes the renderer and other tabs. Linux reports approximate RSS
through `/proc/PID/status`. The PTY thread samples it every two seconds
and after input. Unavailable values stay hidden.

Inside a Git work tree the strip starts with a branch icon and the
current branch. The branch comes from the nearest `.git` directory,
including the `.git` pointer file of a linked work tree. A detached
`HEAD` shows its short hash in amber. rterm reads `HEAD` itself and
refreshes the answer at most every two seconds. It does not run `git`,
so the label shows no dirty state and no ahead or behind counts.

New shells receive `TERM=xterm-256color` and `COLORTERM=truecolor`.
rterm clears the launcher's `NO_COLOR` for interactive sessions. Set
it in your shell startup file if you prefer monochrome output.

## Command status

Each pane can show the last command result when the shell emits OSC 133
prompt markers. rterm stores only the state, sequence number, duration
and exit code. It never stores command text. The status strip shows
`Running`, `Exit 0`, `Exit 101` or `Interrupted`. A known nonzero exit
also tints the window chrome with a subtle vermilion wash. A Ctrl+C
interrupt reads `Interrupted` only when the shell reports exit 130 for
that same command. Screen output, colours and process names never
create a result by themselves.

Standard shell integrations that already emit OSC 133 also work.
Nushell emits these markers from its default configuration
(`$env.config.shell_integration.osc133`), so it needs no integration
file.
The Nix package sets `RTERM_SHELL_INTEGRATION_DIR` for its child shells.
To opt in, source the file for your shell from that directory. For a
development build, use the checkout's `scripts/shell-integration` directory.
Use one integration at a time.
Bash requires version 4.4 or later with the default `promptvars` option.
Its hook uses `PS0` and leaves DEBUG traps unchanged.

```sh
# Choose the line for the current shell.
source "$RTERM_SHELL_INTEGRATION_DIR/rterm.bash"
source "$RTERM_SHELL_INTEGRATION_DIR/rterm.zsh"
source "$RTERM_SHELL_INTEGRATION_DIR/rterm.fish"
```

rterm does not edit your dotfiles. Without markers the status stays
unknown and the chrome stays normal. Remote shells and multiplexers
are separate cases: the markers must reach rterm unchanged, or the
status stays unknown.

## History and notifications

The same OSC 133 markers give rterm the boundaries of the last command.
Use the menu to jump to the previous or next prompt, to select the last
command output, or to copy that output to the clipboard. The copied text
holds the output only. It leaves out the prompt, the echoed input and
control sequences. A command that printed nothing has no text to copy
and leaves the clipboard unchanged. A range that left the retained
scrollback has no text to copy.

The boundaries follow the cell through scrolling, pruning and reflow, so
a jump and a copy still point at the same command after the terminal
resizes or the history moves.

The status strip shows the duration of the last command next to its exit
code, for example `Exit 0 · 1.2s`.

Completion notifications are off by default. The settings file stores the
policy and threshold. The Preferences panel changes the policy. Set
`RTERM_NOTIFICATIONS`
to `unfocused` to notify only for panes that do not hold the focus, or to
`always` to notify for every finished command. Set
`RTERM_NOTIFICATION_THRESHOLD` to a number of seconds to ignore short
commands. These environment values override the file for that process.
The menu command `Notify command result` raises one notice for
the running command when it finishes, or for the latest result if idle.
It bypasses the policy and threshold. Each result can raise one notice. The notice carries the
exit code and the duration only. It never carries output or command text.
Activating the notice focuses the pane again when it still exists.

The notice service is optional. rterm uses `notify-send` by default. Set
`RTERM_NOTIFY_COMMAND` to another libnotify-compatible program. A missing
service is ignored. At most four notification helpers can wait for a
response at once. Additional notices are skipped while all four are busy.

## Keyboard and mouse

| Action | Shortcut |
| --- | --- |
| New window | Ctrl+Shift+N |
| New tab or close focused pane | Ctrl+Shift+T or Ctrl+Shift+W |
| Next or previous tab group | Ctrl+Tab or Ctrl+Shift+Tab |
| Split into columns or rows | Ctrl+Shift+D or Ctrl+Shift+E |
| Change focus to the nearest split peer | Ctrl+Shift+J |
| Move focus left, right, up or down | Ctrl+Shift+Arrow |
| Zoom or restore the focused pane | Ctrl+Shift+Z |
| Copy or paste | Ctrl+Shift+C or Ctrl+Shift+V |
| Search the scrollback | Ctrl+Shift+F, then Enter for an older result |
| Scroll one page | Shift+Page Up or Shift+Page Down |
| Larger, smaller or default text | Ctrl++ or Ctrl+- or Ctrl+0 |
| Focus the toolbar | F6 or Ctrl+Shift+F6 |
| Open the menu | F10 or Ctrl+Shift+F10 |
| Navigate the menu | Tab, Shift+Tab, arrow keys and Enter |
| Close the panel and return to the grid | Escape |

The Preferences panel can edit these bindings. A conflicting binding is
rejected and the old value stays active.

With the grid focused, Tab and Shift+Tab go to the active session.
Use F6 to move focus to the toolbar and Escape to return to the grid.
Programs that use the alternate screen receive F6, F10, Shift+Page Up
and Shift+Page Down. Use Ctrl+Shift+F6 or Ctrl+Shift+F10 to access the
controls while those programs run.

Click a pane to focus it. Drag to select. Double-click a word or
triple-click a row. Hold Shift to select in an application that uses
mouse reporting. Ctrl+C goes to the foreground application.
Clipboard access requires an explicit action. Terminal output never
opens a URL or changes the system clipboard on its own.

New tabs inherit the active shell directory when procfs permits it.
A split group shares one notebook tab. The tab contains one button for
each pane, even when the split layout has several levels. Select a pane
button to focus it. Each small close button closes only that pane.
Hover over the group and hold Alt to reveal the button on the right that
closes every pane in the group. If any pane is busy, rterm asks before
closing the group. Ctrl+Tab moves between tab groups and restores the
last focused pane in each group. Ctrl+Shift+J selects the nearest split
peer. Ctrl+Shift+Arrow moves focus in the visible direction.

Each split command creates a branch at the focused pane. Columns and
rows can be nested in the same group. The split button in the header
alternates between a column split and a row split on each click. Hold
Alt while the pointer hovers over it to preview the opposite axis: the
icon rotates and a click splits on that axis. The pending axis does not
change.
The menu's `Join panes` action
detaches the nearest branch into a separate tab group without closing a
session. Drag a divider to resize its branch. rterm keeps both panes
at or above the practical minimum size when the window has enough room.
Ctrl+Shift+Z zooms only the focused pane. The split tree and ratios stay
unchanged, and the saved pane regains focus when zoom is restored. Use
the menu to change text size for the focused pane. The Preferences panel
stores high contrast, reduced transparency, reduced motion and the other
global options in the settings file.

Open `Tabs and windows` from the menu to manage notebook groups with the
keyboard. The overview can select a group, move it left or right, set a
user title prefix, detach it to a new window, or move it to another open
window. Ctrl+Shift+Left and Ctrl+Shift+Right reorder the active group while
the overview is open. F2 edits the focused pane's title prefix. You can also
drag a group tab to another position in the strip. A detached or transferred
group keeps its live process, scrollback, selection, command result, and
nested split tree. rterm moves the existing pane instead of starting a
replacement shell.

The terminal asks for confirmation if it sees another foreground process
group. This check cannot identify every shell builtin or background job.
When a shell process exits, including after Ctrl+D or `exit`, its pane
closes automatically. The window closes when its last pane exits. A
launch error keeps its pane open so the footer can show the error.

## Search and export

Ctrl+Shift+F opens the find panel for the focused pane. The panel keeps
the query and the match modes while it stays open. Closing the panel
clears the highlight.

The search reads logical lines. A match that spans a soft wrap is
highlighted on every physical row that holds part of it. Wide
characters and combining marks keep their cell positions.

| Action | Input |
| --- | --- |
| Search the scrollback | Ctrl+Shift+F |
| Select an older result | Enter or Up in the find panel |
| Select a newer result | Shift+Enter or Down in the find panel |
| Match upper and lower case as different | The `Aa` button |
| Treat the query as a regular expression | The `.*` button |
| Export the scrollback | `Export scrollback` in the menu |

Typing in the find panel starts a new scan. The scan runs on the
session worker in bounded chunks, so the grid keeps drawing while a
large history is read. A new query replaces the running scan. A query
that is not a valid regular expression reports the error under the
field and leaves the previous result untouched.

The export writes the retained history and the visible screen to a
private temporary file. It then opens that file with the command in
`VISUAL`, or with the command in `EDITOR` when `VISUAL` is unset. The
command line is split into literal arguments. No shell runs it, so
quotes and spaces stay inside the argument they belong to. The file is
owner-only, and rterm removes it after the editor command exits. Use an
editor that does not detach from its parent, such as `code --wait` or
`vim`, so the file stays until you finish reading it. The export holds
logical lines without soft wraps and keeps one final newline.

## Links and file drops

The grid marks the links in its output. A link is an OSC 8 destination
from the program, or a plain text address that rterm detects in the
row. The text of a link keeps the colour of the cell. Only the
underline marks it.

| Action | Input |
| --- | --- |
| See the destination of a link | Move the pointer over the link |
| Open a link | Ctrl+click the link, then Enter |
| Cancel a link | Escape |
| Drop files into the shell | Drag files from a file manager |

The hint at the bottom of the pane shows the real destination of the
link under the pointer. It is the OSC 8 destination, not the text that
the program printed, so a program cannot hide the target behind
friendly text. Ctrl+click opens a panel with the same destination.
Enter opens it with the desktop opener and Escape closes the panel.
The opener receives the destination as one argument, so no shell runs
it.

Only `http`, `https` and `mailto` destinations open. A destination with
another scheme, with a space, with a control character or without a
host is refused. A refused destination is not marked as a link, so the
pointer never suggests it.

An application that uses mouse reporting still receives ordinary
clicks. A Ctrl+click on a link is deliberate, so the application does
not receive that click.

Dropping files on a pane inserts the paths as literal shell arguments.
Each path is quoted on its own, so a space or a quote in a file name
stays inside its argument. The text is pasted into the session. It is
never sent as a command, and rterm never runs the dropped file. A
remote session refuses a drop, because a local path does not name a
file on the remote host.

Text with a line break or a control character waits for a review. The
panel shows the exact text with the control characters written out, so
the user sees what the terminal inserts before it reaches the shell.
The same review covers a paste from the clipboard, because a program
that reads raw input can act on a line break. Enter inserts the text
and Escape cancels it.

## Development

Run `nix develop` to enter the shell. Use `cargo run --locked` there.
The following commands work from a normal shell.

```sh
nix develop -c cargo fmt --all -- --check
nix develop -c cargo clippy --workspace --all-targets --locked -- -D warnings
nix develop -c cargo test --workspace --locked
nix build .#checks.x86_64-linux.headless --no-link
nix flake check
nix build .# --no-link
```

The headless check builds the package and runs the Rust tests, including
the PTY and accent fixtures. It needs no compositor. To exercise the
package in a disposable Sway session with a private bus, run the commands
below. Use a new output directory for each run. The smoke shell uses
Mesa software Vulkan. The child receives a fresh home directory. The test keeps
the smoke shell’s fixed font configuration for consistent pixel checks.

```sh
nix develop .#smoke -c python3 -u scripts/smoke.py /tmp/rterm-bash-test env -u LD_LIBRARY_PATH nix run .# --
nix develop .#smoke -c python3 -u scripts/smoke.py --fish /tmp/rterm-fish-test env -u LD_LIBRARY_PATH nix run .# --
nix develop .#smoke -c python3 -u scripts/smoke.py --keys /tmp/rterm-keys-test env -u LD_LIBRARY_PATH nix run .# --
nix develop .#smoke -c python3 -u scripts/smoke.py --ime /tmp/rterm-ime-test env -u LD_LIBRARY_PATH nix run .# --
nix develop .#smoke -c python3 -u scripts/smoke.py --targets /tmp/rterm-targets-test env -u LD_LIBRARY_PATH nix run .# --
nix develop .#smoke -c python3 -u scripts/smoke.py --workspace /tmp/rterm-workspace-test env -u LD_LIBRARY_PATH nix run .# --
nix develop .#smoke -c python3 -u scripts/smoke.py --split-button /tmp/rterm-split-button-test env -u LD_LIBRARY_PATH nix run .# --
nix develop .#smoke -c python3 -u scripts/smoke.py --nu /tmp/rterm-nu-test env -u LD_LIBRARY_PATH nix run .# --
nix develop .#smoke -c python3 -u scripts/smoke.py --exit /tmp/rterm-exit-test env -u LD_LIBRARY_PATH nix run .# --
nix develop .#smoke -c python3 -u scripts/smoke.py --launch-error /tmp/rterm-launch-error-test env -u LD_LIBRARY_PATH nix run .# --
nix develop .#smoke -c python3 -u scripts/smoke.py --quick /tmp/rterm-quick-test env -u LD_LIBRARY_PATH nix run .# --
```

The `--targets` mode uses fake container clients. It checks explicit target
selection and new-tab target inheritance through text markers. It does not
inspect screenshots. The `--workspace` mode also uses text markers. It checks
nested split focus, directional movement, reversible pane zoom, tab focus
restoration and busy close confirmation without taking screenshots. The
`--split-button` mode presses the top and bottom of the first tab. It checks
that the sheet tilts in opposite directions and the label returns to rest.
A press on the grid must leave the sheet still. This mode also checks the
Git branch label and popover, then reads PTY sizes to verify split direction
and the Alt override. The `--frost` mode checks the solid menu and
Preferences backgrounds under Sway. The `--nu` mode checks that
Nushell runs as the interactive shell and keeps Tab completion and cursor
editing. The `--exit` mode starts a
short shell command and checks that its exit closes the pane and the window.
The `--launch-error` mode uses a profile whose program has a missing
interpreter and checks that the window stays open with the error text.
The `--quick` mode starts the client with `--toggle` and sends two more
requests. It checks that the window hides and shows again, that the owner
process and its shell stay alive across the hide, that the session is
the same one after the show, that the shell gets no resize signal while
the window is hidden, that the window moves while it opens, and that a
second owner with reduced motion opens at once. The `--hypr` mode runs the
same client inside a nested Hyprland compositor. It checks the size that
the client asks for, the place and the size of a window rule of the
compositor, the size of the session across a hide and the focus return.
The nested compositor needs the GL renderer of the outer fixture, so the
mode uses it instead of the software renderer.

The modes `--links`, `--drops`, `--graphics` and `--ligatures` cover the
hyperlinks, the file drops, the Kitty images and the shaped glyphs. They
use the pointer of the fixture, a private peer client for the drag and a
private font set for the ligatures.

For a debug build, first run `nix develop -c cargo build --locked`.
Omit the arguments after the output directory to test that build.
Run `nix develop .#smoke -c python3 scripts/reference.py` to compare
shared preview code and the patched renderer with the pinned revision
in a sibling rshell clone. The optional `--rshell` argument sets the
clone directory. This comparison needs no checkout changes.

## Pins

| Component | Revision |
| --- | --- |
| Nixpkgs | `2786a2a72088ecf32aea5b3ec52099e6a7cff78f` |
| Rust | 1.99.1 |
| Zig | 0.16.0 |
| libghostty-vt | 0.1.0-unstable-2026-08-06 at `22d13172cde98a0a4dda05d3d6a3fcb0dd8ed018` |
| GPUI Kit | 0.9.0 |
| GPUI and WGPU renderer | 0.3.11 with the [projective changes](../vendor/SOURCES.md) |

The initial flake lock uses the shared Nixpkgs pin. Keep it in Git.
Get approval before updating it. Review any dependency change with the
corresponding Cargo lock diff. Nix supplies both the public Ghostty
headers and the linked library from the same derivation. Cargo uses
the locked crate set during the offline package build.

## Optional hardware check

Choose the Vulkan driver manifest and render node for the same GPU.
Set `ICD` and `RENDER_NODE` to those paths. Run the command below to
use the GPU in a headless compositor. The hardware case requires a
render node that the current user can access. The default smoke check
uses software rendering and needs no render node.

```sh
nix develop .#smoke -c env VK_DRIVER_FILES="$ICD" WLR_RENDER_DRM_DEVICE="$RENDER_NODE" python3 -u scripts/smoke.py /tmp/rterm-gpu-test env -u LD_LIBRARY_PATH nix run .# --
```

To compare the native tab and grid with explicit font families, run
the isolated alias test in the smoke shell.

```sh
package=$(nix build .# --no-link --print-out-paths)
nix develop .#smoke -c env -u LD_LIBRARY_PATH python3 -B scripts/fonts.py "$package/bin/rterm"
```

For a separate blur protocol check, set `KWIN` to the absolute path of
a KWin Wayland executable with virtual output support. Use an ICD that
supports this compositor. The script starts its own bus and compositor.

```sh
package=$(nix build .# --no-link --print-out-paths)
nix develop .#smoke -c env VK_DRIVER_FILES="$ICD" python3 -B scripts/blur.py "$package/bin/rterm" "$KWIN"
```
