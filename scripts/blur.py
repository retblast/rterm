#!/usr/bin/env python3
"""Check the packaged client's blur request in a private virtual KWin session."""

import argparse
import os
import shutil
import subprocess as sp
import tempfile
from pathlib import Path

from smoke import wait_for


def check(app, compositor):
    with tempfile.TemporaryDirectory(prefix="rterm-effect-") as tmp:
        home = Path(tmp)
        config = home / "bus.conf"
        config.write_text("""<busconfig>
          <type>session</type><listen>unix:tmpdir=/tmp</listen>
          <policy context="default">
            <allow send_destination="*"/><allow receive_sender="*"/><allow own="*"/>
          </policy>
        </busconfig>""")
        env = {
            "HOME": tmp,
            "XDG_RUNTIME_DIR": tmp,
            "XDG_CONFIG_HOME": tmp,
            "PATH": os.environ["PATH"],
            "LANG": "C.UTF-8",
            "SHELL": shutil.which("bash"),
        }
        with sp.Popen(
            ["dbus-daemon", "--nofork", "--print-address", "--config-file", config],
            env=env,
            stdout=sp.PIPE,
            text=True,
        ) as bus:
            try:
                env["DBUS_SESSION_BUS_ADDRESS"] = bus.stdout.readline().strip()
                command = [
                    compositor,
                    "--virtual",
                    "--socket",
                    "wayland-rterm",
                    "--no-lockscreen",
                    "--no-global-shortcuts",
                ]
                with sp.Popen(command, env=env) as server:
                    try:
                        wait_for((home / "wayland-rterm").is_socket, "KWin socket", 12)
                        env.update(
                            WAYLAND_DISPLAY="wayland-rterm",
                            WAYLAND_DEBUG="client",
                            VK_DRIVER_FILES=os.environ["VK_DRIVER_FILES"],
                        )
                        with sp.Popen(
                            [app, home], env=env, stderr=sp.PIPE, text=True
                        ) as client:
                            try:
                                client.communicate(timeout=8)
                                raise RuntimeError("Terminal closed during the check")
                            except sp.TimeoutExpired:
                                client.terminate()
                                trace = client.communicate(timeout=4)[1]
                            finally:
                                if client.poll() is None:
                                    client.kill()
                        # Keep the protocol trace in memory. Never store clipboard or text events.
                        assert "ext_background_effect_manager_v1" in trace
                        assert ".set_blur_region(" in trace
                        print("The client requested a Wayland blur region.")
                    finally:
                        server.terminate()
                        try:
                            server.wait(timeout=5)
                        except sp.TimeoutExpired:
                            server.kill()
            finally:
                bus.terminate()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("terminal", type=Path)
    parser.add_argument("compositor", type=Path)
    args = parser.parse_args()
    check(args.terminal.resolve(strict=True), args.compositor.resolve(strict=True))
