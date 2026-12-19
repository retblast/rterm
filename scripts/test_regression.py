#!/usr/bin/env python3
"""Unit tests for scripts/regression.py.

Run: python3 scripts/test_regression.py
Stdlib only.
"""

from __future__ import annotations

import io
import os
import sys
import tempfile
import time
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))

import regression


def parse(argv: list[str]):
    return regression.build_parser().parse_args(argv)


def capture(func, *argv, **kwargs):
    out, err = io.StringIO(), io.StringIO()
    with redirect_stdout(out), redirect_stderr(err):
        rc = func(*argv, **kwargs)
    return rc, out.getvalue(), err.getvalue()


class TestSmokeModes(unittest.TestCase):
    def test_all_flags_are_hyphenated(self):
        for mode, flags in regression.SMOKE_MODES.items():
            for flag in flags:
                self.assertTrue(flag.startswith("--"), f"{mode}: {flag}")
                self.assertNotIn("_", flag, f"{mode}: {flag}")

    def test_hyphenated_modes_have_hyphen_flags(self):
        self.assertEqual(regression.SMOKE_MODES["split-button"], ["--split-button"])
        self.assertEqual(regression.SMOKE_MODES["launch-error"], ["--launch-error"])
        self.assertEqual(regression.SMOKE_MODES["command-state"], ["--command-state"])

    def test_fish_nu_ime_modes_are_present(self):
        self.assertEqual(regression.SMOKE_MODES["fish"], ["--fish"])
        self.assertEqual(regression.SMOKE_MODES["nu"], ["--nu"])
        self.assertEqual(regression.SMOKE_MODES["ime"], ["--ime"])

    def test_mode_normalization_accepts_hyphens_underscores_and_dashes(self):
        self.assertEqual(regression.parse_smoke_mode("command-state"), "command-state")
        self.assertEqual(regression.parse_smoke_mode("command_state"), "command-state")
        self.assertEqual(regression.parse_smoke_mode("--command-state"), "command-state")
        self.assertEqual(regression.parse_smoke_mode("fish"), "fish")


class TestPlanSelection(unittest.TestCase):
    def test_fmt_only_selects_one_cargo_step(self):
        with patch.dict(os.environ, {}, clear=True):
            steps = regression.build_plan(parse(["--suite", "fmt"]))
        self.assertEqual([s.suite for s in steps], ["fmt"])
        self.assertEqual(steps[0].command[:4], ["nix", "develop", "-c", "cargo"])

    def test_all_selects_fmt_clippy_test_build_and_smoke_accept(self):
        with patch.dict(os.environ, {}, clear=True):
            steps = regression.build_plan(parse(["--suite", "all"]))
        names = [s.name for s in steps]
        self.assertEqual(
            names,
            ["cargo fmt", "cargo clippy", "cargo test", "cargo build (smoke)", "smoke:accept"],
        )

    def test_smoke_mode_selection_builds_one_step_per_mode(self):
        with patch.dict(os.environ, {}, clear=True):
            steps = regression.build_plan(
                parse(["--suite", "smoke", "--smoke-mode", "fish,nu,ime"])
            )
        self.assertEqual([s.mode for s in steps[1:]], ["fish", "nu", "ime"])
        for mode, step in zip(["fish", "nu", "ime"], steps[1:]):
            flag = regression.SMOKE_MODES[mode][0]
            self.assertIn(flag, step.command)
            self.assertIn("scripts/smoke.py", step.command)
            self.assertTrue(step.name.startswith("smoke:"))

    def test_smoke_step_carries_an_absolute_binary_argument(self):
        with patch.dict(os.environ, {}, clear=True):
            steps = regression.build_plan(parse(["--suite", "smoke", "--smoke-mode", "fish"]))
        binary = steps[-1].command[-1]
        self.assertTrue(os.path.isabs(binary), binary)
        self.assertTrue(binary.endswith(os.path.join("debug", "rterm")))

    def test_smoke_step_uses_the_smoke_dev_shell_by_default(self):
        with patch.dict(os.environ, {}, clear=True):
            steps = regression.build_plan(parse(["--suite", "smoke", "--smoke-mode", "fish"]))
        self.assertEqual(
            steps[-1].command[:4], ["nix", "develop", ".#smoke", "-c"]
        )

    def test_no_nix_prefix_goes_bare(self):
        with patch.dict(os.environ, {}, clear=True):
            steps = regression.build_plan(
                parse(["--suite", "smoke", "--smoke-mode", "fish", "--no-nix"])
            )
        self.assertEqual(steps[-1].command[:2], ["python3", "scripts/smoke.py"])

    def test_unknown_suite_is_rejected_without_running(self):
        rc, _, err = capture(regression.main, ["--suite", "bogus"])
        self.assertEqual(rc, 2)
        self.assertIn("bogus", err)

    def test_unknown_smoke_mode_is_rejected_without_running(self):
        rc, _, err = capture(
            regression.main, ["--suite", "smoke", "--smoke-mode", "bogus"]
        )
        self.assertEqual(rc, 2)
        self.assertIn("bogus", err)


class TestCargoEnv(unittest.TestCase):
    def test_cargo_env_pins_profile_and_jobs(self):
        env = regression.cargo_env({"UNRELATED": "x"})
        self.assertEqual(env["CARGO_PROFILE_DEV_DEBUG"], "0")
        self.assertEqual(env["CARGO_PROFILE_TEST_DEBUG"], "0")
        self.assertEqual(env["CARGO_BUILD_JOBS"], "3")
        self.assertEqual(env["UNRELATED"], "x")

    def test_target_dir_defaults_to_relative_target(self):
        with patch.dict(os.environ, {}, clear=True):
            self.assertEqual(regression.target_dir(), "target")

    def test_target_dir_inherits_environment(self):
        with patch.dict(os.environ, {"CARGO_TARGET_DIR": "/tmp/somewhere/target"}):
            self.assertEqual(regression.target_dir(), "/tmp/somewhere/target")

    def test_binary_path_is_absolute_and_target_dir_anchored(self):
        with patch.dict(os.environ, {}, clear=True):
            path = regression.binary_path()
        self.assertTrue(os.path.isabs(path))
        self.assertEqual(
            path,
            os.path.abspath(os.path.join(regression.ROOT, "target", "debug", "rterm")),
        )


class TestDryRun(unittest.TestCase):
    def test_dry_run_prints_planned_cases_without_running_or_creating(self):
        with patch.object(regression.tempfile, "mkdtemp", side_effect=AssertionError()):
            rc, out, _ = capture(
                regression.main, ["--dry-run", "--suite", "smoke", "--smoke-mode", "fish"]
            )
        self.assertEqual(rc, 0)
        self.assertIn("[DRY-RUN]", out)
        self.assertIn("--fish", out)
        self.assertIn("rterm-smoke-", out)

    def test_dry_run_lists_build_and_mode_steps(self):
        with patch.object(regression.tempfile, "mkdtemp", side_effect=AssertionError()):
            rc, out, _ = capture(regression.main, ["--dry-run", "--suite", "smoke", "--smoke-mode", "fish,nu,ime"])
        self.assertEqual(rc, 0)
        for name in ("cargo build (smoke)", "smoke:fish", "smoke:nu", "smoke:ime"):
            self.assertIn(name, out)


class TestRunStep(unittest.TestCase):
    def make_step(self, command, timeout=10, shell="cargo"):
        return regression.Step(
            name="case",
            suite="smoke" if shell == "smoke" else "fmt",
            command=command,
            timeout=timeout,
            shell=shell,
            mode="",
            env={},
        )

    def test_passing_step_returns_zero_and_cleans_its_dir(self):
        step = self.make_step(["sh", "-c", "exit 0"])
        with tempfile.TemporaryDirectory() as tmp:
            target = os.path.join(tmp, "out")
            with patch.object(regression.tempfile, "mkdtemp", return_value=target):
                os.makedirs(target, exist_ok=True)
                rc = regression.run_step(step)
            self.assertEqual(rc, 0)
            self.assertFalse(os.path.exists(target))

    def test_failing_step_returns_one_and_keeps_its_dir_and_log(self):
        step = self.make_step(["sh", "-c", "exit 1"])
        with tempfile.TemporaryDirectory() as tmp:
            target = os.path.join(tmp, "out")
            with patch.object(regression.tempfile, "mkdtemp", return_value=target):
                os.makedirs(target, exist_ok=True)
                rc, out, _ = capture(regression.run_step, step)
            self.assertEqual(rc, 1)
            self.assertIn("[FAIL]", out)
            self.assertTrue(os.path.exists(os.path.join(target, "log.txt")))

    def test_timeout_is_reported(self):
        step = self.make_step(["sh", "-c", "while :; do :; done"], timeout=1)
        with tempfile.TemporaryDirectory() as tmp:
            target = os.path.join(tmp, "out")
            with patch.object(regression.tempfile, "mkdtemp", return_value=target):
                os.makedirs(target, exist_ok=True)
                start = time.time()
                rc, out, _ = capture(regression.run_step, step)
                elapsed = time.time() - start
            self.assertEqual(rc, 1)
            self.assertIn("timeout", out)
            self.assertLess(elapsed, 5)

    def test_keep_flag_retains_the_dir_on_success(self):
        step = self.make_step(["sh", "-c", "exit 0"])
        with tempfile.TemporaryDirectory() as tmp:
            target = os.path.join(tmp, "out")
            with patch.object(regression.tempfile, "mkdtemp", return_value=target):
                os.makedirs(target, exist_ok=True)
                rc = regression.run_step(step, keep=True)
            self.assertEqual(rc, 0)
            self.assertTrue(os.path.exists(target))

    def test_missing_smoke_binary_fails_visibly(self):
        step = self.make_step(
            ["python3", "scripts/smoke.py", "--fish", "CAPTURES", "target/debug/missing-rterm"],
            shell="smoke",
        )
        with tempfile.TemporaryDirectory() as tmp:
            target = os.path.join(tmp, "out")
            with patch.object(regression.tempfile, "mkdtemp", return_value=target):
                os.makedirs(target, exist_ok=True)
                with patch.dict(os.environ, {"CARGO_TARGET_DIR": os.path.join(tmp, "nothing")}):
                    rc, out, _ = capture(regression.run_step, step)
            self.assertEqual(rc, 1)
            self.assertIn("client binary missing", out)


class TestMainFlow(unittest.TestCase):
    def test_list_prints_suites_and_succeeds(self):
        rc, out, _ = capture(regression.main, ["--list"])
        self.assertEqual(rc, 0)
        for suite in regression.SUITES:
            self.assertIn(suite, out)
        for mode in ("fish", "nu", "ime"):
            self.assertIn(mode, out)

    def test_full_dry_run_lists_all_cases(self):
        with patch.object(regression.tempfile, "mkdtemp", side_effect=AssertionError()):
            rc, out, _ = capture(regression.main, ["--dry-run"])
        self.assertEqual(rc, 0)
        for name in ("cargo fmt", "cargo clippy", "cargo test", "cargo build (smoke)", "smoke:accept"):
            self.assertIn(name, out)


if __name__ == "__main__":
    unittest.main()
