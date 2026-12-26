#!/usr/bin/env python3
"""Run the Wayland acceptance checks in a disposable session."""

import argparse
import base64
import json
import os
import shutil
import signal
import socket
import statistics
import struct
import subprocess as sp
import sys
import tempfile
import time
import tomllib
from pathlib import Path

# The root of the checkout. The nested compositor uses the helpers that
# live next to the smoke suite.
ROOT = Path(__file__).resolve().parents[1]

# The 1360 × 928 fixture uses a 9 × 21 cell and a 5 px glass border.
GUTTER, HEADER, STATUS = 5, 40, 40
GRID_X, GRID_Y = GUTTER + 10, HEADER + 8

# The ligature check runs the fixture twice. The first run turns the
# feature on, the second run turns it off.
LIGATURE_RUNS = []
LIGATURE_FEATURE = True

# All input goes to this isolated Bash session. A marker requires the shell
# to receive and execute the command. A screen capture alone cannot prove it.
BASHRC = r"""
export PATH=$SMOKE_PATH
PS1='\w $ '
ready() { pwd > "$HOME/ready"; }
completionprobe() { echo "$$" > "$HOME/completed"; }
keyprobe() {
    local saved
    saved=$(stty -g)
    stty raw -echo
    printf '\e[?1049h'
    touch "$HOME/key-start"
    timeout 3 cat > "$HOME/key-bytes"
    printf '\e[?1049l'
    stty "$saved"
    touch "$HOME/key-end"
}
dimensions() { stty size >> "$HOME/sizes"; }
edit() { vim -Nu NONE -i NONE -n sample; }
monitor() { htop --readonly --no-meters -p 9999999 && touch "$HOME/htop-ok"; }
cancel() { touch "$HOME/start"; sleep 60; }
hold() { bash --noprofile --norc -c 'echo $$ > "$HOME/held-job"; exec sleep 90'; }
flood() { bash --noprofile --norc -c 'echo $$ > "$HOME/writer"; exec yes streaming'; }
afterload() { touch "$HOME/afterload"; }
resumed() { touch "$HOME/resumed"; }
peer() { echo "$$" > "$HOME/peer"; }
closing() { echo "$$" > "$HOME/closing"; }
original() { echo "$$" > "$HOME/original"; }
cliptext() { printf '\e[2J\e[Hcopied\n'; }
copied() { touch "$HOME/pasted"; }
paint() { printf '\e[2J\e[H\e[48;2;248;42;10m%60s\e[0m\n' ' '; }
bands() {
    local i colour
    printf '\e[2J\e[H'
    for i in {1..19}; do
        if ((i<=9)); then colour='255;0;0'; else colour='0;255;255'; fi
        printf '\e[%d;1H\e[48;2;%sm\e[2K\e[0m' "$i" "$colour"
    done
    printf '\e[21;1H'
}
resetgrid() { printf '\e[2J\e[H'; }
load() {
    echo "$EPOCHREALTIME" > "$HOME/start-time"
    seq 1 100000
    echo "$EPOCHREALTIME" > "$HOME/load"
}
frames() {
    sleep .5
    for i in {1..30}; do
        printf '\e[H\e[48;2;%d;112;89m%40s\e[0m\n' "$i" ' '
        sleep .05
    done
    touch "$HOME/finished"
}
echo "$$" >> "$HOME/pids"
"""


def wait_for(test, description, timeout=6):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        value = test()
        if value:
            return value
        time.sleep(0.04)
    raise RuntimeError("Timed out waiting for " + description)


def run(*args, **opts):
    return sp.check_output(args, timeout=10, **opts)


def sway(*command):
    result = json.loads(run("swaymsg", "-r", *command))
    if "-t" not in command and not all(r["success"] for r in result):
        raise RuntimeError(result)
    return result


def capture(name, delay=0.4):
    time.sleep(delay)
    run("grim", str(output / (name + ".png")))
    print(name, flush=True)


def key(*args):
    run("wtype", "-s", "350", *args, "-s", "100")


def enter(command):
    key("-d", "14", command, "-k", "Return")


def shortcut(letter):
    key("-M", "ctrl", "-M", "shift", "-k", letter)


def compositor(home):
    config = home / "sway.conf"
    config.write_text("""xwayland disable
default_border none
output HEADLESS-1 mode 1360x928 scale 1
seat seat0 fallback true
for_window [app_id="rterm-preferences"] floating enable, move position center, resize set 480 620
""")
    log = output / "sway.log"
    with log.open("wb") as file:
        server = sp.Popen(["sway", "-c", config], stdout=file, stderr=file)
    return server


class Pointer:
    """Keep a virtual pointer on the private seat for the whole test.

    The headless compositor has no mouse. Sway cursor commands alone do
    not advertise a pointer to clients. Use the wlroots virtual pointer
    protocol (version 1), with one display, one registry and no file descriptors.
    """

    def __init__(self, runtime):
        self.connection = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.connection.settimeout(5)
        self.connection.connect(str(runtime / os.environ["WAYLAND_DISPLAY"]))
        self.request(1, 1, 2)  # wl_display.get_registry
        self.request(1, 0, 3)  # wl_display.sync
        interface = b"zwlr_virtual_pointer_manager_v1\0"
        with self.connection.makefile("rb") as stream:
            while True:
                obj, header = struct.unpack("II", stream.read(8))
                payload = stream.read((header >> 16) - 8)
                if obj == 3:
                    raise RuntimeError("No virtual pointer manager")
                if obj == 2 and payload[8:].startswith(interface):
                    # wl_registry.bind takes the global name, a padded string,
                    # the requested interface version and the new object id.
                    size = (len(interface) + 3) // 4
                    name = struct.unpack_from("I", payload)[0]
                    words = struct.unpack(f"{size}I", interface.ljust(size * 4, b"\0"))
                    self.request(2, 0, name, len(interface), *words, 1, 4)
                    self.request(4, 0, 0, 5)  # create_virtual_pointer
                    break

    def request(self, obj, opcode, *args):
        size = 2 + len(args)
        self.connection.sendall(
            struct.pack(f"{size}I", obj, (size * 4 << 16) | opcode, *args)
        )

    def event(self, opcode, *args):
        self.request(5, opcode, int(time.monotonic() * 1000) & 0xFFFFFFFF, *args)
        self.request(5, 4)  # frame
        time.sleep(0.08)

    def move(self, x, y):
        self.event(1, x, y, 1360, 928)

    def button(self, pressed):
        self.event(2, 0x110, int(pressed))  # Linux BTN_LEFT


def check_monitor(home):
    # The PID exceeds Linux's maximum. Keep all host process names, users
    # and resource readings out of the capture while exercising real curses.
    enter("monitor")
    capture("htop", 0.8)
    grid = run("grim", "-g", "40,50 1280x850", "-t", "ppm", "-").split(b"\n", 3)[3]
    key("-k", "F10")
    wait_for((home / "htop-ok").is_file, "htop exit")
    # Check broad bands of green and cyan. The default ANSI palette may vary.
    for band, channel in (("green header", 2), ("cyan function bar", 0)):
        strip = grid[: 70 * 1280 * 3] if channel == 2 else grid[-70 * 1280 * 3 :]
        count = sum(
            strip[i + 1] - strip[i + channel] > 35 for i in range(0, len(strip), 3)
        )
        assert count > 3000, f"Missing htop {band} ({count} coloured pixels)"


def check_status(home):
    def ink(x):
        y = 928 - STATUS // 2 - 9
        strip = run("grim", "-g", f"{x},{y} 360x18", "-t", "ppm", "-")
        return sum(v < 150 for v in strip.split(b"\n", 3)[3][::3])

    assert ink(10) > 60, "Missing working directory"
    before = ink(990)
    key("-k", "F10", "-k", "End", "-k", "Return")
    # Preferences opens as its own window. Wait until it is mapped before
    # sending keys to the new focus target.
    def preferences_visible():
        pixel = run("grim", "-g", "446,300 1x1", "-t", "ppm", "-")
        return min(pixel.split(b"\n", 3)[3]) > 150

    wait_for(preferences_visible, "mapped preferences")
    # The Preferences panel lists the palettes, the chrome options, the
    # notification policy and then the status fields. The memory field
    # sits below those rows.
    key("-k", "Home", *(["-k", "Down"] * 15), "-k", "Return")
    wait_for(lambda: 50 < ink(990) < before - 40, "hidden process memory")
    capture("preferences")
    reduced = ink(990)
    assert 50 < reduced < before - 40, "Process memory toggle did not shrink the status"
    key("-k", "Return", "-k", "Escape")
    wait_for(lambda: ink(990) > reduced + 40, "restored process memory")

    # Edit one shortcut through the native preferences panel. A conflict
    # must leave the old value in place. A valid edit must reach the file
    # and the running key router.
    config = home / ".config" / "rterm" / "config.toml"

    def config_text():
        return config.read_text() if config.exists() else ""

    def live_shells():
        path = home / "pids"
        if not path.exists():
            return 0
        pids = [line.strip() for line in path.read_text().splitlines()]
        return sum(Path("/proc", pid).exists() for pid in pids if pid.isdigit())

    def open_preferences():
        key("-k", "F10", "-k", "End", "-k", "Return")
        wait_for(preferences_visible, "mapped preferences")

    open_preferences()
    key("-k", "Home", *(["-k", "Down"] * 22), "-k", "Return")
    time.sleep(0.25)
    key("-M", "ctrl", "-M", "shift", "-k", "n")
    time.sleep(0.6)
    assert "new_tab =" not in config_text(), "conflicting shortcut was stored"
    key("-M", "ctrl", "-M", "alt", "-k", "n")
    wait_for(
        lambda: 'new_tab = "ctrl-alt-n"' in config_text(),
        "edited shortcut",
    )
    time.sleep(0.25)
    key("-k", "Escape")
    key("-M", "ctrl", "-M", "alt", "-k", "n")
    wait_for(lambda: live_shells() == 2, "edited shortcut opened a tab")
    shortcut("w")
    wait_for(lambda: live_shells() == 1, "edited shortcut tab closed")
    open_preferences()
    key("-k", "Home", *(["-k", "Down"] * 38), "-k", "Return")
    wait_for(lambda: "new_tab =" not in config_text(), "reset shortcut")
    time.sleep(0.25)
    key("-k", "Escape")
    shortcut("t")
    wait_for(lambda: live_shells() == 2, "reset shortcut opened a tab")
    shortcut("w")
    wait_for(lambda: live_shells() == 1, "reset shortcut tab closed")
    capture("shortcut-edit")


def profile_session(home, _pid, _pointer):
    """Check profile arguments and live directory inheritance across sessions."""
    def records(count):
        path = home / "launches"
        def complete():
            lines = path.read_text().splitlines() if path.exists() else []
            return lines if len(lines) >= count else None

        lines = wait_for(complete, f"{count} profile launches", 15)
        assert len(lines) == count
        assert len({line.split("|")[0] for line in lines}) == count
        for i, line in enumerate(lines):
            cwd = home / "work" if i == 0 else home / "live directory"
            assert line.split("|")[1:] == [
                str(cwd), "profile value", "3", "", "-x", "two words"
            ], line
        # The PTY worker samples /proc periodically while the child is idle.
        time.sleep(1)

    records(1)
    shortcut("t")
    records(2)
    shortcut("d")
    records(3)
    capture("profile-split")
    shortcut("n")
    records(4)
    capture("profile-window")


def prepare_target_tools(home):
    """Install a fake Podman client for the text-only target smoke test."""
    tools = home / "bin"
    tools.mkdir(mode=0o700)
    podman = tools / "podman"
    podman.write_text(
        """#!/bin/sh
kind=$1
{
    printf '%s' "$kind"
    shift
    for arg in "$@"; do printf '\\t%s' "$arg"; done
    printf '\\n'
} >> "$HOME/target-calls"
case "$kind" in
    ps)
        printf 'fake-container\\n'
        ;;
    exec)
        if [ "$1" = "-i" ]; then
            shift 4
        else
            shift 2
        fi
        exec "$@"
        ;;
    *)
        exit 64
        ;;
esac
"""
    )
    podman.chmod(0o700)
    return tools


def target_session(home, _pid, _pointer):
    """Check explicit target selection and target inheritance with fake tools."""
    calls = home / "target-calls"

    def parsed_calls():
        if not calls.exists():
            return []
        return [line.split("\t") for line in calls.read_text().splitlines()]

    def interactive_calls():
        return [
            args
            for args in parsed_calls()
            if args[:5] == ["exec", "-i", "-t", "fake-container", "--"]
        ]

    def press(name):
        key("-k", name)
        time.sleep(0.25)

    wait_for(
        lambda: any(args[:1] == ["ps"] for args in parsed_calls()),
        "container discovery",
    )
    press("F10")
    time.sleep(0.4)
    press("Home")
    press("Down")
    press("Down")
    press("Down")
    press("Return")
    press("Home")
    press("Down")
    press("Return")
    first = wait_for(
        lambda: interactive_calls()[:1] or None,
        "explicit container target",
        15,
    )[0]
    shortcut("t")
    second = wait_for(
        lambda: interactive_calls()[1:2] or None,
        "inherited container target",
        15,
    )[0]
    assert first[5:] == second[5:], (first, second)
    assert first[5] == str(home / "shell"), first


def workspace_session(home, _pid, pointer):
    """Check nested splits, focus movement, zoom and busy close with text only."""

    def shells(count):
        path = home / "pids"
        return wait_for(
            lambda: (
                [int(pid) for pid in path.read_text().splitlines()]
                if path.exists() and len(path.read_text().splitlines()) >= count
                else None
            ),
            f"{count} shell sessions",
        )

    def focus_pid(name):
        marker = home / name
        marker.unlink(missing_ok=True)
        enter(f'echo $$ > "$HOME/{name}"')
        wait_for(
            lambda: marker.exists() and marker.stat().st_size,
            f"focus marker {name}",
        )
        return int(marker.read_text())

    def directional(name):
        key("-M", "ctrl", "-M", "shift", "-k", name)

    def size(name):
        marker = home / name
        marker.unlink(missing_ok=True)
        enter(f'stty size > "$HOME/{name}"')
        wait_for(lambda: marker.exists() and marker.stat().st_size, f"size {name}")
        rows, columns = map(int, marker.read_text().split())
        return rows, columns

    pids = shells(1)
    assert focus_pid("focus-initial") == pids[0]

    shortcut("d")
    pids = shells(2)
    assert focus_pid("focus-split") == pids[1]
    directional("Left")
    assert focus_pid("focus-left") == pids[0]
    directional("Right")
    assert focus_pid("focus-right") == pids[1]

    shortcut("e")
    pids = shells(3)
    assert focus_pid("focus-nested") == pids[2]
    directional("Up")
    assert focus_pid("focus-up") == pids[1]
    directional("Left")
    assert focus_pid("focus-across") == pids[0]
    directional("Right")
    assert focus_pid("focus-down-right") == pids[1]
    directional("Down")
    assert focus_pid("focus-down") == pids[2]

    before = size("size-before-zoom")
    shortcut("z")
    time.sleep(0.6)
    zoomed = size("size-zoomed")
    assert zoomed[1] > before[1], (before, zoomed)
    shortcut("z")
    time.sleep(0.6)
    restored = size("size-restored")
    assert restored == before, (before, restored)
    assert focus_pid("focus-after-zoom") == pids[2]

    enter("hold")
    wait_for(lambda: (home / "held-job").is_file(), "busy nested pane")
    shortcut("w")
    time.sleep(0.3)
    assert Path(f"/proc/{pids[2]}").exists(), "Busy pane closed without confirmation"
    key("-k", "Escape")
    time.sleep(0.2)
    assert Path(f"/proc/{pids[2]}").exists(), "Cancelled close ended the pane"

    shortcut("w")
    time.sleep(0.2)
    key("-k", "Down", "-k", "Return")
    wait_for(lambda: not Path(f"/proc/{pids[2]}").exists(), "confirmed pane close")
    assert all(Path(f"/proc/{pid}").exists() for pid in pids[:2])

    directional("Right")
    assert focus_pid("focus-grouped") == pids[1]
    shortcut("t")
    pids = shells(4)
    assert focus_pid("focus-new-tab") == pids[3]
    key("-M", "ctrl", "-k", "Tab")
    assert focus_pid("focus-restored-group") == pids[1]

    # Meniscus owns the grouped strip and its Alt reveal width, so measure
    # the expanded active group edge instead of hard-coding a close-chip x.
    def group_end():
        row = run("grim", "-g", "0,10 700x1", "-t", "ppm", "-").split(b"\n", 3)[3]
        spans = []
        start = None
        gap = 0
        for x in range(700):
            dark = max(row[x * 3 : x * 3 + 3]) < 130
            if dark:
                if start is None:
                    start = x
                gap = 0
            elif start is not None:
                gap += 1
                if gap > 4:
                    spans.append((start, x - gap))
                    start = None
                    gap = 0
        if start is not None:
            spans.append((start, 699))
        return max(spans, key=lambda span: span[1] - span[0])[1]

    pointer.move(100, 24)
    time.sleep(0.2)
    with sp.Popen(
        ["wtype", "-s", "350", "-M", "alt", "-s", "2500", "-m", "alt"]
    ) as keyboard:
        time.sleep(0.4)
        rest = group_end()
        wait_for(lambda: group_end() > rest + 5, "Alt group reveal", 2.0)
        end = group_end()
        pointer.move(end - 15, 24)
        time.sleep(0.25)
        pointer.button(True)
        pointer.button(False)
        assert keyboard.wait(timeout=4) == 0
    wait_for(
        lambda: not Path(f"/proc/{pids[0]}").exists()
        and not Path(f"/proc/{pids[1]}").exists(),
        "Alt group close",
    )
    assert Path(f"/proc/{pids[3]}").exists()

    print("Nested split focus, zoom, busy close and group close passed")


def split_button_session(home, _pid, pointer):
    """Check tab pressure, the split button, Alt arm and git branch footer."""

    def pixels(region):
        return run("grim", "-g", region, "-t", "ppm", "-").split(b"\n", 3)[3]

    def shells(count):
        path = home / "pids"
        return wait_for(
            lambda: (
                [int(pid) for pid in path.read_text().splitlines()]
                if path.exists() and len(path.read_text().splitlines()) >= count
                else None
            ),
            f"{count} shell sessions",
        )

    def size(name):
        marker = home / name
        marker.unlink(missing_ok=True)
        enter(f'stty size > "$HOME/{name}"')
        wait_for(lambda: marker.exists() and marker.stat().st_size, f"size {name}")
        rows, columns = map(int, marker.read_text().split())
        return rows, columns

    def click_split():
        # The split button is the 30 px control between the flexible
        # tab area and the 5 px gap before the menu button.
        pointer.move(1305, 20)
        time.sleep(0.2)
        pointer.button(True)
        time.sleep(0.1)
        pointer.button(False)
        time.sleep(0.45)

    def clusters():
        # Dark text groups in the left part of the status strip.
        x0, y, width = 6, 928 - STATUS // 2 - 9, 520
        strip = run("grim", "-g", f"{x0},{y} {width}x18", "-t", "ppm", "-")
        data = strip.split(b"\n", 3)[3]
        spans = []
        start = None
        blank = 0
        for x in range(width):
            ink = sum(data[(row * width + x) * 3] < 150 for row in range(18)) >= 2
            if ink:
                if start is None:
                    start = x
                blank = 0
            elif start is not None:
                blank += 1
                # Keep the raised icon and its label in one Widget. Only
                # the 14 px minimum gap between controls starts a new span.
                if blank >= 14:
                    spans.append((x0 + start, x0 + x - blank + 1))
                    start = None
                    blank = 0
        if start is not None:
            spans.append((x0 + start, x0 + width))
        return spans

    def first_width():
        spans = clusters()
        return spans[0][1] - spans[0][0] if spans else 0

    def tab_face():
        # A deliberate tab press tilts the whole folder. Measure its left
        # edge far from the rounded ends and the terminal prompt.
        red = pixels("0,16 72x840")[::3]

        def edge(y):
            start = (y - 16) * 72
            return next(x for x in range(32) if red[start + x] < 120)

        label = bytes(
            red[y * 72 + x] > 128 for y in range(20) for x in range(16, 70)
        )
        return (edge(90), edge(850)), label

    time.sleep(0.8)
    pointer.move(130, 160)
    stationary, _ = tab_face()
    pointer.button(True)
    try:
        capture("grid-held")
        assert tab_face()[0] == stationary, "Grid press moved the folder"
    finally:
        pointer.button(False)
    wait_for(lambda: first_width() > 0, "footer text")
    time.sleep(0.3)
    plain = clusters()
    # Outside a repository the context chip is the first text group.
    assert 0 < first_width() < 70, plain
    assert len(plain) >= 2, plain

    for side, y, direction in (("top", 12, -1), ("bottom", 34, 1)):
        pointer.move(40, y)
        capture(f"tab-{side}-hover")
        rest, label = tab_face()
        pointer.button(True)
        try:
            capture(f"tab-{side}-held")
            tilt, pressed = tab_face()
            delta = (tilt[1] - rest[1]) - (tilt[0] - rest[0])
            assert delta * direction > 0, (side, rest, tilt)
            assert pressed != label, "Tab label stayed fixed during pressure"
        finally:
            pointer.button(False)
        wait_for(lambda: tab_face() == (rest, label), "tab pressure release")

    repo = home / "work" / "repo"
    (repo / ".git").mkdir(parents=True)
    (repo / ".git" / "HEAD").write_text("ref: refs/heads/feature/ux-check\n")
    enter('cd "$HOME/work/repo"')

    def branch_loaded(measured):
        # The git chip is the second measured group: the context chip is
        # unchanged, the layout differs from the plain one, the second
        # group is wide, and the next group starts at least 14 px later.
        if len(measured) < 3 or len(plain) < 2:
            return False
        if measured[0] != plain[0]:
            return False
        if measured == plain:
            return False
        if measured[1] == plain[1]:
            return False
        if measured[1][1] - measured[1][0] <= 40:
            return False
        if measured[2][0] - measured[1][1] < 14:
            return False
        return True

    wait_for(lambda: branch_loaded(clusters()), "git branch in the footer")
    branch = clusters()
    assert branch[0] == plain[0], (branch, plain)
    assert branch[1][0] - branch[0][1] >= 14, branch
    assert branch[1][1] - branch[1][0] > 40, branch
    assert branch[2][0] - branch[1][1] >= 14, branch

    enter('cd "$HOME/work"')
    wait_for(lambda: clusters() == plain, "git branch cleared")
    back = clusters()
    assert back[0] == plain[0], (back, plain)
    assert back[1][0] == plain[1][0], (back, plain)

    # Native Git popover coverage: a private real repository behind the
    # fixture. Skipped when the smoke path has no git executable. The
    # repo is created on feature/ux-check with an empty commit (local
    # author flags, hooks disabled) and one second local branch.
    # Nothing here runs git switch or changes the current branch.
    if shutil.which("git"):
        real_repo = home / "work" / "realrepo"
        real_repo.mkdir(parents=True)
        sp.run(["git", "init", "-b", "feature/ux-check", str(real_repo)], check=True)
        sp.run(
            [
                "git", "-C", str(real_repo),
                "-c", "user.name=Smoke",
                "-c", "user.email=smoke@local",
                "-c", "core.hooksPath=/dev/null",
                "commit", "--allow-empty", "-m", "init",
            ],
            check=True,
        )
        sp.run(["git", "-C", str(real_repo), "branch", "feature/other"], check=True)
        enter('cd "$HOME/work/realrepo"')
        wait_for(lambda: branch_loaded(clusters()), "native git branch in footer")
        real = clusters()
        assert real[0] == plain[0], (real, plain)
        assert real[1][0] - real[0][1] >= 14, real
        assert real[1][1] - real[1][0] > 40, real
        assert real[2][0] - real[1][1] >= 14, real
        pointer.move((real[1][0] + real[1][1]) // 2, 908)
        pointer.button(True)
        pointer.button(False)
        wait_for(
            lambda: min(pixels("350,850 1x1")) > 125,
            "branch popover visible",
        )
        assert max(pixels("1060,850 1x1")) < 90, "Branch popover covered the right side"
        capture("branch-panel")
        key("-k", "Escape")
        wait_for(
            lambda: max(pixels("350,850 1x1")) < 90,
            "branch popover closed",
        )
        # The directory button takes the branch button's place. Compare
        # its resting ink with the original footer, outside the hover light.
        pointer.move(130, 160)
        enter('cd "$HOME/work"')
        wait_for(lambda: clusters() == plain, "native git branch cleared")

    # A plain click alternates the axis. Each focused pane sees the
    # expected dimension shrink.
    shells(1)
    base = size("size-base")
    click_split()
    shells(2)
    right = size("size-right")
    assert right[0] == base[0] and right[1] < base[1] * 0.75, (base, right)

    click_split()
    shells(3)
    down = size("size-down")
    assert down[1] == right[1] and down[0] < right[0] * 0.75, (right, down)

    # Hovering the button with Alt held arms the opposite axis and
    # leaves the pending axis alone. The next plain click splits
    # horizontally. Alt stays held through the click, then releases
    # before any text is typed.
    with sp.Popen(["wtype", "-s", "350", "-M", "alt", "-s", "1100", "-m", "alt"]):
        time.sleep(0.5)
        click_split()
        time.sleep(1.0)
    shells(4)
    armed = size("size-armed")
    assert armed[1] == down[1] and armed[0] < down[0] * 0.75, (down, armed)
    time.sleep(0.9)

    click_split()
    if os.environ.get("RTERM_MAX_PANES", "4") == "4":
        # The pane-limit toast sits above the footer. Probe the empty
        # lower padding so text, icons and split dividers cannot mask it.
        def toast_visible():
            return pixels("650,863 60x1") == bytes.fromhex("f6f8fb") * 60

        wait_for(toast_visible, "pane-limit toast")
        capture("pane-limit", 0)
        wait_for(lambda: not toast_visible(), "pane-limit toast expiry")
        assert len(shells(4)) == 4, "Pane limit did not prevent a split"
        print("Split button toggle, Alt arm, pane limit and git footer passed")
        return
    shells(5)
    toggled = size("size-toggled")
    assert toggled[0] == armed[0] and toggled[1] < armed[1] * 0.75, (armed, toggled)

    print("Split button toggle, Alt arm and git footer passed")


def launch_error_session(home, pid, _pointer):
    """Check that a launch error keeps its pane and window open."""
    time.sleep(1.5)
    assert Path(f"/proc/{pid}").exists(), "The client exited after a launch error"

    def find(nodes):
        for node in nodes:
            if node.get("type") == "con" and node.get("pid") == pid:
                return True
            if find(node.get("nodes", [])):
                return True
        return False

    assert find(sway("-t", "get_tree").get("nodes", [])), "The window closed"
    # The footer shows the start error instead of a directory.
    y = 928 - STATUS // 2 - 9
    strip = run("grim", "-g", f"6,{y} 600x18", "-t", "ppm", "-")
    data = strip.split(b"\n", 3)[3]
    ink = sum(1 for i in range(0, len(data), 3) if data[i] < 150)
    assert ink > 100, f"Missing launch error text ({ink} ink pixels)"
    capture("launch-error")
    print("Launch error kept the pane and window open")


def transfer_session(home, _pid, pointer):
    """Move live groups between windows without replacing their sessions."""

    def shells(count):
        path = home / "pids"
        return wait_for(
            lambda: (
                [int(pid) for pid in path.read_text().splitlines()]
                if path.exists() and len(path.read_text().splitlines()) >= count
                else None
            ),
            f"{count} shell sessions",
        )

    def press(name):
        key("-k", name)
        time.sleep(0.35)

    def open_overview():
        press("F10")
        time.sleep(0.5)
        press("Home")
        press("Down")
        press("Down")
        press("Return")

    def choose(row):
        press("Home")
        for _ in range(row):
            press("Down")
        press("Return")

    def focus_other_window():
        nodes = []

        def visit(node):
            if (
                node.get("type") == "con"
                and node.get("pid")
                and (node.get("app_id") == "rterm" or node.get("name") == "rterm")
            ):
                nodes.append(node)
            for child in node.get("nodes", []):
                visit(child)

        tree = sway("-t", "get_tree")
        for node in tree.get("nodes", []):
            visit(node)
        focused = next((node for node in nodes if node.get("focused")), None)
        other = next((node for node in nodes if focused is None or node != focused), None)
        if other is None:
            raise RuntimeError("No second rterm window")
        sway(f"[con_id={other['id']}] focus")
        time.sleep(0.4)

    pids = shells(1)
    enter("seq 1 300")

    # Detach the first group. The source window closes and the destination
    # receives the same shell process.
    open_overview()
    choose(4)
    time.sleep(0.8)
    assert Path(f"/proc/{pids[0]}").exists()

    # Add a second group, then give it a nested split. Detaching this group
    # moves both panes and their split tree together.
    shortcut("t")
    shells(2)
    shortcut("d")
    pids = shells(3)
    open_overview()
    choose(9)
    time.sleep(0.8)
    assert all(Path(f"/proc/{pid}").exists() for pid in pids)

    # The newly detached window is active. Focus the older window and move
    # its group into the window that already owns the split group.
    focus_other_window()
    enter("cliptext")
    time.sleep(0.6)
    # Select the first word on the cleared first row. The selection must
    # remain attached to the pane until the group reaches another window.
    pointer.move(GRID_X + 1, GRID_Y + 10)
    pointer.button(True)
    pointer.move(GRID_X + 48, GRID_Y + 10)
    pointer.button(False)
    time.sleep(0.3)
    open_overview()
    choose(5)
    time.sleep(0.8)
    assert all(Path(f"/proc/{pid}").exists() for pid in pids)

    # The transferred pane still owns the old selection.
    shortcut("c")
    shortcut("v")
    key("-k", "Return")
    wait_for((home / "pasted").is_file, "selection after transfer")

    # Its scrollback also survives the move.
    enter("history 30 | grep -q 'seq 1 300' && echo survived > \"$HOME/scrollback\"")
    wait_for((home / "scrollback").is_file, "scrollback after transfer")

    print("Live detach, transfer, split tree, scrollback and selection passed")


def restore_session(home, pid, _pointer):
    """Restore fresh local sessions from a private versioned state file."""
    executable = Path(f"/proc/{pid}/exe").resolve()

    def shell_pids():
        path = home / "pids"
        if not path.exists():
            return []
        return [int(value) for value in path.read_text().splitlines() if value.isdigit()]

    def shells(count):
        return wait_for(
            lambda: shell_pids() if len(shell_pids()) >= count else None,
            f"{count} shell sessions",
        )

    def live_shell_pids():
        return [shell for shell in shell_pids() if Path(f"/proc/{shell}").exists()]

    def saved_state():
        path = home / "state" / "rterm" / "layout.toml"
        if not path.exists():
            return None
        try:
            state = tomllib.loads(path.read_text())
        except (OSError, tomllib.TOMLDecodeError):
            return None
        windows = state.get("windows", [])
        panes = sum(
            len(group.get("panes", []))
            for window in windows
            for group in window.get("groups", [])
        )
        if state.get("version") != 1 or len(windows) != 2 or panes != 4:
            return None
        return state

    shells(1)
    shortcut("d")
    shells(2)
    shortcut("t")
    shells(3)
    shortcut("n")
    shells(4)
    # Closing one of two windows removes only that window from the shared
    # state. A new window then receives a fresh runtime key.
    shortcut("w")
    wait_for(lambda: len(live_shell_pids()) == 3, "closed-window shell exit")
    shortcut("n")
    shells(4)
    state = wait_for(saved_state, "two-window layout state", 15)
    text = (home / "state" / "rterm" / "layout.toml").read_text()
    assert "layout-secret" not in text
    assert "replay-command" not in text
    assert all(
        pane.get("profile") == "saved"
        for window in state["windows"]
        for group in window["groups"]
        for pane in group["panes"]
    )

    # A restored shell must be fresh. It must not replay the command that
    # existed before the restart.
    enter("echo replay-command > \"$HOME/replayed\"")
    replayed = home / "replayed"
    wait_for(replayed.is_file, "command before restart")
    replayed.unlink()
    old_pids = shell_pids()

    os.kill(pid, signal.SIGKILL)
    os.waitpid(pid, 0)
    wait_for(lambda: not Path(f"/proc/{pid}").exists(), "first application exit")
    log = (output / "restored-client.log").open("wb")
    restored = sp.Popen(
        [executable, "--restore"],
        cwd=home / "work",
        env={**os.environ, "NO_COLOR": "1"},
        stdout=log,
        stderr=log,
    )
    try:
        def mapped():
            nodes = sway("-t", "get_tree").get("nodes", [])

            def visit(node):
                if node.get("pid") == restored.pid:
                    return True
                return any(visit(child) for child in node.get("nodes", []))

            return any(visit(node) for node in nodes)

        wait_for(mapped, "restored application", 30)
        new_pids = wait_for(
            lambda: shell_pids() if len(shell_pids()) >= len(old_pids) + 4 else None,
            "four restored shell sessions",
            30,
        )
        fresh = new_pids[len(old_pids) :]
        assert set(fresh).isdisjoint(old_pids), (old_pids, fresh)
        assert all(
            Path(f"/proc/{shell}/cwd").resolve() == (home / "work").resolve()
            for shell in fresh
        )
        assert not replayed.exists(), "The saved layout replayed a command"
        print("Fresh multi-window restore, profile references and local cwd passed")
    finally:
        restored.terminate()
        try:
            restored.wait(timeout=5)
        except sp.TimeoutExpired:
            restored.kill()
            restored.wait(timeout=5)
        log.close()


def quick_session(home, pid, _pointer):
    """Toggle the quick terminal and keep one session across the hide."""
    executable = Path(f"/proc/{pid}/exe").resolve()

    def windows():
        found = []

        def visit(node):
            if node.get("pid"):
                found.append(node)
            for child in node.get("nodes", []):
                visit(child)

        for node in sway("-t", "get_tree").get("nodes", []):
            visit(node)
        return found

    def mapped():
        return any(node.get("pid") == pid for node in windows())

    def window(owner):
        return next((node for node in windows() if node.get("pid") == owner), None)

    def focused():
        return next((node for node in windows() if node.get("focused")), None)

    def shells():
        path = home / "pids"
        if not path.exists():
            return []
        return [int(value) for value in path.read_text().splitlines() if value.isdigit()]

    def toggle(env=None):
        # The request reaches the running owner through its socket. The
        # process must not start a second window.
        result = sp.run(
            [executable, "--toggle"],
            cwd=home / "work",
            env=env or {**os.environ, "NO_COLOR": "1"},
            timeout=15,
            capture_output=True,
        )
        assert result.returncode == 0, (result.returncode, result.stderr.decode())

    def shell(command, marker):
        path = home / marker
        path.unlink(missing_ok=True)
        enter(command)
        return wait_for(
            lambda: path.is_file() and path.read_text().strip(), marker, 10
        ).strip()

    def screenshot():
        """The pixels of the display with the size of the image."""
        raw = run("grim", "-t", "ppm", "-")
        parts = raw.split(b"\n", 3)
        assert parts[0] == b"P6", parts[0]
        width, height = (int(value) for value in parts[1].split())
        return width, height, parts[3]

    def content_bottom(width, height, data, column):
        """The last row that holds a pixel of the window content."""
        bottom = -1
        for row in range(height):
            index = (row * width + column) * 3
            if data[index] or data[index + 1] or data[index + 2]:
                bottom = row
        return bottom

    def opening_frames(settled, limit=6.0):
        """Capture the display while the window opens."""
        frames = []
        started = time.monotonic()
        while time.monotonic() - started < limit:
            width, height, data = screenshot()
            bottom = content_bottom(width, height, data, width // 2)
            frames.append((round(time.monotonic() - started, 3), bottom))
            if bottom >= settled:
                break
        return frames

    def moving_rows(frames, settled):
        """The rows that show the window in the middle of its movement."""
        return [bottom for _, bottom in frames if 0 < bottom < settled - 20]

    wait_for(mapped, "quick terminal window", 30)
    first = wait_for(lambda: shells() or None, "quick terminal shell", 30)
    assert len(first) == 1, first
    wait_for(
        lambda: focused() is not None and focused().get("pid") == pid,
        "quick terminal focus",
        15,
    )
    # The session keeps its size across a hide. No resize signal may reach
    # the shell while the window is hidden.
    before = shell("stty size > $HOME/qbefore", "qbefore")
    enter("trap 'stty size >> $HOME/qwinch' WINCH")
    time.sleep(0.2)
    initial_rect = window(pid)["rect"]
    settled = initial_rect["y"] + initial_rect["height"] - 18
    enter("paint")
    time.sleep(0.3)

    # The second request hides the window. The process and the shell stay.
    toggle()
    wait_for(lambda: not mapped(), "hidden quick terminal window", 20)
    assert Path(f"/proc/{pid}").exists(), "The owner process ended with the window"
    assert Path(f"/proc/{first[0]}").exists(), "The shell ended with the window"
    time.sleep(0.4)
    assert not (home / "qwinch").exists(), (home / "qwinch").read_text()

    # The third request shows the window again with the same session. The
    # window slides into place while it opens.
    toggle()
    frames = opening_frames(settled)
    wait_for(mapped, "shown quick terminal window", 30)
    wait_for(
        lambda: focused() is not None and focused().get("pid") == pid,
        "quick terminal focus after show",
        15,
    )
    time.sleep(0.5)
    after = shell("stty size > $HOME/qafter", "qafter")
    assert before == after, (before, after)
    assert window(pid)["rect"] == initial_rect, (initial_rect, window(pid)["rect"])
    if (home / "qwinch").exists():
        entries = (home / "qwinch").read_text().splitlines()
        assert all(line.strip() == before for line in entries), (before, entries)
    capture("quick-shown")
    assert shells() == first, (first, shells())
    moving = moving_rows(frames, settled)
    assert moving, f"The window did not move while it opened: {frames}"
    assert frames[-1][1] >= settled, frames
    print("Opening frames", frames, flush=True)

    # The fourth request hides the window again. The session stays alive and
    # the shell gets no resize signal.
    toggle()
    wait_for(lambda: not mapped(), "hidden quick terminal window", 20)
    time.sleep(0.4)
    assert not (home / "qwinch").exists(), (home / "qwinch").read_text()
    assert shells() == first, (first, shells())

    # A second owner with reduced motion must open without the slide. It
    # runs in its own home and its own runtime directory, so it does not
    # touch the session of the first owner.
    reduced_home = home / "reduced"
    (reduced_home / "work").mkdir(parents=True)
    (reduced_home / "run").mkdir(mode=0o700)
    (reduced_home / ".config" / "rterm").mkdir(parents=True)
    (reduced_home / ".config" / "rterm" / "config.toml").write_text(
        "version = 1\nreduce_motion = true\n"
    )
    (reduced_home / ".bashrc").write_text(BASHRC)
    bash = shutil.which("bash")
    reduced_shell = reduced_home / "shell"
    reduced_shell.write_text(
        f'#!{bash}\nexec {bash} --noprofile --rcfile "$HOME/.bashrc" -i\n'
    )
    reduced_shell.chmod(0o700)
    reduced_env = {
        **os.environ,
        "HOME": str(reduced_home),
        "XDG_RUNTIME_DIR": str(reduced_home / "run"),
        "XDG_CONFIG_HOME": str(reduced_home / ".config"),
        "XDG_STATE_HOME": str(reduced_home / "state"),
        "SHELL": str(reduced_shell),
        # The private runtime directory holds the socket of the second
        # owner. The display of the fixture keeps its own path.
        "WAYLAND_DISPLAY": str(
            Path(os.environ["XDG_RUNTIME_DIR"]) / os.environ["WAYLAND_DISPLAY"]
        ),
        "NO_COLOR": "1",
    }
    reduced_log = (output / "quick-reduced.log").open("wb")
    reduced = sp.Popen(
        [str(executable), "--toggle"],
        cwd=reduced_home / "work",
        env=reduced_env,
        stdout=reduced_log,
        stderr=reduced_log,
    )
    try:
        wait_for(
            lambda: window(reduced.pid) is not None, "reduced motion window", 30
        )
        wait_for(
            lambda: focused() is not None and focused().get("pid") == reduced.pid,
            "reduced motion focus",
            15,
        )
        reduced_rect = window(reduced.pid)["rect"]
        reduced_settled = reduced_rect["y"] + reduced_rect["height"] - 18
        toggle(reduced_env)
        wait_for(
            lambda: window(reduced.pid) is None, "hidden reduced motion window", 20
        )
        time.sleep(0.4)
        toggle(reduced_env)
        reduced_frames = opening_frames(reduced_settled)
        wait_for(
            lambda: window(reduced.pid) is not None, "shown reduced motion window", 30
        )
        assert not moving_rows(reduced_frames, reduced_settled), reduced_frames
        assert reduced_frames[-1][1] >= reduced_settled, reduced_frames
        print("Reduced motion frames", reduced_frames, flush=True)
    finally:
        reduced.terminate()
        try:
            reduced.wait(timeout=5)
        except sp.TimeoutExpired:
            reduced.kill()
            reduced.wait(timeout=5)
        reduced_log.close()

    # The quick terminal comes back for the focus checks below.
    toggle()
    wait_for(mapped, "shown quick terminal window", 30)
    wait_for(
        lambda: focused() is not None and focused().get("pid") == pid,
        "quick terminal focus",
        15,
    )

    # A second window holds the focus. The compositor returns the focus
    # to it when the quick terminal hides.
    focus_home = home / "focus"
    (focus_home / "work").mkdir(parents=True)
    holder = focus_home / "shell"
    holder.write_text(f"#!{shutil.which('bash')}\nexec sleep 60\n")
    holder.chmod(0o700)
    log = (output / "quick-focus.log").open("wb")
    other = sp.Popen(
        [str(executable), str(focus_home / "work")],
        cwd=focus_home / "work",
        env={
            **os.environ,
            "NO_COLOR": "1",
            "HOME": str(focus_home),
            "XDG_CONFIG_HOME": str(focus_home / ".config"),
            "XDG_STATE_HOME": str(focus_home / "state"),
            "SHELL": str(holder),
        },
        stdout=log,
        stderr=log,
    )
    try:

        def other_mapped():
            return window(other.pid) is not None

        wait_for(other_mapped, "second window", 20)
        wait_for(
            lambda: focused() is not None and focused().get("pid") == other.pid,
            "second window focus",
            15,
        )
        toggle()
        wait_for(lambda: not mapped(), "hidden quick terminal window", 20)
        wait_for(
            lambda: focused() is not None and focused().get("pid") == other.pid,
            "focus return to the second window",
            15,
        )
        assert Path(f"/proc/{pid}").exists(), "The owner process ended with the window"
        assert shells() == first, (first, shells())
        # A fifth request shows it again and a sixth hides it. The focus
        # returns to the second window each time.
        toggle()
        wait_for(mapped, "shown quick terminal window", 30)
        wait_for(
            lambda: focused() is not None and focused().get("pid") == pid,
            "quick terminal focus",
            15,
        )
        toggle()
        wait_for(lambda: not mapped(), "hidden quick terminal window", 20)
        wait_for(
            lambda: focused() is not None and focused().get("pid") == other.pid,
            "focus return to the second window",
            15,
        )
        assert shells() == first, (first, shells())
    finally:
        other.terminate()
        try:
            other.wait(timeout=5)
        except sp.TimeoutExpired:
            other.kill()
            other.wait(timeout=5)
        log.close()
    print("Quick terminal toggle, hidden session and single owner passed")


def hypr_config(rules):
    """The Hyprland configuration of the nested compositor."""
    return "\n".join(
        [
            'hl.monitor({output="",mode="1360x928@60",position="auto-right",scale="1"})',
            """hl.config({
 xwayland={enabled=false},
 animations={enabled=false},
 general={gaps_in=0,gaps_out=0,border_size=0},
 decoration={blur={enabled=false},rounding=0,shadow={enabled=false}},
 misc={disable_hyprland_logo=true,disable_splash_rendering=true,disable_watchdog_warning=true,disable_hyprland_guiutils_check=true,disable_xdg_env_checks=true},
 ecosystem={no_update_news=true,no_donation_nag=true},
})""",
            *rules,
            "",
        ]
    )


def hypr_start(root, rules):
    """Start a nested Hyprland and return the environment of its clients."""
    # The socket of the compositor lives below its runtime directory. The
    # path has to stay short, so the runtime directory has its own short
    # name in the temporary directory.
    run_dir = Path(tempfile.mkdtemp(prefix="rh", dir="/tmp"))
    run_dir.chmod(0o700)
    home = root / "home"
    for name in (".config", ".cache", ".local/share", ".local/state"):
        (home / name).mkdir(parents=True, exist_ok=True)
    # The nested compositor runs inside the outer fixture. Its own socket
    # lives in a private runtime directory.
    outer = Path(os.environ["XDG_RUNTIME_DIR"]) / os.environ["WAYLAND_DISPLAY"]
    (run_dir / "outer-wl").symlink_to(outer)
    config = root / "hyprland.lua"
    config.write_text(hypr_config(rules))
    env = {
        **os.environ,
        "HOME": str(home),
        "XDG_RUNTIME_DIR": str(run_dir),
        "XDG_CONFIG_HOME": str(home / ".config"),
        "XDG_CACHE_HOME": str(home / ".cache"),
        "XDG_DATA_HOME": str(home / ".local/share"),
        "XDG_STATE_HOME": str(home / ".local/state"),
        "LIBSEAT_BACKEND": "disabled",
        "HYPRLAND_NO_SD_VARS": "1",
        "HYPRLAND_NO_SD_NOTIFY": "1",
        "HYPRLAND_NO_RT": "1",
        "XDG_CURRENT_DESKTOP": "Hyprland",
        "WAYLAND_DISPLAY": "outer-wl",
    }
    env.pop("HYPRLAND_INSTANCE_SIGNATURE", None)
    env.pop("SWAYSOCK", None)
    log = (root / "hyprland.log").open("wb")
    # The version clamp keeps the nested compositor inside the protocol
    # versions of the outer fixture.
    server = sp.Popen(
        [
            sys.executable,
            str(ROOT / "scripts" / "wayland_bind_clamp.py"),
            "--",
            "Hyprland",
            "--config",
            str(config),
        ],
        env=env,
        stdout=log,
        stderr=log,
        start_new_session=True,
    )
    try:
        signature = None
        end = time.monotonic() + 30
        while time.monotonic() < end:
            if server.poll() is not None:
                log.flush()
                tail = (root / "hyprland.log").read_text(errors="replace")[-800:]
                raise RuntimeError(f"The nested Hyprland ended. {tail}")
            for path in (run_dir / "hypr").glob("*"):
                if (path / ".socket.sock").exists():
                    signature = path.name
                    break
            if signature:
                break
            time.sleep(0.1)
        if not signature:
            log.flush()
            tail = (root / "hyprland.log").read_text(errors="replace")[-800:]
            raise RuntimeError(f"The nested Hyprland did not start. {tail}")
        control = {**env, "HYPRLAND_INSTANCE_SIGNATURE": signature}
        instance = next(
            item
            for item in json.loads(run("hyprctl", "-j", "instances", env=control))
            if item["instance"] == signature
        )
        client = {**control, "WAYLAND_DISPLAY": instance["wl_socket"]}
    except Exception:
        # The compositor never started. Stop it and remove its runtime
        # directory, so a failed run leaves nothing behind.
        try:
            os.killpg(server.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        try:
            server.wait(timeout=5)
        except sp.TimeoutExpired:
            os.killpg(server.pid, signal.SIGKILL)
            server.wait(timeout=5)
        log.close()
        shutil.rmtree(run_dir, ignore_errors=True)
        raise
    return server, log, client, run_dir


def hypr_shell_home(root, name):
    """A home directory with the shell of the fixture."""
    home = root / name
    for part in (".config", ".cache", ".local/share", ".local/state", "work"):
        (home / part).mkdir(parents=True, exist_ok=True)
    (home / ".bashrc").write_text(BASHRC)
    bash = shutil.which("bash")
    shell = home / "shell"
    shell.write_text(
        f'#!{bash}\nexec {bash} --noprofile --rcfile "$HOME/.bashrc" -i\n'
    )
    shell.chmod(0o700)
    return home, shell


def hypr_phase(root, rules, executable, label, focus_return=False):
    """Run the quick terminal inside a nested Hyprland compositor."""
    server, log, compositor, run_dir = hypr_start(root, rules)
    client = None
    other = None
    try:
        errors = run("hyprctl", "configerrors", env=compositor).decode().strip()
        assert not errors, errors
        monitors = json.loads(run("hyprctl", "-j", "monitors", env=compositor))
        assert len(monitors) == 1, monitors
        monitor = monitors[0]
        width, height = monitor["width"], monitor["height"]
        home, shell = hypr_shell_home(root, "client")
        env = {
            **compositor,
            "HOME": str(home),
            "XDG_CONFIG_HOME": str(home / ".config"),
            "XDG_CACHE_HOME": str(home / ".cache"),
            "XDG_DATA_HOME": str(home / ".local/share"),
            "XDG_STATE_HOME": str(home / ".local/state"),
            "SHELL": str(shell),
            "SMOKE_PATH": os.environ["PATH"],
            "NO_COLOR": "1",
        }
        client = sp.Popen(
            [str(executable), "--toggle"],
            cwd=home / "work",
            env=env,
            stdout=log,
            stderr=log,
        )

        def clients():
            return json.loads(run("hyprctl", "-j", "clients", env=compositor))

        def quick():
            return next(
                (item for item in clients() if item.get("pid") == client.pid), None
            )

        def active():
            return json.loads(run("hyprctl", "-j", "activewindow", env=compositor))

        def request():
            result = sp.run(
                [str(executable), "--toggle"],
                cwd=home / "work",
                env=env,
                timeout=15,
                capture_output=True,
            )
            assert result.returncode == 0, (result.returncode, result.stderr.decode())

        wait_for(lambda: quick(), "the quick terminal window", 30)
        wait_for(lambda: (home / "pids").exists(), "the quick terminal shell", 30)
        time.sleep(0.8)
        window = quick()
        assert window["floating"], window
        if label == "panel":
            # The window rule of the compositor owns the placement.
            assert window["at"] == [40, 60], window
            assert window["size"] == [760, 300], window
        else:
            # Without a size rule the window keeps the size that it asked
            # for: the full width and 42 percent of the height.
            assert window["size"][0] == width, window
            assert abs(window["size"][1] - height * 0.42) <= 1.5, window
        size = window["size"]
        # The fixture uses a 9 × 21 cell.
        rows = int((size[1] - 16) / 21)
        pad = 10 if size[0] > 400 else 6
        columns = int((size[0] - 2 * pad) / 9)

        def type_command(command):
            sp.run(
                ["wtype", "-s", "500", "-d", "20", command, "-k", "Return"],
                env=compositor,
                check=True,
                timeout=10,
            )

        def grid_size(marker):
            path = home / marker
            path.unlink(missing_ok=True)
            type_command(f"stty size > $HOME/{marker}")
            return wait_for(
                lambda: path.is_file() and path.read_text().strip(), marker, 10
            ).strip()

        assert grid_size("size") == f"{rows} {columns}", (rows, columns)
        first_shell = (home / "pids").read_text().split()

        # The window hides and shows again with the same session and the
        # same size.
        request()
        wait_for(lambda: not quick(), "the hidden quick terminal window", 20)
        time.sleep(0.4)
        request()
        wait_for(lambda: quick(), "the shown quick terminal window", 30)
        time.sleep(0.6)
        shown = quick()
        assert shown["at"] == window["at"], (window, shown)
        assert shown["size"] == window["size"], (window, shown)
        assert (home / "pids").read_text().split() == first_shell
        assert grid_size("size2") == f"{rows} {columns}"
        sp.run(
            ["grim", str(output / f"hypr-{label}.png")],
            env=compositor,
            check=True,
            timeout=15,
        )

        if focus_return:
            # A second window holds the focus. The compositor returns the
            # focus to it when the quick terminal hides.
            other_home, other_shell = hypr_shell_home(root, "other")
            other_env = {
                **compositor,
                "HOME": str(other_home),
                "XDG_CONFIG_HOME": str(other_home / ".config"),
                "XDG_CACHE_HOME": str(other_home / ".cache"),
                "XDG_DATA_HOME": str(other_home / ".local/share"),
                "XDG_STATE_HOME": str(other_home / ".local/state"),
                "SHELL": str(other_shell),
                "SMOKE_PATH": os.environ["PATH"],
                "NO_COLOR": "1",
            }
            other = sp.Popen(
                [str(executable), str(other_home / "work")],
                cwd=other_home / "work",
                env=other_env,
                stdout=log,
                stderr=log,
            )
            wait_for(lambda: len(clients()) >= 2, "the second window", 30)
            wait_for(
                lambda: active().get("pid") == other.pid,
                "the focus of the second window",
                15,
            )
            request()
            wait_for(lambda: not quick(), "the hidden quick terminal window", 20)
            assert active().get("pid") == other.pid, active()
        print(
            f"Hyprland {label} window",
            window["at"],
            window["size"],
            f"{rows} {columns}",
            flush=True,
        )
    finally:
        for process in (client, other):
            if process is None:
                continue
            process.terminate()
            try:
                process.wait(timeout=5)
            except sp.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
        try:
            os.killpg(server.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        try:
            server.wait(timeout=5)
        except sp.TimeoutExpired:
            try:
                os.killpg(server.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            server.wait(timeout=5)
        log.close()
        shutil.rmtree(run_dir, ignore_errors=True)


def exit_session(home, _pid, _pointer):
    """Marker for the exit check. The work happens in the harness."""
    raise AssertionError("exit_session runs inside the fixture")


def hypr_session(_home, executable, _pointer):
    """Check the quick terminal inside a nested Hyprland compositor.

    The second argument is the path of the client. The outer fixture runs
    no client of its own, so the output of the nested compositor keeps the
    size of the fixture.
    """
    executable = Path(executable)
    root = Path(tempfile.mkdtemp(prefix="rterm-hypr-", dir="/tmp"))
    root.chmod(0o700)
    try:
        hypr_phase(
            root / "float",
            [
                'hl.window_rule({ name="float", match={ class="^rterm$" },'
                " float=true })"
            ],
            executable,
            "float",
        )
        hypr_phase(
            root / "panel",
            [
                'hl.window_rule({ name="panel", match={ class="^rterm$" },'
                ' float=true, move="40 60", size="760 300" })'
            ],
            executable,
            "panel",
            focus_return=True,
        )
    finally:
        shutil.rmtree(root, ignore_errors=True)
    print("Hyprland placement, session size and focus return passed")


def links_session(home, _pid, pointer):
    """Open a link only after the user confirms the real destination."""
    opened = home / "opened"

    def pixels(region):
        return run("grim", "-g", region, "-t", "ppm", "-").split(b"\n", 3)[3]

    def grey_count(region):
        strip = pixels(region)
        return sum(
            1
            for index in range(0, len(strip), 3)
            if abs(strip[index] - 80) < 12
            and abs(strip[index + 1] - 80) < 12
            and abs(strip[index + 2] - 80) < 12
        )

    def panel_visible():
        # The confirmation panel draws a grey border near the bottom of the
        # pane. The paper of the grid is dark and has no such border.
        return grey_count("30,780 1300x100") > 20

    def confirm(x, y):
        """Control click a cell and wait for the confirmation panel."""
        wait_for(lambda: not panel_visible(), "no open panel")
        # The modifier must stay held while the pointer clicks.
        with sp.Popen(["wtype", "-M", "ctrl", "-s", "2500"]) as keyboard:
            time.sleep(0.4)
            pointer.move(x, y)
            time.sleep(0.2)
            pointer.button(True)
            pointer.button(False)
            wait_for(panel_visible, "the link panel", 6)
            capture("link-panel")
        assert keyboard.wait(timeout=8) == 0

    def uri_of(text):
        """The destination that the opener received."""
        wait_for(opened.is_file, "the desktop opener")
        lines = opened.read_text().splitlines()
        assert lines[-1] == text, lines
        return lines[-1]

    wait_for((home / "pids").is_file, "initial prompt")
    time.sleep(0.6)
    # An OSC 8 link and a link that the terminal finds in the text. Both
    # sit in the fifth row of the grid.
    enter("linkprobe")
    time.sleep(0.8)

    confirm(GRID_X + 2 * 9 + 4, GRID_Y + 4 * 21 + 8)
    key("-k", "Return")
    assert uri_of("https://example.com/docs") == "https://example.com/docs"

    confirm(GRID_X + 12 * 9 + 4, GRID_Y + 4 * 21 + 8)
    key("-k", "Return")
    assert uri_of("https://example.org/plain") == "https://example.org/plain"

    # A cancelled confirmation must not reach the opener.
    before = len(opened.read_text().splitlines())
    confirm(GRID_X + 2 * 9 + 4, GRID_Y + 4 * 21 + 8)
    key("-k", "Escape")
    time.sleep(0.6)
    assert not panel_visible(), "The panel stayed open after Escape"
    assert len(opened.read_text().splitlines()) == before, "A cancelled link was opened"
    # The footer directory path opens the pane's working directory through
    # the same isolated opener.
    pointer.move(200, 908)
    pointer.button(True)
    pointer.button(False)
    wait_for(
        lambda: len(opened.read_text().splitlines()) > before,
        "the directory opener",
    )
    lines = opened.read_text().splitlines()
    assert lines[before:] == [str(home / "work")], lines
    print("Link activation, cancellation and the desktop opener passed")


def graphics_session(home, _pid, pointer):
    """Show a Kitty image, move it and delete it."""
    def pixels(region):
        return run("grim", "-g", region, "-t", "ppm", "-").split(b"\n", 3)[3]

    def red_at(col, row):
        """The image covers two cells from the given cell."""
        x = GRID_X + col * 9
        y = GRID_Y + row * 21
        data = pixels(f"{x},{y} 18x21")
        return data.count(bytes([255, 0, 0])) > 200

    wait_for((home / "pids").is_file, "initial prompt")
    time.sleep(0.6)
    enter("imageprobe")
    wait_for(lambda: red_at(4, 2), "the Kitty image", 8)
    capture("kitty-image")
    # A second image at another row proves that the placement follows the
    # cursor and that the pane keeps more than one image.
    enter("imageprobe2")
    wait_for(lambda: red_at(4, 4), "the second Kitty image", 8)
    capture("kitty-image-2")
    # The delete command removes the image from the screen.
    enter("imagedelete")
    wait_for(lambda: not red_at(4, 2), "the deleted Kitty image", 8)
    capture("kitty-image-deleted")
    # A malformed transfer must not take the pane down.
    enter("imagebroken")
    time.sleep(0.6)
    assert Path(f"/proc/{_pid}").exists(), "A malformed image ended the client"
    print("Kitty image, placement, deletion and a refused transfer passed")


def drops_session(home, _pid, pointer):
    """Drop a file into the pane and check the quoted path."""
    import struct

    from wayland_input import (
        POINTER_BUTTON,
        POINTER_ENTER,
        Client,
        FileDrag,
        Surface,
        VirtualPointer,
    )

    runtime = home / "run"
    dropped = home / "dropped"
    target = home / "drop file.txt"
    target.write_text("private\n")

    wait_for((home / "pids").is_file, "initial prompt")
    time.sleep(0.6)
    # The peer client holds the pointer on a small surface before the
    # command is typed. The keyboard is then the last input of the pane
    # before the drag, so the drop must not need a pointer move first.
    client = Client(runtime / os.environ["WAYLAND_DISPLAY"])
    surface = None
    drag = None
    try:
        pointer_ = VirtualPointer(client)
        # The peer surface holds the pointer focus. The drag starts
        # there, so the compositor knows the source of the drag.
        surface = Surface(client)
        pointer_.move(10, 10)
        time.sleep(0.3)
        client.wait_event("wl_pointer", POINTER_ENTER, timeout=6)

        # The line of the shell holds the redirect before the drop. The
        # pasted path becomes the argument of the command.
        key("-d", "30", "printf '%s' > \"$HOME/dropped\" ")
        time.sleep(0.5)

        drag = FileDrag(client, [target])
        pointer_.button(True)
        # The compositor checks the serial of the button press when
        # the drag starts. The serial of the pointer enter event is
        # not valid for a drag.
        _, _, payload = client.wait_event("wl_pointer", POINTER_BUTTON, timeout=6)
        serial = struct.unpack_from("I", payload)[0]
        drag.start(surface.surface, serial)
        # The drag grab owns the pointer. Move the pointer off the
        # small peer surface into the grid of the application, so
        # the drag enters the window where the drop should land.
        pointer_.move(GRID_X + 120, GRID_Y + 60)
        time.sleep(0.5)
        # The compositor asks the source for the file list when the
        # pane accepts the offer.
        drag.serve()
        # The pane reads the list in the background. The release must
        # wait for that read. A release that arrives too early leaves
        # the pane without a drop target.
        time.sleep(0.6)
        # The release ends the drag. The compositor then sends the
        # drop to the pane.
        pointer_.button(False)
        time.sleep(0.5)
    finally:
        if drag is not None:
            drag.close()
        client.close()
        if surface is not None:
            surface.close()
    time.sleep(0.8)
    capture("file-drop")
    key("-k", "Return")
    wait_for(dropped.is_file, "the dropped path", 8)
    assert dropped.read_text() == str(target), dropped.read_text()
    print("File drop, quoted path and the shell input passed")


def ink_bands(region):
    """The rows of ink in one region of the screen.

    The result holds one entry per band of text. Every entry holds the
    first row, the last row and the columns that carry ink.
    """
    data = run("grim", "-g", region, "-t", "ppm", "-").split(b"\n", 3)[3]
    size = region.split()[-1]
    width, height = (int(value) for value in size.split("x"))
    bands = []
    for y in range(height):
        line = data[y * width * 3 : (y + 1) * width * 3]
        columns = [x for x in range(width) if max(line[x * 3 : x * 3 + 3]) > 60]
        if not columns:
            continue
        if bands and bands[-1][1] == y - 1:
            bands[-1][1] = y
            bands[-1][2].extend(columns)
        else:
            bands.append([y, y, list(columns)])
    return bands


def ligature_session(home, _pid, pointer):
    """Capture the shaped glyphs of a ligature row."""
    wait_for((home / "pids").is_file, "initial prompt")
    time.sleep(0.6)
    # The first row holds a pair that the font can merge. The second row
    # holds the same letters with a space between them. The third row
    # holds the marker of the last column alone.
    enter("ligatureprobe")
    time.sleep(0.8)
    capture("ligatures")
    rows = ink_bands(f"{GRID_X},{GRID_Y} 400x200")
    assert len(rows) >= 3, f"Only {len(rows)} rows of text in the probe"
    LIGATURE_RUNS.append(
        {
            "merged": sorted(set(rows[0][2])),
            "plain": sorted(set(rows[1][2])),
            "marker": sorted(set(rows[2][2])),
        }
    )


def check_ligature_runs():
    """Compare the two runs of the fixture with and without the feature."""
    assert len(LIGATURE_RUNS) == 2, LIGATURE_RUNS
    with_feature, without = LIGATURE_RUNS
    # The marker of the last column must sit in the same place in both
    # runs. The grid of the cells does not move.
    assert with_feature["marker"] == without["marker"], (
        with_feature["marker"],
        without["marker"],
    )
    # The plain row keeps the same glyphs in both runs.
    assert with_feature["plain"] == without["plain"], (
        with_feature["plain"],
        without["plain"],
    )
    # The merged row changes. The feature turned the pair into one glyph.
    assert with_feature["merged"] != without["merged"], "The ligature did not change"
    print(
        "Ligature glyphs",
        with_feature["merged"][:8],
        without["merged"][:8],
        "marker",
        with_feature["marker"],
    )
    print("Ligature plain row", with_feature["plain"][:8], without["plain"][:8])


def command_state_session(home, _pid, pointer):
    """Exercise OSC 133 through a real shell without relying on installed hooks."""
    def shells(count):
        wait_for(
            lambda: (home / "pids").exists()
            and len((home / "pids").read_text().splitlines()) == count,
            f"{count} shell sessions",
        )

    def pixels(region):
        return run("grim", "-g", region, "-t", "ppm", "-").split(b"\n", 3)[3]

    def warmth():
        # Clear strip between the tabs and tools, outside the text grid.
        strip = pixels("500,10 60x6")
        return statistics.mean(strip[::3]) - statistics.mean(strip[1::3])

    def check_ink():
        row = pixels(f"30,{GRID_Y} 490x20")
        assert row.count(bytes([248, 42, 10])) > 8000, "Command state tinted the grid"

    shells(1)
    pointer.move(200, 180)
    enter("paint")
    wait_for(lambda: pixels(f"30,{GRID_Y} 1x1") == bytes([248, 42, 10]), "truecolour")
    baseline = warmth()

    # Click the memory toggle and inspect the popover.
    pointer.move(1310, 908)
    pointer.button(True)
    pointer.button(False)
    wait_for(
        lambda: statistics.mean(pixels("1150,850 1x1")) > 130,
        "memory popover open",
    )
    assert max(pixels("350,850 1x1")) < 90, "Memory popover covered the left side"
    capture("memory-panel")
    key("-k", "Escape")
    wait_for(
        lambda: statistics.mean(pixels("1150,850 1x1")) < 80,
        "memory popover closed",
    )

    def normal():
        return abs(warmth() - baseline) < 2

    def failed():
        return warmth() > baseline + 5

    enter("failprobe")
    wait_for(failed, "error tint for exit 101")
    # The wash fades in over a few frames. The measurement waits for the
    # paint to settle, so the value describes the settled surface.
    time.sleep(0.6)
    failed_warmth = warmth()
    print(
        f"Command state warmth {baseline:.2f} {failed_warmth:.2f}",
        flush=True,
    )
    assert failed_warmth > baseline + 5, (baseline, failed_warmth)
    capture("failed-command")
    check_ink()
    key("-d", "30", "echo")
    assert failed(), "Typing cleared the last command result"
    key("-M", "ctrl", "-k", "u")
    shortcut("t")
    shells(2)
    wait_for(normal, "fresh tab")
    key("-M", "ctrl", "-k", "Tab")
    wait_for(failed, "restored failed tab")
    check_ink()
    shortcut("d")
    shells(3)
    wait_for(normal, "fresh split")
    shortcut("j")
    wait_for(failed, "restored failed pane")
    capture("failed-pane")
    enter("runprobe")
    wait_for((home / "running").is_file, "running marker")
    # The command is still running: the error must persist through the
    # running phase, not clear on command start. Only a later success
    # restores the normal state.
    assert not (home / "finished").exists(), "Running marker finished early"
    assert failed(), "Error vanished while the command is running"
    # Headless Sway drops keyboard focus when the last wtype client exits.
    # Keep a virtual keyboard connected while the foreground job finishes.
    with sp.Popen(["wtype", "-s", "1800"]) as keyboard:
        time.sleep(0.5)
        (home / "finish").touch()
        wait_for((home / "finished").is_file, "command completion")
        capture("successful-command")
        assert keyboard.poll() is None
    assert normal(), "Success restored a stale error"
    enter("failprobe")
    wait_for(failed, "second failure")
    enter("unknownprobe")
    wait_for((home / "unknown").is_file, "missing status marker")
    wait_for(failed, "missing status keeps the error tint")
    time.sleep(0.6)
    assert failed(), "Missing exit status cleared the failed tint"
    assert not (home / "notices").exists(), "Focused command raised a notice"
    # Capture the badge state before clicking it.
    capture("error-badge")
    # The error badge clears the tint and shows the prompt.
    pointer.move(1080, 908)
    pointer.button(True)
    pointer.button(False)
    # The prompt may dim the backdrop; settle, then sample it.
    time.sleep(0.6)
    capture("error-prompt")
    pointer.move(680, 478)
    pointer.button(True)
    pointer.button(False)
    pointer.move(200, 180)
    wait_for(normal, "error badge cleared the tint")
    enter("backgroundprobe")
    wait_for((home / "waiting").is_file, "background command started")
    shortcut("t")
    shells(4)
    # Let the 160ms error-wash transition settle before the background job
    # finishes.
    wait_for(normal, "fresh tab settled")
    (home / "release").touch()
    notices = home / "notices"
    wait_for(lambda: notices.exists() and "Exit 101" in notices.read_text(), "notice")
    assert normal(), "Hidden failure tinted the active tab"
    (home / "activate").touch()
    wait_for(failed, "notice activation restored the failed split")
    capture("notice-focus")
    def menu_from_end(steps, screenshot=False):
        # Keep the same keyboard connected from opening the menu
        # through activating its item, even on a seat without hardware.
        args = ["wtype", "-s", "650", "-k", "F10", "-s", "1500", "-k", "End"]
        args.extend(["-k", "Up"] * steps)
        with sp.Popen([*args, "-k", "Return", "-s", "300"]) as keyboard:
            wait_for(lambda: min(pixels("1300,210 1x1")) > 140, "mapped history menu")
            if screenshot:
                capture("history-menu")
            assert keyboard.wait(timeout=6) == 0
        wait_for(lambda: max(pixels("1300,210 1x1")) < 90, "menu closed")

    # End selects Preferences. Six steps up reach "Select last output".
    # It must never repeat a notice that already activated this pane.
    menu_from_end(6, screenshot=True)
    enter("activationprobe")
    wait_for((home / "activated-pid").is_file, "typing after notice activation")
    assert (home / "activated-pid").read_text().strip() == (
        home / "pids"
    ).read_text().splitlines()[0]
    lines = notices.read_text().splitlines()
    assert lines[:4] == [
        "--app-name=rterm", "--expire-time=15000", "--action=focus=Focus", "Command failed"
    ], lines
    assert len(lines) == 5 and lines[4].startswith("Exit 101 · "), lines

    # Exercise the native menu and clipboard with a controlled marker
    # stream. The next prompt shares the final output row.
    enter("copyprobe")
    wait_for(normal, "copy fixture completed")
    # Seven steps up from the last row reach "Copy last output".
    menu_from_end(7)
    key("-d", "30", "captureprobe ")
    shortcut("v")
    key("-k", "Return")
    copied = home / "copied"
    wait_for(copied.is_file, "paste from Copy last output")
    assert copied.read_text() == "result-only", copied.read_text()


def frost_session(home, _pid, pointer):
    """Check the solid frost fallback on Sway without a material manager."""
    def dialog_nodes():
        def visit(node):
            yield node
            for child in node.get("nodes", []):
                yield from visit(child)
            for child in node.get("floating_nodes", []):
                yield from visit(child)

        yield from visit(sway("-t", "get_tree"))

    def focused_dialog():
        for node in dialog_nodes():
            if not node.get("focused"):
                continue
            app_id = node.get("app_id") or ""
            title = node.get("title") or node.get("name") or ""
            if app_id == "rterm-preferences" or "preferences" in title.lower():
                return node
        return None

    def solid(colour):
        # The preferences window covers the centre of the output. Sample
        # the left padding strip inside the window, which always shows
        # the window background.
        node = focused_dialog()
        if node is None:
            return False
        rect = node.get("rect")
        if not isinstance(rect, dict):
            return False
        x = rect.get("x", 0)
        y = rect.get("y", 0)
        width = rect.get("width", 0)
        height = rect.get("height", 0)
        if not (width > 0 and height > 0):
            return False
        for frac in (0.33, 0.66):
            ppm = run("grim", "-g", f"{x + 6},{y + int(height * frac)} 1x1", "-t", "ppm", "-")
            if ppm.split(b"\n", 3)[3] != colour:
                return False
        return True

    wait_for((home / "pids").is_file, "initial prompt")
    time.sleep(0.6)
    pointer.move(100, 280)
    enter("bands")
    capture("bands")

    def green_samples():
        # The ninth row ends at y=237. Sample a clear column between
        # menu labels and shortcut hints, away from row separators.
        ppm = run("grim", "-g", "1240,215 1x41", "-t", "ppm", "-")
        green = ppm.split(b"\n", 3)[3][1::3]
        return [green[y - 215] for y in (219, 233, 241, 253)]

    assert green_samples() == [0, 0, 255, 255], "Missing sharp grid boundary"

    # Sway cannot sample the base layer under an in-window overlay. The
    # shared solid frost face must hide both sides of the grid boundary.
    frost = bytes.fromhex("f6f8fb")
    key("-k", "F10")
    capture("glass-emerging", 0.15)
    wait_for(lambda: green_samples() == [frost[1]] * 4, "solid menu over grid")
    capture("glass", 0)

    for n in (4, 5, 6, 3):
        scale = n / 3
        sway(
            f"output HEADLESS-1 mode {round(1360 * scale)}x{round(928 * scale)} scale {scale}"
        )
        capture(f"glass-{n}", 1)
    key("-k", "End", "-k", "Return")
    wait_for(lambda: focused_dialog() is not None, "preferences focused")
    capture("preferences")
    # The transparency row sits below the palette rows. The setting
    # reaches the window through the settings worker, so wait for the
    # panel to repaint before sampling it.
    key("-k", "Home", *(["-k", "Down"] * 7), "-k", "Return")
    wait_for(
        lambda: solid(frost), "opaque panel after reduced transparency"
    )
    capture("reduced-transparency")
    key("-k", "Return", "-k", "Up", "-k", "Return")
    wait_for(
        lambda: solid(frost), "opaque panel in high contrast"
    )
    capture("high-contrast")
    key("-k", "Return", "-k", "Escape")
    shortcut("d")
    wait_for(lambda: len((home / "pids").read_text().splitlines()) >= 2, "split")
    sway("output HEADLESS-1 mode 490x580 scale 1")
    time.sleep(0.6)
    enter("bands")
    key("-k", "F10")
    capture("glass-across-divider")


def keyboard_session(home, _pid, pointer):
    """Use real Wayland events and read only the private fixture's PTY."""
    def preferences_visible():
        pixel = run("grim", "-g", "446,300 1x1", "-t", "ppm", "-")
        return min(pixel.split(b"\n", 3)[3]) > 150

    wait_for((home / "pids").is_file, "initial prompt")
    time.sleep(0.6)
    pointer.move(110, 110)
    pointer.button(True)
    pointer.button(False)

    def completion(index=0):
        marker = home / "completed"
        marker.unlink(missing_ok=True)
        key("-d", "20", "completionpr", "-k", "Tab", "-k", "Return")
        try:
            wait_for(
                lambda: marker.is_file() and marker.stat().st_size,
                "Bash Tab completion",
            )
        except RuntimeError:
            capture("completion-failed")
            raise
        assert (
            marker.read_text().strip()
            == (home / "pids").read_text().splitlines()[index]
        )

    completion()
    key(
        "-k",
        "F6",
        "-k",
        "Tab",
        "-M",
        "shift",
        "-k",
        "Tab",
        "-m",
        "shift",
        "-k",
        "Escape",
    )
    completion()
    # Preferences opens as its own window. Delay the key batch so the
    # dialog is mapped before the Shift+Tab target is resolved.
    key(
        "-k",
        "F10",
        "-s",
        "400",
        "-M",
        "shift",
        "-k",
        "Tab",
        "-s",
        "200",
        "-m",
        "shift",
        "-k",
        "Return",
    )
    wait_for(preferences_visible, "mapped keyboard preferences")
    capture("keyboard-preferences")
    key("-k", "Escape")
    wait_for(lambda: not preferences_visible(), "closed keyboard preferences")
    # The compositor returns focus after the dialog closes; settle before
    # the next key batch.
    time.sleep(0.3)
    completion()
    shortcut("f")
    key("-k", "Tab", "-k", "Escape")
    # The search popup closes with Escape; settle before the next probe.
    time.sleep(0.2)
    completion()

    enter("keyprobe")
    wait_for((home / "key-start").is_file, "raw input mode")
    # wtype assigns synthetic keycodes in argument order. Keep function keys
    # away from XKB letter positions used by GPUI for layout fallback.
    keys = [
        "F6",
        "F10",
        "Tab",
        "BackSpace",
        "Escape",
        "Home",
        "End",
        "Page_Up",
        "Page_Down",
        "Insert",
        "Delete",
        "Up",
        "Left",
        "Right",
        "Down",
        "KP_Enter",
    ]
    shift = ["Tab", "Page_Up", "Page_Down"]
    ctrl = ["i", "m", "bracketleft", "space", "backslash", "bracketright", "slash", "c"]

    def press(names):
        return [item for name in names for item in ("-k", name)]

    key(
        "-d",
        "10",
        "a",
        *press(keys),
        "-M",
        "shift",
        *press(shift),
        "-m",
        "shift",
        "-M",
        "ctrl",
        *press(ctrl),
        "-m",
        "ctrl",
        "-M",
        "alt",
        "-k",
        "b",
        "-m",
        "alt",
        "z",
    )
    wait_for((home / "key-end").is_file, "raw mode exit")
    expected = (
        b"a\x1b[17~\x1b[21~\t\x7f\x1b\x1b[H\x1b[F\x1b[5~\x1b[6~\x1b[2~\x1b[3~"
        b"\x1b[A\x1b[D\x1b[C\x1b[B\r"
        b"\x1b[Z\x1b[5;2~\x1b[6;2~"
        b"\t\r\x1b\x00\x1c\x1d\x1f\x03\x1bbz"
    )
    actual = (home / "key-bytes").read_bytes()
    assert actual == expected, (actual, expected)

    enter("edit")
    time.sleep(0.8)
    key(
        "-d",
        "24",
        "iA",
        "-k",
        "Tab",
        "B",
        "-M",
        "ctrl",
        "-k",
        "bracketleft",
        "-m",
        "ctrl",
        "-s",
        "250",
        ":wq",
        "-k",
        "Return",
    )
    sample = home / "work" / "sample"
    wait_for(sample.is_file, "Vim save after Ctrl+[")
    assert sample.read_bytes() == b"A\tB\n"
    check_monitor(home)
    shortcut("d")
    wait_for(lambda: len((home / "pids").read_text().splitlines()) == 2, "split")
    time.sleep(0.4)
    completion(1)
    shortcut("j")
    completion()
    print(
        "Bash completion, toolbar, menu, search, raw keys, Vim, htop and splits passed"
    )


def accept(home, pid, pointer):
    def marker(name):
        wait_for((home / name).is_file, name)

    def ticks():
        stat = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
        return int(stat[11]) + int(stat[12])

    def sizes():
        path = home / "sizes"
        return path.read_text().splitlines() if path.exists() else []

    def painted():
        ppm = run("grim", "-g", "0,0 680x180", "-t", "ppm", "-")
        return ppm.count(bytes([248, 42, 10])) > 1500

    marker("pids")
    time.sleep(0.6)
    pointer.move(200, 180)
    pointer.button(True)
    pointer.button(False)
    enter("ready")
    marker("ready")
    assert (home / "ready").read_text().strip() == str(home / "work")
    enter("dimensions")
    wait_for(sizes, "initial dimensions")
    capture("shell")
    start, before = time.monotonic(), ticks()
    time.sleep(3)
    cpu = (ticks() - before) / os.sysconf("SC_CLK_TCK")
    print(
        f"Idle CPU over 3 s (% of one core) {100 * cpu / (time.monotonic() - start):.2f}"
    )

    check_status(home)
    check_monitor(home)
    timings = []
    for _ in range(7):
        enter("resetgrid")
        wait_for(lambda: not painted(), "clear")
        key("-d", "14", "paint")
        time.sleep(0.35)
        start = time.monotonic()
        # The virtual keyboard needs a warm-up after it gains focus.
        # Exclude only that fixed delay, so this remains an upper bound.
        with sp.Popen(["wtype", "-s", "350", "-k", "Return", "-s", "80"]) as keyboard:
            time.sleep(0.35)
            while not painted():
                if time.monotonic() - start > 4:
                    raise RuntimeError("No truecolour block after Return")
            timings.append(round((time.monotonic() - start) * 1000 - 350, 1))
            if keyboard.wait() != 0:
                raise RuntimeError("Key injection failed")
    print(
        "Key injection to screenshot (ms)",
        timings,
        "median",
        statistics.median(timings),
    )
    capture("colour")

    key("-d", "14", "dimen")
    sway("output HEADLESS-1 mode 712x476")
    time.sleep(0.5)
    enter("sions")
    wait_for(lambda: len(sizes()) == 2, "resized dimensions")
    print("PTY sizes", sizes())
    assert all(a > b for a, b in zip(*[map(int, s.split()) for s in sizes()]))
    capture("resize")
    sway("output HEADLESS-1 mode 1360x928")
    time.sleep(0.5)
    enter("edit")
    capture("editor", 0.8)
    key("-d", "25", "itested", "-k", "Escape", "-s", "150", ":wq", "-k", "Return")
    sample = home / "work" / "sample"
    wait_for(sample.is_file, "Vim save")
    assert sample.read_text() == "tested\n"
    time.sleep(0.2)
    # Select the first word with the private pointer. Only the terminal's
    # clipboard shortcuts can turn this selection back into a command.
    enter("cliptext")
    time.sleep(0.4)
    pointer.move(GRID_X + 1, GRID_Y + 10)
    pointer.button(True)
    pointer.move(GRID_X + 48, GRID_Y + 10)
    pointer.button(False)
    capture("selection")
    shortcut("c")
    shortcut("v")
    key("-k", "Return")
    marker("pasted")
    enter("cancel")
    marker("start")
    time.sleep(0.25)
    shortcut("w")
    capture("confirm")
    key("-k", "Escape")
    key("-M", "ctrl", "-k", "c")
    time.sleep(0.25)
    enter("resumed")
    marker("resumed")
    enter("load")
    wait_for(
        lambda: (home / "load").is_file() and (home / "load").stat().st_size,
        "100000 lines",
        45,
    )
    elapsed = float((home / "load").read_text()) - float(
        (home / "start-time").read_text()
    )
    print(f"100000 lines to shell completion (s) {elapsed:.3f}")
    capture("load")
    shortcut("f")
    key("-d", "40", "98432")
    wait_for(
        lambda: run("grim", "-g", f"{GRID_X},{GRID_Y} 100x820", "-t", "ppm", "-").count(
            bytes([67, 87, 116])
        )
        > 100,
        "native search hits",
    )
    capture("search")
    grid = run("grim", "-g", f"{GRID_X},{GRID_Y} 100x820", "-t", "ppm", "-")
    assert grid.count(bytes([67, 87, 116])) > 100, "No visible search hit"
    key("-k", "Escape")
    # Measure visible states. Coalescing, rendering and sampling can all
    # skip markers, so this does not count compositor presentation events.
    enter("frames")
    deadline = time.monotonic() + 8
    seen = set()
    samples = 0
    while time.monotonic() < deadline:
        data = run("grim", "-g", f"80,{GRID_Y} 50x21", "-t", "ppm", "-")
        samples += 1
        for n in range(1, 31):
            if bytes([n, 112, 89]) * 16 in data:
                seen.add(n)
        if 30 in seen and (home / "finished").is_file():
            break
    assert 30 in seen, "Last visual marker missing"
    print(f"{samples} samples, {len(seen)}/30 markers visible at up to 20 Hz")
    enter("original")
    marker("original")
    notebook(home, pointer)


def check_split_group(home, pointer):
    """Exercise the pair after a single neighbor, on the 1360 px output."""

    def active_group():
        row = run("grim", "-g", "0,10 700x1", "-t", "ppm", "-").split(b"\n", 3)[3]
        segments = []
        start = None
        gap = 0
        for x in range(700):
            dark = max(row[x * 3 : x * 3 + 3]) < 130
            if dark:
                if start is None:
                    start = x
                gap = 0
            elif start is not None:
                gap += 1
                if gap > 4:
                    segments.append((start, x - gap))
                    start = None
                    gap = 0
        if start is not None:
            segments.append((start, 699))
        if not segments:
            return 0, 0

        def selected(span):
            a, b = span
            values = [max(row[x * 3 : x * 3 + 3]) for x in range(a, min(b + 1, 700))]
            return statistics.median(values) > 33

        chosen = [span for span in segments if selected(span)]
        return max(chosen or segments, key=lambda span: span[1] - span[0])

    def group_width():
        start, end = active_group()
        return end - start

    def active_tabs():
        start, end = active_group()
        return start + (end - start) // 4, start + 3 * (end - start) // 4, end

    def click(x, side=None):
        pointer.move(x, 24)
        # Let the hover register before the press lands.
        time.sleep(0.15)
        pointer.button(True)
        pointer.button(False)
        # Let the release settle before sampling the result.
        time.sleep(0.15)
        if side is not None:
            # Observe the selected face before injecting keyboard input.
            # The shell PID assertion below checks actual input routing.
            start, end = active_group()

            def delta():
                band = run(
                    "grim",
                    "-g",
                    f"{start + 20},10 {end - start - 40}x1",
                    "-t",
                    "ppm",
                    "-",
                )
                pixels = band.split(b"\n", 3)[3]
                return pixels[0] - pixels[-3]

            def selected():
                value = delta()
                # Meniscus 0.2 tints sibling panes subtly, so the selected
                # pane and its sibling differ by a small but steady amount.
                return value > 2 if side == "left" else value < -2

            try:
                wait_for(selected, f"{side} pane selection")
            except RuntimeError:
                print(f"{side} pane selection delta", delta())
                capture(f"selection-{side}-failed")
                raise

    def record(x, name, side=None):
        click(x, side)
        enter(f"echo $$ > ../{name}")
        marker = home / name
        wait_for(lambda: marker.exists() and marker.stat().st_size, name)
        return int(marker.read_text())

    def procs():
        return [int(pid) for pid in (home / "pids").read_text().splitlines()]

    neighbor, left = procs()[0], procs()[-1]
    count = len(procs())
    shortcut("d")
    wait_for(lambda: len(procs()) == count + 1, "grouped split")
    # The new shell can start before the grouped tab receives its first
    # frame. Wait until the active group covers both pane faces.
    wait_for(lambda: group_width() >= 180, "grouped tab face")
    right = procs()[-1]
    left_x, right_x, _ = active_tabs()
    assert record(left_x, "left", "left") == left
    assert record(right_x, "right", "right") == right
    # Cycle across whole tabs and return to the last focused pane.
    for name, expected in [("neighbor", neighbor), ("restored", right)]:
        key("-M", "ctrl", "-k", "Tab")
        enter(f"echo $$ > ../{name}")
        marker = home / name
        wait_for(lambda marker=marker: marker.is_file() and marker.stat().st_size, name)
        assert int(marker.read_text()) == expected
    capture("group")
    left_x, right_x, _ = active_tabs()
    # The two pane buttons share a single, unbroken upper edge.
    start, end = active_group()
    join = run(
        "grim", "-g", f"{start + 10},10 {end - start - 20}x1", "-t", "ppm", "-"
    ).split(b"\n", 3)[3]
    assert max(join) < 130, "Split buttons have separate tab outlines"

    click(left_x, "left")
    enter("hold")
    job = home / "held-job"
    wait_for(lambda: job.is_file() and job.stat().st_size, "busy left pane")
    busy = int(job.read_text())
    click(right_x, "right")  # The busy pane is not focused.

    rest = group_width()

    # Meniscus reveals the close-all chip and widens only titles that still
    # overflow at the expanded width.
    reveal_target = rest + 20

    def expanded():
        return group_width() >= reveal_target

    def reveal(close):
        wait_for(lambda: abs(group_width() - rest) <= 2, "group at resting width")
        start, end = active_group()
        pointer.move(max(4, start - 20), 24)
        time.sleep(0.2)
        right_x = start + 3 * (end - start) // 4
        pointer.move(right_x, 24)
        time.sleep(0.3)
        assert not expanded(), "Group close visible before Alt"
        with sp.Popen(
            ["wtype", "-s", "350", "-M", "alt", "-s", "2000", "-m", "alt"]
        ) as keyboard:
            samples = []
            deadline = time.monotonic() + 1.9
            while time.monotonic() < deadline:
                samples.append(group_width())
                if samples[-1] >= reveal_target:
                    break
            print("Group close reveal widths", sorted(set(samples)))
            assert samples[-1] >= reveal_target, (
                f"Alt did not expand the hovered split: {sorted(set(samples))}"
            )
            # Wait for the reveal to settle before sampling the expanded end.
            time.sleep(0.1)
            _, expanded_end = active_group()
            close_x = expanded_end - 15
            if close:
                click(close_x)
            else:
                capture("group-expanded", 0.16)
            assert keyboard.wait(timeout=3) == 0
        wait_for(lambda: abs(group_width() - rest) <= 2, "group at resting width")

    reveal(False)
    reveal(True)
    capture("group-confirm")
    key("-k", "Escape")
    assert all(Path(f"/proc/{p}").exists() for p in (neighbor, left, right, busy))
    assert record(right_x, "after-cancel", "right") == right
    reveal(True)
    key("-k", "Down", "-k", "Return")
    for pid in (left, right, busy):
        wait_for(lambda p=pid: not Path(f"/proc/{p}").exists(), "split process exit")
    survivor_x, _, _ = active_tabs()
    assert record(survivor_x, "survivor", "left") == neighbor
    capture("group-closed")


def notebook(home, pointer):
    base = len((home / "pids").read_text().splitlines())

    def pixels(region):
        return run("grim", "-g", region, "-t", "ppm", "-").split(b"\n", 3)[3]

    def chrome():
        return run("grim", "-t", "ppm", "-g", "80,2 300x5", "-")

    def shells(n):
        wait_for(
            lambda: len((home / "pids").read_text().splitlines()) >= base + n,
            f"shell {base + n}",
        )
        time.sleep(0.3)

    def cycle():
        key("-M", "ctrl", "-k", "Tab")

    def edges(scale):
        ppm = run("grim", "-t", "ppm", "-").split(b"\n", 3)
        width = int(ppm[1].split()[0])
        starts = []
        for y in range(round((HEADER - 14) * scale), round((HEADER + 6) * scale)):
            row = ppm[3][3 * width * y : 3 * width * (y + 1)]
            # A hovered active pane is a lighter dark face; any dark pixel
            # marks the shared first-tab and sheet left edge.
            start = next(
                (x for x in range(width) if max(row[x * 3 : x * 3 + 3]) < 130),
                -1,
            )
            starts.append(start)
        print(f"First tab and sheet edges at {scale:.3f}x", sorted(set(starts)))
        return max(starts) - min(starts) <= 1 and all(
            abs(x - GUTTER * scale) <= 1 for x in starts
        )

    enter("paint")
    time.sleep(0.4)
    default = chrome()
    config = home / ".config" / "rshell"
    config.mkdir(exist_ok=True, parents=True)
    path = config / "shell.json"
    temp = config / "new"
    temp.write_text('{"appearance":{"accent":"#ff4321"}}')
    temp.replace(path)
    wait_for(lambda: chrome() != default, "live accent")
    capture("accent")
    ansi = run("grim", "-g", f"30,{GRID_Y} 550x21", "-t", "ppm", "-")
    assert ansi.count(bytes([248, 42, 10])) > 1500, "Accent changed truecolour"
    custom = chrome()
    path.write_text("{")
    time.sleep(0.4)
    assert chrome() == custom
    path.unlink()
    wait_for(lambda: chrome() == default, "accent reset")

    pointer.move(1331, 14)
    pointer.button(True)
    capture("press", 0.08)
    pointer.move(1349, 28)
    capture("held", 0.08)
    pointer.button(False)
    capture("release", 0.24)
    pointer.move(200, 180)
    pointer.button(True)
    pointer.button(False)
    key("-k", "F10")
    capture("menu")
    key("-k", "Down", "-k", "Escape")
    try:
        wait_for(lambda: max(pixels("1300,210 1x1")) < 90, "menu closed")
    except RuntimeError:
        capture("menu-dismiss-failed")
        raise
    shortcut("d")
    shells(1)
    enter("peer")
    wait_for((home / "peer").is_file, "peer")
    assert (home / "peer").read_text() != (home / "original").read_text()
    capture("split")
    pointer.move(680, 400)
    pointer.button(True)
    pointer.move(750, 400)
    pointer.move(810, 400)
    pointer.button(False)
    capture("drag")
    shortcut("e")
    shells(2)
    capture("rows")
    # The rows split creates a new branch and focuses it. That pane owns
    # the busy session that the close prompt stops, so record its shell.
    enter("closing")
    wait_for((home / "closing").is_file, "closing shell")
    closing_pid = int((home / "closing").read_text())
    peer_pid = int((home / "peer").read_text())
    assert closing_pid != peer_pid
    enter("flood")
    writer = home / "writer"
    wait_for(lambda: writer.is_file() and writer.stat().st_size, "output writer")
    first = int(writer.read_text())
    key("-M", "ctrl", "-k", "c")
    wait_for(lambda: not Path(f"/proc/{first}").exists(), "interrupt during output")
    enter("afterload")
    wait_for((home / "afterload").is_file, "prompt after high output")
    enter("flood")
    wait_for(
        lambda: writer.read_text().strip() not in ("", str(first)), "second writer"
    )
    second = int(writer.read_text())
    shortcut("w")
    capture("busy-split")
    key("-k", "Down", "-k", "Return")
    wait_for(lambda: not Path(f"/proc/{second}").exists(), "writer exit")
    wait_for(
        lambda: not Path(f"/proc/{closing_pid}").exists(), "closing shell exit"
    )
    # The other split keeps its own shell.
    assert Path(f"/proc/{peer_pid}").exists(), "Closing a pane stopped a peer pane"
    key("-k", "F6")
    key("-k", "Return")
    shells(3)
    check_split_group(home, pointer)
    shortcut("t")
    shells(5)
    shortcut("t")
    shells(6)
    # Sway tiles two windows of this process side by side. Compare the
    # chrome of each one without sampling the shell or its cursor.
    shortcut("n")
    shells(7)

    def washes():
        return tuple(
            run("grim", "-t", "ppm", "-g", f"{x},2 180x5", "-") for x in (80, 760)
        )

    before = washes()
    for rgb in ("#009192", "#e793bc"):
        temp.write_text(json.dumps({"appearance": {"accent": rgb}}))
        temp.replace(path)
        wait_for(
            lambda old=before: all(a != b for a, b in zip(washes(), old)),
            "both windows updated",
        )
        before = washes()
    capture("windows")
    path.unlink()
    shortcut("w")
    time.sleep(0.5)
    aligned = []
    for num in (3, 4, 5, 6):
        scale = num / 3
        sway(
            f"output HEADLESS-1 mode {round(1360 * scale)}x{round(928 * scale)} scale {scale}"
        )
        capture(f"last-{num}", 0.8)
        cycle()
        capture(f"first-{num}")
        aligned.append(edges(scale))
        cycle()
        capture(f"middle-{num}")
        cycle()
    sway("output HEADLESS-1 mode 320x360 scale 1")
    capture("narrow", 0.8)
    assert all(aligned), "Check first-tab edge positions"


def ime_session(home, pointer):
    """Send preedit and committed text through Sway's private input method."""
    wait_for((home / "pids").is_file, "initial shell")
    pointer.move(140, 200)
    pointer.button(True)
    pointer.button(False)
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as conn:
        conn.settimeout(3)
        conn.connect(str(home / "run" / os.environ["WAYLAND_DISPLAY"]))

        def send(obj, op, *args):
            count = len(args) + 2
            conn.sendall(struct.pack(f"{count}I", obj, (count * 4 << 16) | op, *args))

        def string(value):
            data = value.encode() + b"\0"
            count = (len(data) + 3) // 4
            return [
                len(data),
                *struct.unpack(f"{count}I", data.ljust(4 * count, b"\0")),
            ]

        send(1, 1, 2)  # get_registry
        send(1, 0, 3)  # sync
        with conn.makefile("rb") as stream:
            globals_seen = {}
            serial = 0

            def dispatch_until(callback):
                nonlocal serial
                while True:
                    obj, header = struct.unpack("II", stream.read(8))
                    data = stream.read((header >> 16) - 8)
                    op = header & 65535
                    if obj == callback:
                        return
                    if obj == 2 and op == 0:
                        name, length = struct.unpack_from("II", data)
                        globals_seen[data[8 : 7 + length].decode()] = name
                    if obj == 6 and op == 5:
                        serial += 1  # zwp_input_method_v2.done

            dispatch_until(3)
            for obj, interface in [
                (4, "wl_seat"),
                (5, "zwp_input_method_manager_v2"),
            ]:
                send(2, 0, globals_seen[interface], *string(interface), 1, obj)
            send(5, 0, 4, 6)  # get_input_method
            # Refocus the private surface after Sway adds the virtual keyboard.
            with sp.Popen(["wtype", "-s", "1800", "echo ", "-s", "3500"]) as keyboard:
                time.sleep(0.7)
                sway("workspace 2")
                time.sleep(0.2)
                sway("workspace 1")
                time.sleep(2.3)
                send(1, 0, 7)
                dispatch_until(7)
                assert serial, "no input method state received"
                send(6, 1, *string("kana"), 4, 4)
                send(6, 3, serial)
                capture("preedit")
                # The underline must span all four cells of the fixed test prompt.
                strip = run(
                    "grim", "-g", f"{GRID_X + 120},{GRID_Y} 50x21", "-t", "ppm", "-"
                )
                pixels = strip.split(b"\n", 3)[3][::3]
                assert any(
                    sum(v > 120 for v in pixels[i : i + 50]) >= 32
                    for i in range(0, len(pixels), 50)
                ), "composition did not span four cells"
                send(1, 0, 8)
                dispatch_until(8)
                send(6, 0, *string("かな"))
                send(6, 3, serial)
                capture("committed")
                keyboard.wait(timeout=5)
    enter(" > ../composed")
    result = home / "composed"
    wait_for(lambda: result.exists() and result.stat().st_size, "committed text")
    assert result.read_text() == "かな\n"
    print("IME preedit and commit passed")


def fish_session(home, pointer):
    """Check another interactive shell and cursor editing with no startup files."""
    time.sleep(0.8)
    pointer.move(130, 160)
    pointer.button(True)
    pointer.button(False)
    enter("pwd > ../fishcwd")
    cwd = home / "fishcwd"
    wait_for(lambda: cwd.exists() and cwd.stat().st_size, "fish working directory")
    assert cwd.read_text().strip() == str(home / "work")
    key(
        "-d",
        "20",
        "echo fih",
        "-k",
        "Left",
        "s",
        "-k",
        "End",
        " > ../result",
        "-k",
        "Return",
    )
    result = home / "result"
    wait_for(lambda: result.exists() and result.stat().st_size, "fish cursor editing")
    assert result.read_text().strip() == "fish"
    (home / "work" / "completion-target").write_text("completed\n")
    key(
        "-d",
        "20",
        "cat completion-tar",
        "-k",
        "Tab",
        "-s",
        "350",
        " > ../fish-tab",
        "-k",
        "Return",
    )
    completed = home / "fish-tab"
    wait_for(
        lambda: completed.exists() and completed.stat().st_size, "Fish Tab completion"
    )
    assert completed.read_text() == "completed\n"
    capture("fish")


def nu_session(home, pointer):
    """Check Nushell as the interactive shell with only the banner disabled."""
    # Nushell's `>` is not a stdout redirect. The `o>` operator writes
    # a pipeline result to a file.
    time.sleep(0.8)
    pointer.move(130, 160)
    pointer.button(True)
    pointer.button(False)
    enter("pwd o> ../nucwd")
    cwd = home / "nucwd"
    wait_for(lambda: cwd.exists() and cwd.stat().st_size, "nu working directory")
    assert cwd.read_text().strip() == str(home / "work")
    key(
        "-d",
        "20",
        "echo fih",
        "-k",
        "Left",
        "s",
        "-k",
        "End",
        " o> ../nu-result",
        "-k",
        "Return",
    )
    result = home / "nu-result"
    wait_for(lambda: result.exists() and result.stat().st_size, "nu cursor editing")
    assert result.read_text().strip() == "fish"
    (home / "work" / "completion-target").write_text("completed\n")
    key(
        "-d",
        "20",
        "cat completion-tar",
        "-k",
        "Tab",
        "-s",
        "350",
        " o> ../nu-tab",
        "-k",
        "Return",
    )
    completed = home / "nu-tab"
    wait_for(
        lambda: completed.exists() and completed.stat().st_size, "nu Tab completion"
    )
    assert completed.read_text() == "completed\n"
    capture("nu")


def session(home, command, fish, ime, check=accept, nu=False):
    runtime = home / "run"
    runtime.mkdir(mode=0o700)
    (home / "work").mkdir()
    (home / ".bashrc").write_text(BASHRC)
    wrapper = home / "shell"
    bash = shutil.which("bash")
    wrapper.write_text(
        f'#!{bash}\nexec {bash} --noprofile --rcfile "$HOME/.bashrc" -i\n'
    )
    if fish:
        shell = shutil.which("fish")
        if not shell:
            raise RuntimeError("No fish executable")
        wrapper.write_text(f"#!{bash}\nexec {shell} --no-config --interactive\n")
    if nu:
        shell = shutil.which("nu")
        if not shell:
            raise RuntimeError("No nu executable")
        nurc = home / ".config" / "nushell"
        nurc.mkdir(parents=True)
        (nurc / "config.nu").write_text("$env.config.show_banner = false\n")
        wrapper.write_text(f"#!{bash}\nexec {shell} --interactive\n")
    wrapper.chmod(0o700)
    keep = (
        "PATH",
        "LD_LIBRARY_PATH",
        "FONTCONFIG_FILE",
        "VK_DRIVER_FILES",
        "XKB_CONFIG_ROOT",
        "RTERM_MAX_PANES",
    )
    render_node = os.environ.get("WLR_RENDER_DRM_DEVICE")
    env = {k: os.environ[k] for k in keep if k in os.environ}
    if check is target_session:
        tools = prepare_target_tools(home)
        env["PATH"] = f"{tools}:{env['PATH']}"
    if check is links_session:
        # The desktop opener of the isolated home records every request.
        tools = home / "bin"
        tools.mkdir(mode=0o700)
        opener = tools / "xdg-open"
        opener.write_text('#!/bin/sh\nprintf \'%s\\n\' "$1" >> "$HOME/opened"\n')
        opener.chmod(0o700)
        env["PATH"] = f"{tools}:{env['PATH']}"
    os.environ.clear()
    os.environ.update(
        env,
        SMOKE_PATH=env["PATH"],
        HOME=str(home),
        XDG_RUNTIME_DIR=str(runtime),
        SHELL=str(wrapper),
        XDG_CONFIG_HOME=str(home / ".config"),
        XDG_STATE_HOME=str(home / "state"),
        LANG="C.UTF-8",
        WLR_BACKENDS="headless",
        # The nested compositor of the Hyprland check needs the GL renderer
        # of the outer fixture. Every other mode uses the software renderer
        # of the compositor.
        WLR_RENDERER="gles2"
        if render_node or check is hypr_session
        else "pixman",
        WLR_LIBINPUT_NO_DEVICES="1",
    )
    if render_node:
        os.environ["WLR_RENDER_DRM_DEVICE"] = render_node
    if check is profile_session:
        (home / "live directory").mkdir()
        program = home / "profile shell"
        program.write_text(
            f"#!{bash}\n"
            + r"""
printf '%s|%s|%s|%s|%s|%s|%s\n' "$$" "$PWD" "$PROFILE_VALUE" "$#" "$1" "$2" "$3" >> "$HOME/launches"
cd "$HOME/live directory" || exit 1
printf 'Profile ready\n'
while read -r line; do printf '%s\n' "$line"; done
"""
        )
        program.chmod(0o700)
        config = home / ".config" / "rterm" / "config.toml"
        config.parent.mkdir(parents=True)
        config.write_text(f"""version = 1
default_profile = "check"
[profiles.check]
program = {json.dumps(str(program))}
args = ["", "-x", "two words"]
[profiles.check.env]
PROFILE_VALUE = "profile value"
""")
    if check is launch_error_session:
        broken = home / "broken-program"
        broken.write_text("#!/nonexistent/interpreter\necho should not run\n")
        broken.chmod(0o700)
        config = home / ".config" / "rterm" / "config.toml"
        config.parent.mkdir(parents=True)
        config.write_text(
            f"""version = 1
default_profile = "broken"
[profiles.broken]
program = {json.dumps(str(broken))}
"""
        )
    if check is restore_session:
        config = home / ".config" / "rterm" / "config.toml"
        config.parent.mkdir(parents=True)
        config.write_text(f"""version = 1
default_profile = "saved"
[profiles.saved]
program = {json.dumps(str(wrapper))}
[profiles.saved.env]
LAYOUT_SECRET = "layout-secret"
""")
    if check is command_state_session:
        helper = home / "fake-notify"
        helper.write_text(
            f"#!{shutil.which('bash')}\n"
            + r"""
printf '%s\n' "$@" >> "$HOME/notices"
for ((i=0; i<200; i++)); do
    [[ -e "$HOME/activate" ]] && break
    sleep .05
done
[[ -e "$HOME/activate" ]] || exit 1
echo focus
"""
        )
        helper.chmod(0o700)
        os.environ.update(
            RTERM_NOTIFY_COMMAND=str(helper),
            RTERM_NOTIFICATIONS="unfocused",
            RTERM_NOTIFICATION_THRESHOLD="0",
        )
    if check is ligature_session:
        config = home / ".config" / "rterm" / "config.toml"
        config.parent.mkdir(parents=True)
        config.write_text(
            "version = 1\n[font]\ngrid = \"Fira Code\"\n"
            f"ligatures = {'true' if LIGATURE_FEATURE else 'false'}\n"
        )
    # Do not activate desktop services such as the document portal.
    config = home / "bus.conf"
    config.write_text("""<busconfig>
      <type>session</type><listen>unix:tmpdir=/tmp</listen>
      <policy context="default">
        <allow send_destination="*"/><allow receive_sender="*"/><allow own="*"/>
      </policy>
    </busconfig>""")
    with sp.Popen(
        ["dbus-daemon", "--config-file", config, "--nofork", "--print-address"],
        stdout=sp.PIPE,
        text=True,
    ) as bus:
        try:
            os.environ["DBUS_SESSION_BUS_ADDRESS"] = bus.stdout.readline().strip()
            server = compositor(home)
            try:

                def socket(pattern):
                    return wait_for(
                        lambda: next(
                            (p for p in runtime.glob(pattern) if p.is_socket()), None
                        ),
                        pattern,
                    )

                os.environ["WAYLAND_DISPLAY"] = socket("wayland-*").name
                os.environ["SWAYSOCK"] = str(socket("sway-ipc.*.sock"))
                assert sway("-t", "get_outputs")[0]["name"] == "HEADLESS-1"
                # Simulate a launcher that disables its own coloured output.
                arguments = list(command)
                if Path(arguments[0]).exists():
                    arguments[0] = str(Path(arguments[0]).resolve())
                if check is quick_session:
                    # The quick terminal action stands alone. It has
                    # no directory and no other launch option.
                    arguments.append("--toggle")
                elif check not in (restore_session, exit_session):
                    arguments.append(home / "work")
                try:
                    if check is hypr_session:
                        # The nested compositor starts its own clients. The
                        # outer fixture stays empty, so the output of the
                        # nested compositor keeps the size of the fixture.
                        check(home, Path(arguments[0]), None)
                        return
                    if check is exit_session:
                        # The pane closes itself when the shell exits. The
                        # last pane closes the window, so the whole client
                        # exits without input.
                        with (output / "client.log").open("wb") as log:
                            client = sp.Popen(
                                [
                                    *arguments,
                                    "--no-restore",
                                    "-e",
                                    "sh",
                                    "-c",
                                    "sleep 2; exit 7",
                                ],
                                cwd=home / "work",
                                env={**os.environ, "NO_COLOR": "1"},
                                stdout=log,
                                stderr=log,
                            )
                            try:
                                rc = client.wait(timeout=20)
                            except sp.TimeoutExpired:
                                client.kill()
                                client.wait()
                                raise RuntimeError(
                                    "The client did not exit after the shell exited"
                                )
                        assert rc == 0, (rc, (output / "client.log").read_text(errors="replace"))
                        print("Shell exit closed the pane and the window")
                        return
                    with (output / "client.log").open("wb") as log:
                        client = sp.Popen(
                            arguments,
                            cwd=home / "work",
                            env={**os.environ, "NO_COLOR": "1"},
                            stdout=log,
                            stderr=log,
                        )
                    try:

                        def window():
                            if client.poll() is not None:
                                raise RuntimeError("Client exited. Check client.log.")
                            return sway("-t", "get_tree").get("nodes", [])

                        def focused():
                            nodes = window()
                            while nodes:
                                node = nodes.pop()
                                if node.get("focused") and node.get("pid"):
                                    return node["pid"]
                                nodes.extend(node["nodes"])

                        pid = wait_for(focused, "mapped client", 60)
                        pointer = Pointer(runtime)
                        try:
                            if ime:
                                ime_session(home, pointer)
                            elif fish:
                                fish_session(home, pointer)
                            elif nu:
                                nu_session(home, pointer)
                            else:
                                check(home, pid, pointer)
                        finally:
                            pointer.connection.close()
                    finally:
                        client.terminate()
                        client.wait(timeout=5)
                except Exception:
                    if check not in (target_session, workspace_session):
                        capture("failure")
                    raise
            finally:
                server.terminate()
                server.wait(timeout=5)
        finally:
            bus.terminate()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--profile", action="store_true", help="check profile inheritance")
    modes.add_argument(
        "--command-state", action="store_true", help="check per-pane command status"
    )
    modes.add_argument(
        "--targets", action="store_true", help="check text-only target selection and inheritance"
    )
    modes.add_argument(
        "--workspace", action="store_true", help="check text-only split and focus behavior"
    )
    modes.add_argument(
        "--split-button",
        action="store_true",
        help="check tab pressure, the split button toggle, Alt arm and git footer",
    )
    modes.add_argument(
        "--transfer", action="store_true", help="check live group transfer between windows"
    )
    modes.add_argument(
        "--restore", action="store_true", help="check fresh multi-window layout restoration"
    )
    modes.add_argument(
        "--quick", action="store_true", help="check the quick terminal toggle and its session"
    )
    modes.add_argument(
        "--hypr",
        action="store_true",
        help="check the quick terminal inside a nested Hyprland compositor",
    )
    modes.add_argument(
        "--links", action="store_true", help="check deliberate link activation and the opener"
    )
    modes.add_argument(
        "--graphics", action="store_true", help="check a native Kitty image and its placement"
    )
    modes.add_argument(
        "--ligatures", action="store_true", help="check the glyphs and cells of a ligature"
    )
    modes.add_argument(
        "--drops", action="store_true", help="check a real file drop into the pane"
    )
    modes.add_argument(
        "--frost", action="store_true", help="check opaque popup and preferences fallbacks on Sway"
    )
    modes.add_argument(
        "--keys", action="store_true", help="test terminal and chrome keyboard routing"
    )
    modes.add_argument(
        "--ime", action="store_true", help="test text input method composition"
    )
    modes.add_argument(
        "--fish", action="store_true", help="test fish with no startup files"
    )
    modes.add_argument(
        "--nu", action="store_true", help="test nushell with the default config"
    )
    modes.add_argument(
        "--exit", action="store_true", help="check that a shell exit closes the pane and the window"
    )
    modes.add_argument(
        "--launch-error",
        action="store_true",
        help="check that a launch error keeps the pane and window open",
    )
    parser.add_argument("output", type=Path, help="new directory for test captures")
    parser.add_argument(
        "command", nargs=argparse.REMAINDER, help="client command before directory"
    )
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(mode=0o700, parents=True)
    for tool in (
        "sway",
        "swaymsg",
        "wtype",
        "grim",
        "dbus-daemon",
        "vim",
        "bash",
        "htop",
    ):
        if not shutil.which(tool):
            sys.exit(f"Missing {tool}. Use nix develop .#smoke.")
    if args.hypr:
        for tool in ("Hyprland", "hyprctl"):
            if not shutil.which(tool):
                sys.exit(f"Missing {tool}. Use nix develop .#smoke.")
    check = accept
    if args.profile:
        check = profile_session
    elif args.targets:
        check = target_session
    elif args.workspace:
        check = workspace_session
    elif args.split_button:
        check = split_button_session
    elif args.transfer:
        check = transfer_session
    elif args.restore:
        check = restore_session
    elif args.quick:
        check = quick_session
    elif args.exit:
        check = exit_session
    elif args.launch_error:
        check = launch_error_session
    elif args.hypr:
        check = hypr_session
    elif args.command_state:
        check = command_state_session
        BASHRC += r"""
failprobe() {
    printf '\e]133;C\a'
    (exit 101)
    printf '\e]133;D;%d\a\e]133;A\a' "$?"
}
runprobe() {
    printf '\e]133;C\a'
    touch "$HOME/running"
    while [[ ! -e "$HOME/finish" ]]; do sleep .05; done
    printf '\e]133;D;0\a\e]133;A\a'
    touch "$HOME/finished"
}
activationprobe() { echo "$$" > "$HOME/activated-pid"; }
copyprobe() { printf '\e]133;C\aresult-only\e]133;D;0\a\e]133;A\a'; }
captureprobe() { printf '%s' "$*" > "$HOME/copied"; }
backgroundprobe() {
    printf '\e]133;C\a'
    touch "$HOME/waiting"
    while [[ ! -e "$HOME/release" ]]; do sleep .05; done
    printf 'private-output\n\e]133;D;101\a\e]133;A\a'
}
unknownprobe() { printf '\e]133;C\a\e]133;D\a\e]133;A\a'; touch "$HOME/unknown"; }
"""
    elif args.frost:
        check = frost_session
    elif args.keys:
        check = keyboard_session
    elif args.links:
        check = links_session
        BASHRC += r"""
linkprobe() {
    printf '\e[2J\e[H\e[5;3H'
    printf '\e]8;;https://example.com/docs\e\\document\e]8;;\e\\'
    printf ' https://example.org/plain\n'
}
"""
    elif args.graphics:
        check = graphics_session
        # Eight red pixels in the RGB format of the Kitty protocol.
        payload = base64.b64encode(bytes([255, 0, 0]) * 64).decode()
        BASHRC += r"""
imageprobe() {
    printf '\e[2J\e[H\e[3;5H'
    printf '\e_Gf=24,s=8,v=8,c=2,r=1,a=T;PAYLOAD\e\\'
    printf '\n'
}
imageprobe2() {
    printf '\e[5;5H'
    printf '\e_Gf=24,s=8,v=8,c=2,r=1,a=T;PAYLOAD\e\\'
    printf '\n'
}
imagedelete() { printf '\e_Ga=d,d=A;\e\\'; printf '\n'; }
imagebroken() {
    printf '\e_Gf=24,s=8,v=8,c=2,r=1,a=T;not base64 at all\e\\'
    printf '\n'
}
""".replace("PAYLOAD", payload)
    elif args.drops:
        check = drops_session
    elif args.ligatures:
        check = ligature_session
        BASHRC += r"""
ligatureprobe() {
    printf '\e[2J\e[H\e[3;1H=>\e[3;20H|\e[4;1H= >\e[4;20H|\n'
}
"""
    if args.ligatures:
        # The fixture runs twice. The first run turns the ligature feature
        # on, the second run turns it off. The cells must stay the same.
        for feature in (True, False):
            LIGATURE_FEATURE = feature
            with tempfile.TemporaryDirectory(prefix="rterm-") as directory:
                session(
                    Path(directory),
                    args.command or ["target/debug/rterm"],
                    args.fish,
                    args.ime,
                    check,
                    args.nu,
                )
        check_ligature_runs()
        raise SystemExit(0)
    with tempfile.TemporaryDirectory(prefix="rterm-") as directory:
        session(
            Path(directory),
            args.command or ["target/debug/rterm"],
            args.fish,
            args.ime,
            check,
            args.nu,
        )
