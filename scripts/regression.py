#!/usr/bin/env python3
"""Unified regression runner for rterm.

Runs fmt / clippy / test / smoke cases. Offline: no network access.
Stdlib only. Invoke with:
    nix develop .#smoke -c python3 scripts/regression.py [options]

Smoke steps default to the smoke dev shell (sway, grim, fish, nu).
Use --no-nix to run bare tools from PATH instead.

Usage:
    python3 scripts/regression.py [--dry-run] [--suite LIST] [--smoke-mode MODES]
        [--timeout SECONDS] [--keep] [--no-nix] [--list]

Suites: fmt, clippy, test, smoke (comma list, or `all`).
Smoke modes: accept (default), profile, targets, workspace, split-button,
transfer, restore, quick, exit, launch-error, command-state, frost, keys,
links, graphics, drops, ligatures, hypr, ime, fish, nu.

The smoke suite first builds the client with `cargo build --locked`. The
binary path is absolute and taken from CARGO_TARGET_DIR (default `target`).
Every smoke case writes captures and logs to a fresh new directory.
"""

from __future__ import annotations

import argparse
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

SMOKE_MODES = {
    "accept": [],
    "profile": ["--profile"],
    "targets": ["--targets"],
    "workspace": ["--workspace"],
    "split-button": ["--split-button"],
    "transfer": ["--transfer"],
    "restore": ["--restore"],
    "quick": ["--quick"],
    "exit": ["--exit"],
    "launch-error": ["--launch-error"],
    "command-state": ["--command-state"],
    "frost": ["--frost"],
    "keys": ["--keys"],
    "links": ["--links"],
    "graphics": ["--graphics"],
    "drops": ["--drops"],
    "ligatures": ["--ligatures"],
    "hypr": ["--hypr"],
    "ime": ["--ime"],
    "fish": ["--fish"],
    "nu": ["--nu"],
}

SUITES = ("fmt", "clippy", "test", "smoke")
DEFAULT_TIMEOUT = 600
TAIL_LINES = 40


@dataclass
class Step:
    name: str
    suite: str
    command: list[str]
    timeout: int
    shell: str  # "cargo" | "smoke"
    mode: str = ""
    env: dict | None = None


def parse_smoke_mode(raw: str) -> str:
    """Normalize a mode, accepting hyphens, underscores and leading dashes."""
    mode = raw.strip().lstrip("-").replace("_", "-")
    if mode not in SMOKE_MODES:
        raise ValueError(
            f"unknown smoke mode '{raw}' (known: {', '.join(sorted(SMOKE_MODES))})"
        )
    return mode


def normalize_suites(raw: str) -> list[str]:
    if raw.strip().lower() == "all":
        return list(SUITES)
    suites = []
    for item in raw.split(","):
        item = item.strip()
        if not item:
            continue
        if item not in SUITES:
            raise ValueError(
                f"unknown suite '{item}' (known: {', '.join(SUITES)}, all)"
            )
        if item not in suites:
            suites.append(item)
    if not suites:
        raise ValueError("no suites selected")
    return suites


def normalize_smoke_modes(raw: str) -> list[str]:
    modes = []
    for item in raw.split(","):
        item = item.strip()
        if not item:
            continue
        mode = parse_smoke_mode(item)
        if mode not in modes:
            modes.append(mode)
    if not modes:
        raise ValueError("no smoke modes selected")
    return modes


def cargo_env(base: dict) -> dict:
    env = dict(base)
    env["CARGO_PROFILE_DEV_DEBUG"] = "0"
    env["CARGO_PROFILE_TEST_DEBUG"] = "0"
    env["CARGO_BUILD_JOBS"] = "3"
    return env


def target_dir() -> str:
    return os.environ.get("CARGO_TARGET_DIR", "target")


def binary_path() -> str:
    return os.path.abspath(os.path.join(ROOT, target_dir(), "debug", "rterm"))


def nix_prefix(kind: str, args) -> list[str]:
    """Prefix with nix develop when a dev shell is needed.

    Skipped when --no-nix is set or when already inside a nix shell.
    Smoke steps use the smoke dev shell; cargo steps use the default one.
    """
    if args.no_nix:
        return []
    if os.environ.get("IN_NIX_SHELL"):
        return []
    if kind == "smoke":
        return ["nix", "develop", ".#smoke", "-c"]
    return ["nix", "develop", "-c"]


def build_plan(args) -> list[Step]:
    steps = []
    suites = normalize_suites(args.suite)
    binary = binary_path()
    for suite in suites:
        if suite == "fmt":
            steps.append(
                Step(
                    name="cargo fmt",
                    suite="fmt",
                    command=nix_prefix("cargo", args)
                    + ["cargo", "fmt", "--all", "--", "--check"],
                    timeout=args.timeout,
                    shell="cargo",
                    env=cargo_env(os.environ),
                )
            )
        elif suite == "clippy":
            steps.append(
                Step(
                    name="cargo clippy",
                    suite="clippy",
                    command=nix_prefix("cargo", args)
                    + [
                        "cargo",
                        "clippy",
                        "--workspace",
                        "--all-targets",
                        "--locked",
                        "--",
                        "-D",
                        "warnings",
                    ],
                    timeout=args.timeout,
                    shell="cargo",
                    env=cargo_env(os.environ),
                )
            )
        elif suite == "test":
            steps.append(
                Step(
                    name="cargo test",
                    suite="test",
                    command=nix_prefix("cargo", args)
                    + ["cargo", "test", "--workspace", "--locked"],
                    timeout=args.timeout,
                    shell="cargo",
                    env=cargo_env(os.environ),
                )
            )
        elif suite == "smoke":
            modes = normalize_smoke_modes(args.smoke_mode)
            steps.append(
                Step(
                    name="cargo build (smoke)",
                    suite="smoke",
                    command=nix_prefix("cargo", args)
                    + ["cargo", "build", "--locked"],
                    timeout=args.timeout,
                    shell="cargo",
                    env=cargo_env(os.environ),
                )
            )
            for mode in modes:
                flag = SMOKE_MODES[mode]
                steps.append(
                    Step(
                        name=f"smoke:{mode}",
                        suite="smoke",
                        mode=mode,
                        command=nix_prefix("smoke", args)
                        + [
                            "python3",
                            "scripts/smoke.py",
                            *flag,
                            "CAPTURES",
                            binary,
                        ],
                        timeout=args.timeout,
                        shell="smoke",
                        env=dict(os.environ),
                    )
                )
    return steps


def fresh_outdir(step) -> str:
    prefix = f"rterm-{step.suite}-{step.mode or 'cargo'}-"
    return tempfile.mkdtemp(prefix=prefix)


def run_step(step, keep=False, dry_run=False) -> int:
    if dry_run:
        print(f"[DRY-RUN] {step.name}:")
        print(f"          {shlex.join(step.command)}")
        print(
            f"          timeout: {step.timeout}s; fresh dir prefix "
            f"rterm-{step.suite}-{step.mode or 'cargo'}-* (kept on failure)"
        )
        return 0
    outdir = fresh_outdir(step)
    command = list(step.command)
    if step.shell == "smoke":
        captures = os.path.join(outdir, "captures")
        if not os.path.exists(binary_path()):
            print(f"[FAIL] {step.name}: client binary missing: {binary_path()}")
            print("       build it first (cargo build --locked),")
            print("       then pass CARGO_TARGET_DIR if it is not at ./target")
            print(f"       output: {outdir}")
            return 1
        command = [captures if part == "CAPTURES" else part for part in command]
    log_file = os.path.join(outdir, "log.txt")
    env = step.env if step.env is not None else dict(os.environ)
    start = time.time()
    timed_out = False
    exit_code = None
    output = b""
    try:
        proc = subprocess.run(
            command,
            cwd=ROOT,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=step.timeout,
        )
        exit_code = proc.returncode
        output = proc.stdout or b""
    except subprocess.TimeoutExpired as exc:
        timed_out = True
        output = (
            exc.stdout
            if isinstance(exc.stdout, bytes)
            else str(exc.stdout or "").encode()
        )
    except OSError as exc:
        exit_code = None
        output = str(exc).encode()
    elapsed = time.time() - start
    with open(log_file, "wb") as fh:
        fh.write(output)
    text = output.decode("utf-8", "replace")
    lines = text.splitlines()
    tail = "\n".join(lines[-TAIL_LINES:]) if lines else "(no output)"
    if timed_out:
        reason = f"timeout after {step.timeout}s"
        ok = False
    elif exit_code is None:
        reason = "command failed to start"
        ok = False
    elif exit_code == 0:
        reason = "ok"
        ok = True
    else:
        reason = f"exit code {exit_code}"
        ok = False
    if ok:
        print(f"[PASS] {step.name} ({elapsed:.1f}s)")
        if not keep:
            shutil.rmtree(outdir, ignore_errors=True)
    else:
        print(f"[FAIL] {step.name}: {reason} ({elapsed:.1f}s)")
        print(f"       command: {shlex.join(command)}")
        print(f"       output: {log_file}")
        print(f"       output kept: {outdir}")
        print("       tail:")
        print("\n".join("          " + line for line in tail.splitlines()))
    return 0 if ok else 1


def run_steps(steps, keep=False, dry_run=False) -> int:
    total = 0
    for step in steps:
        total += run_step(step, keep=keep, dry_run=dry_run)
    return total


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Unified regression runner for rterm (fmt, clippy, test, smoke modes).",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog="Suites: " + ", ".join(SUITES)
        + " (comma list, or `all`). "
        + "Smoke modes: " + ", ".join(sorted(SMOKE_MODES)),
    )
    parser.add_argument(
        "--suite",
        "-s",
        default="all",
        metavar="LIST",
        help="comma list of suites to run: fmt, clippy, test, smoke (default: all)",
    )
    parser.add_argument(
        "--smoke-mode",
        "-m",
        default="accept",
        metavar="MODES",
        help="comma list of smoke.py modes, flags or names (default: accept)",
    )
    parser.add_argument(
        "--timeout",
        "-t",
        type=int,
        default=DEFAULT_TIMEOUT,
        metavar="SECONDS",
        help=f"per-case timeout in seconds (default: {DEFAULT_TIMEOUT})",
    )
    parser.add_argument(
        "--dry-run",
        "-n",
        action="store_true",
        help="print planned cases without running anything",
    )
    parser.add_argument(
        "--keep",
        action="store_true",
        help="keep fresh per-case output directories even on success",
    )
    parser.add_argument(
        "--no-nix",
        action="store_true",
        help="do not prefix commands with nix develop (use bare tools)",
    )
    parser.add_argument(
        "--list",
        action="store_true",
        help="list the available suites and smoke modes, then exit",
    )
    return parser


def main(argv=None) -> int:
    args = build_parser().parse_args(argv)
    if args.list:
        print("suites: " + ", ".join(SUITES) + " (comma list, or `all`)")
        print("smoke modes: " + ", ".join(sorted(SMOKE_MODES)))
        return 0
    try:
        steps = build_plan(args)
    except ValueError as exc:
        print(f"regression: {exc}", file=sys.stderr)
        return 2
    os.chdir(ROOT)
    print(f"regression: {len(steps)} case(s)")
    failures = run_steps(steps, keep=args.keep, dry_run=args.dry_run)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
