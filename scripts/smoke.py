#!/usr/bin/env python3
"""Run the Wayland acceptance checks in a disposable session."""

import argparse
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

# The 1360 × 928 fixture uses a 9 × 21 cell and a 5 px glass border.
GUTTER, HEADER, STATUS = 5, 40, 40
GRID_X, GRID_Y = GUTTER + 10, HEADER + 8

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
    # Preferences extends below the main menu. Wait until its last row
    # covers the dark grid before sending keys to the new focus target.
    def preferences_visible():
        pixel = run("grim", "-g", "1270,431 1x1", "-t", "ppm", "-")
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
    key("-k", "Home", *(["-k", "Down"] * 18), "-k", "Return")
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
    key("-k", "Home", *(["-k", "Down"] * 34), "-k", "Return")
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

    # The first group starts at the left gutter. Two 116 px pane faces and
    # the 30 px Alt reveal put the group close button near x=252.
    pointer.move(100, 24)
    time.sleep(0.2)
    with sp.Popen(
        ["wtype", "-s", "350", "-M", "alt", "-s", "2500", "-m", "alt"]
    ) as keyboard:
        time.sleep(0.7)
        pointer.move(252, 24)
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

    def mapped():
        nodes = sway("-t", "get_tree").get("nodes", [])

        def visit(node):
            if node.get("pid") == pid:
                return True
            return any(visit(child) for child in node.get("nodes", []))

        return any(visit(node) for node in nodes)

    def shells():
        path = home / "pids"
        if not path.exists():
            return []
        return [int(value) for value in path.read_text().splitlines() if value.isdigit()]

    def toggle():
        # The request reaches the running owner through its socket. The
        # process must not start a second window.
        result = sp.run(
            [executable, "--toggle"],
            cwd=home / "work",
            env={**os.environ, "NO_COLOR": "1"},
            timeout=15,
            capture_output=True,
        )
        assert result.returncode == 0, (result.returncode, result.stderr.decode())

    wait_for(mapped, "quick terminal window", 30)
    first = wait_for(lambda: shells() or None, "quick terminal shell", 30)
    assert len(first) == 1, first
    # The second request hides the window. The process and the shell stay.
    toggle()
    wait_for(lambda: not mapped(), "hidden quick terminal window", 20)
    assert Path(f"/proc/{pid}").exists(), "The owner process ended with the window"
    assert Path(f"/proc/{first[0]}").exists(), "The shell ended with the window"
    # The third request shows the window again with the same session.
    toggle()
    wait_for(mapped, "shown quick terminal window", 30)
    assert shells() == first, (first, shells())
    print("Quick terminal toggle, hidden session and single owner passed")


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

    def normal():
        return abs(warmth() - baseline) < 2

    def failed():
        return warmth() > baseline + 5

    enter("failprobe")
    wait_for(failed, "error tint for exit 101")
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
    wait_for(normal, "cleared error on command start")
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
    wait_for(normal, "missing status")
    assert not (home / "notices").exists(), "Focused command raised a notice"
    enter("backgroundprobe")
    wait_for((home / "waiting").is_file, "background command started")
    shortcut("t")
    shells(4)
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
    """Check that the menu softens a sharp colour boundary in the grid."""
    def solid(colour):
        # Sample above and below the boundary at y=237. Keep both rows
        # away from the focused row, which carries a tint in both modes.
        for y in (134, 355):
            ppm = run("grim", "-g", f"1270,{y} 1x1", "-t", "ppm", "-")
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
    key("-k", "F10")
    capture("glass")
    levels = green_samples()
    print("Menu green samples", levels, flush=True)
    # The two intermediate steps distinguish blur from a translucent tint.
    assert min(levels) > 180 and all(
        b - a >= 2 for a, b in zip(levels, levels[1:])
    ), f"Missing frosted transition: {levels}"

    for n in (4, 5, 6, 3):
        scale = n / 3
        sway(
            f"output HEADLESS-1 mode {round(1360 * scale)}x{round(928 * scale)} scale {scale}"
        )
        capture(f"glass-{n}", 1)
    key("-k", "End", "-k", "Return")
    capture("preferences")
    # The transparency row sits below the palette rows. The setting
    # reaches the window through the settings worker, so wait for the
    # panel to repaint before sampling it.
    key("-k", "Home", *(["-k", "Down"] * 7), "-k", "Return")
    wait_for(
        lambda: solid(bytes.fromhex("f6f8fb")), "opaque panel after reduced transparency"
    )
    capture("reduced-transparency")
    key("-k", "Return", "-k", "Up", "-k", "Return")
    wait_for(
        lambda: solid(bytes.fromhex("ffffff")), "opaque panel in high contrast"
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
    wait_for((home / "pids").is_file, "initial prompt")
    time.sleep(0.6)
    pointer.move(110, 110)
    pointer.button(True)
    pointer.button(False)

    def completion(index=0):
        marker = home / "completed"
        marker.unlink(missing_ok=True)
        key("-d", "20", "completionpr", "-k", "Tab", "-k", "Return")
        wait_for(
            lambda: marker.is_file() and marker.stat().st_size, "Bash Tab completion"
        )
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
    key("-k", "F10", "-M", "shift", "-k", "Tab", "-m", "shift", "-k", "Return")
    capture("keyboard-preferences")
    key("-k", "Escape")
    completion()
    shortcut("f")
    key("-k", "Tab", "-k", "Escape")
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
        return max(segments, key=lambda span: span[1] - span[0])

    def group_width():
        start, end = active_group()
        return end - start

    def active_tabs():
        start, end = active_group()
        return start + (end - start) // 4, start + 3 * (end - start) // 4, end

    def click(x, side=None):
        pointer.move(x, 24)
        pointer.button(True)
        pointer.button(False)
        if side is not None:
            # Observe the selected face before injecting keyboard input.
            # The shell PID assertion below checks actual input routing.
            start, end = active_group()

            def selected():
                band = run(
                    "grim",
                    "-g",
                    f"{start + 20},10 {end - start - 40}x1",
                    "-t",
                    "ppm",
                    "-",
                )
                pixels = band.split(b"\n", 3)[3]
                delta = pixels[0] - pixels[-3]
                return delta > 10 if side == "left" else delta < -10

            wait_for(selected, f"{side} pane selection")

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

    def expanded():
        return group_width() >= 244

    def reveal(close):
        start, end = active_group()
        right_x = start + 3 * (end - start) // 4
        close_x = end + 15
        pointer.move(right_x, 24)
        time.sleep(0.3)
        assert not expanded(), "Group close visible before Alt"
        with sp.Popen(
            ["wtype", "-s", "350", "-M", "alt", "-s", "1500", "-m", "alt"]
        ) as keyboard:
            samples = []
            deadline = time.monotonic() + 1.4
            while time.monotonic() < deadline:
                samples.append(group_width())
                if samples[-1] >= 244:
                    break
            assert samples[-1] >= 244, "Alt did not expand the hovered split"
            print("Group close reveal widths", sorted(set(samples)))
            if close:
                click(close_x)
            else:
                capture("group-expanded", 0.16)
            assert keyboard.wait(timeout=3) == 0

    reveal(False)
    wait_for(lambda: not expanded(), "group collapse after releasing Alt")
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
    def chrome():
        return run("grim", "-t", "ppm", "-g", "80,2 300x5", "-")

    def shells(n):
        wait_for(
            lambda: len((home / "pids").read_text().splitlines()) >= n, f"shell {n}"
        )
        time.sleep(0.3)

    def cycle():
        key("-M", "ctrl", "-k", "Tab")

    def edges(scale):
        ppm = run("grim", "-t", "ppm", "-").split(b"\n", 3)
        width = int(ppm[1].split()[0])
        charcoal = bytes([36] * 3)
        starts = []
        for y in range(round((HEADER - 14) * scale), round((HEADER + 6) * scale)):
            row = ppm[3][3 * width * y : 3 * width * (y + 1)]
            starts.append(row.find(charcoal * 3) // 3)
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
    shortcut("d")
    shells(2)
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


def session(home, command, fish, ime, check=accept):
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
    wrapper.chmod(0o700)
    keep = (
        "PATH",
        "LD_LIBRARY_PATH",
        "FONTCONFIG_FILE",
        "VK_DRIVER_FILES",
        "XKB_CONFIG_ROOT",
    )
    render_node = os.environ.get("WLR_RENDER_DRM_DEVICE")
    env = {k: os.environ[k] for k in keep if k in os.environ}
    if check is target_session:
        tools = prepare_target_tools(home)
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
        WLR_RENDERER="gles2" if render_node else "pixman",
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
                with (output / "client.log").open("wb") as log:
                    # Simulate a launcher that disables its own coloured output.
                    arguments = list(command)
                    if Path(arguments[0]).exists():
                        arguments[0] = str(Path(arguments[0]).resolve())
                    if check is quick_session:
                        # The quick terminal action stands alone. It has
                        # no directory and no other launch option.
                        arguments.append("--toggle")
                    elif check is not restore_session:
                        arguments.append(home / "work")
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
                        else:
                            check(home, pid, pointer)
                    finally:
                        pointer.connection.close()
                except Exception:
                    if check not in (target_session, workspace_session):
                        capture("failure")
                    raise
                finally:
                    client.terminate()
                    client.wait(timeout=5)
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
        "--transfer", action="store_true", help="check live group transfer between windows"
    )
    modes.add_argument(
        "--restore", action="store_true", help="check fresh multi-window layout restoration"
    )
    modes.add_argument(
        "--quick", action="store_true", help="check the quick terminal toggle and its session"
    )
    modes.add_argument(
        "--frost", action="store_true", help="check native popup blur and capture fallbacks"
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
    check = accept
    if args.profile:
        check = profile_session
    elif args.targets:
        check = target_session
    elif args.workspace:
        check = workspace_session
    elif args.transfer:
        check = transfer_session
    elif args.restore:
        check = restore_session
    elif args.quick:
        check = quick_session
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
unknownprobe() { printf '\e]133;C\a\e]133;D\a\e]133;A\a'; }
"""
    elif args.frost:
        check = frost_session
    elif args.keys:
        check = keyboard_session
    with tempfile.TemporaryDirectory(prefix="rterm-") as directory:
        session(
            Path(directory),
            args.command or ["target/debug/rterm"],
            args.fish,
            args.ime,
            check,
        )
