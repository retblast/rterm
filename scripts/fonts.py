"""Compare native tab and grid pixels with private Fontconfig aliases."""

import argparse
import os
import tempfile
import time
from pathlib import Path
from xml.etree import ElementTree as xml

import smoke


def fixture(path, ui, grid):
    root = xml.Element("fontconfig")
    for directory in os.environ["RTERM_TEST_FONTS"].split(os.pathsep):
        xml.SubElement(root, "dir").text = directory
    xml.SubElement(root, "cachedir", prefix="xdg").text = "fontconfig"
    for alias, family in [("system-ui", ui), ("monospace", grid)]:
        rule = xml.SubElement(root, "match", target="pattern")
        test = xml.SubElement(rule, "test", name="family", qual="first")
        xml.SubElement(test, "string").text = alias
        edit = xml.SubElement(
            rule, "edit", name="family", mode="assign", binding="strong"
        )
        xml.SubElement(edit, "string").text = family
    xml.ElementTree(root).write(path)


def render(app, ui, grid, explicit=False):
    pixels = []

    def sample(home, _pid, _pointer):
        smoke.wait_for((home / "pids").is_file, "shell")
        time.sleep(0.6)
        for area in ["38,12 50x16", "15,48 80x21"]:
            pixels.append(smoke.run("grim", "-g", area, "-t", "ppm", "-"))

    with tempfile.TemporaryDirectory(prefix="rterm-fonts-") as directory:
        home = Path(directory)
        config = home / "fonts.conf"
        fixture(config, ui, grid)
        command = ["env"]
        if explicit:
            command.extend([f"RTERM_UI_FONT={ui}", f"RTERM_FONT={grid}"])
        original = os.environ.copy()
        try:
            os.environ["FONTCONFIG_FILE"] = str(config)
            smoke.output = home
            smoke.session(home, [*command, app], False, False, sample)
        finally:
            os.environ.clear()
            os.environ.update(original)
    return pixels


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("terminal", type=Path)
    app = parser.parse_args().terminal.absolute()
    first = render(app, "DejaVu Serif", "DejaVu Sans Mono")
    direct = render(app, "DejaVu Serif", "DejaVu Sans Mono", explicit=True)
    second = render(app, "Cantarell", "DejaVu Sans")
    assert first == direct, "Fontconfig aliases differ from explicit families"
    assert all(a != b for a, b in zip(first, second)), "A font change had no effect"
    print("Font aliases matched explicit families and changed both native crops.")
