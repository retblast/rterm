# Preferences

rterm stores its preferences in `config.toml`. The file lives under the
XDG config directory. The usual fallback is `$HOME/.config`.

```sh
$XDG_CONFIG_HOME/rterm/config.toml
$HOME/.config/rterm/config.toml
```

`RTERM_CONFIG` selects an explicit file path when it is set. The file may
be missing. rterm then uses the built-in defaults. The file uses schema
version 1.

```toml
version = 1
high_contrast = false
reduce_motion = false
reduce_transparency = false
error_tint = true
notify_policy = "off"
notify_threshold_seconds = 10
status_fields = ["directory", "grid", "process", "memory", "exit"]
palette = "dark"

[font]
ui = "system-ui"
grid = "monospace"
size = 15.0
ligatures = false
fallbacks = ["Noto Sans CJK SC"]

[font.features]
liga = 0
kern = 1

[history]
max_lines = 10000
max_bytes = 33554432

[keybindings]
new_tab = "ctrl-shift-t"
close_tab = "ctrl-shift-w"

[palettes.custom]
foreground = "#e4e4e0"
background = "#242424"
```

## Precedence

Launch settings and global preferences use separate chains.

A launch uses this order:

1. Explicit command-line options. `--profile`, `--target`,
   `--working-directory` and `-e` replace the matching values from the
   selected profile.
2. The selected launch profile in the `[profiles]` table. The
   `default_profile` file setting chooses a profile when `--profile` is
   absent.
3. The built-in launch defaults.

A global preference uses this order:

1. A valid environment override. `RTERM_UI_FONT`, `RTERM_FONT` and
   `RTERM_STATUS` override the matching file values.
   `RTERM_NOTIFICATIONS` and `RTERM_NOTIFICATION_THRESHOLD` override the
   notification policy and threshold. `RTERM_NOTIFY_COMMAND` chooses the
   helper program.
2. The value in the file.
3. The built-in default.

An invalid environment value keeps the file value. A launch profile can
set its own font family, font size and palette. Those profile values win
for that session. They do not rewrite the global preferences.

## Launch profiles

A launch profile can select a container or SSH target. The `target`
value uses the same syntax as `--target`.

```toml
[profiles.work]
target = "ssh:host/podman:web"
```

An explicit `--target` replaces the profile target. A remote target
rejects a host working directory and non-`PATH` environment overrides.

## Live and next-session changes

Some settings apply to the running window. Others apply to the next
session.

| Setting | Applies | Notes |
| --- | --- | --- |
| `high_contrast` | Live | The chrome changes at once. |
| `reduce_motion` | Live | The transitions become instant. |
| `reduce_transparency` | Live | The window loses its blur. |
| `error_tint` | Live | The failure wash appears or disappears. |
| `status_fields` | Live | The footer changes at once. |
| `notify_policy` | Live | The next finished command uses it. |
| `notify_threshold_seconds` | Live | The next finished command uses it. |
| `keybindings` | Live | The next key press uses it. |
| `font.size` | Live | The panes keep their zoom offset. A profile size stays unchanged. |
| `font.ui` | Next application start | The font face loads at start. |
| `font.grid` | Next application start | The font face loads at start. |
| `font.ligatures` | Next application start | The font features load at start. |
| `font.features` | Next application start | The font features load at start. |
| `font.fallbacks` | Next application start | The font faces load at start. |
| `palette` | Next session | A session keeps its colours. |
| `palettes.dark`, `palettes.light`, `palettes.custom` | Next session | A session keeps its colours. |
| `history.max_lines` | Next session | A running session keeps its history. |
| `history.max_bytes` | Next session | A running session keeps its history. |

A settings change never truncates the history of a running session. The
scrollback budgets apply to new sessions only. Set either limit to zero
to disable that history budget. The accepted line limit is 1,000,000. The
accepted byte limit is 4 GiB.

## Font features and fallbacks

The terminal font accepts OpenType features and extra families.

```toml
[font]
ligatures = false
fallbacks = ["Noto Sans CJK SC", "Noto Color Emoji"]

[font.features]
liga = 0
kern = 1
```

A feature tag is four ASCII letters or digits. The value is the feature
value, where zero turns the feature off. The values in `[font.features]`
win over `font.ligatures`.

Ligatures stay off by default. A terminal grid keeps one character in
one cell. The terminal turns `calt`, `liga`, `dlig` and `hlig` off when
`font.ligatures` is false. With `font.ligatures` set to true, the
terminal turns `calt` and `liga` on. A ligature merges the characters of
several cells into one glyph. The glyph keeps the cells of the
characters it replaces, so the text after it starts in the right cell.

The fallback families are tried after the terminal font, in order. They
are Fontconfig aliases or family names. A family that Fontconfig cannot
resolve stays as written. The text system ignores a family it cannot
load, so a typo does not stop the terminal font.

The grid always places the text on the cell grid. The cursor, the
selection and the hit test use the cells, so they stay correct with
ligatures, wide characters, emoji, combining marks and a fractional
scale.

The font features and the fallback families load at the next application
start, like the font family itself.

## Writing the file

rterm writes the file when a preference changes. The writer re-reads the
file under a lock, keeps the unknown keys, and replaces the file with an
atomic rename. A read-only file stays untouched. An invalid file keeps
the last good values and reports the error. Comments and key order do
not survive a write.

## Key bindings

The key bindings use the GPUI syntax. Modifiers and one key name follow
each other, separated by a dash. One uppercase letter adds the shift
modifier.

```toml
[keybindings]
new_tab = "ctrl-shift-t"
split_columns = "ctrl-shift-d"
```

The comparison ignores the typed character. An input method event still
matches its binding.

These keys stay with the terminal:

- `ctrl-c` reaches the foreground command.
- An unmodified printable key types into the terminal.
- An unmodified editing or navigation key, such as Tab or an arrow key,
  stays with the terminal.

Two actions cannot share one binding. The settings file rejects a
conflict and keeps the last good values. The Preferences panel lists
every action. Select one, press the new key combination, and wait for
the write to finish. A rejected binding leaves the old value in place.
After a successful edit, the old binding and its compatibility aliases
stop matching. The Reset shortcuts entry restores every default and
compatibility alias.

## Palettes

The palette setting selects one of the named palettes.

- `dark` uses `[palettes.dark]`.
- `light` uses `[palettes.light]`.
- `custom` uses `[palettes.custom]`.

A palette holds the foreground, the background, the cursor and the 16
ANSI colours. The colours above the 16 ANSI entries keep the standard
xterm cube and grey ramp. Edit the colour values in the file to define a
custom palette. Select the active palette in the Preferences panel. A
running session keeps its colours. New sessions use the selected
palette.
