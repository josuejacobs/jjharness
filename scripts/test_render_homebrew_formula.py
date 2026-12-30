#!/usr/bin/env python3
"""Unit tests for scripts/render-homebrew-formula.py."""

from __future__ import annotations

import importlib.util
import pathlib
import tempfile
import unittest

SCRIPT_PATH = pathlib.Path(__file__).with_name("render-homebrew-formula.py")
SPEC = importlib.util.spec_from_file_location("render_homebrew_formula", SCRIPT_PATH)
assert SPEC is not None and SPEC.loader is not None
MOD = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MOD)


def sample_checksums_text(tag: str) -> str:
    return "\n".join(
        [
            f"{'a' * 64}  jj-harness-{tag}-aarch64-apple-darwin.tar.gz",
            f"{'b' * 64}  jj-harness-{tag}-x86_64-apple-darwin.tar.gz",
            f"{'c' * 64}  jj-harness-{tag}-aarch64-unknown-linux-musl.tar.gz",
            f"{'d' * 64}  jj-harness-{tag}-x86_64-unknown-linux-musl.tar.gz",
        ]
    ) + "\n"


class RenderHomebrewFormulaTests(unittest.TestCase):
    def test_classify_tag_routes_prod_beta_alpha_and_rejects_invalid(self) -> None:
        self.assertEqual(
            MOD.classify_tag("v0.1.0"),
            {
                "tag": "v0.1.0",
                "version": "0.1.0",
                "is_prerelease": False,
                "channel": "prod",
                "formula_path": "Formula/jj-harness.rb",
            },
        )
        self.assertEqual(
            MOD.classify_tag("v0.1.0-beta.1"),
            {
                "tag": "v0.1.0-beta.1",
                "version": "0.1.0-beta.1",
                "is_prerelease": True,
                "channel": "beta",
                "formula_path": "Formula/jj-harness-beta.rb",
            },
        )
        self.assertEqual(
            MOD.classify_tag("v0.1.0-alpha.2"),
            {
                "tag": "v0.1.0-alpha.2",
                "version": "0.1.0-alpha.2",
                "is_prerelease": True,
                "channel": "none",
                "formula_path": "",
            },
        )
        with self.assertRaises(ValueError):
            MOD.classify_tag("0.1.0")

    def test_render_prod_formula(self) -> None:
        checksums = MOD.parse_checksums(sample_checksums_text("v0.1.0"), "v0.1.0")
        formula = MOD.render_formula("v0.1.0", checksums)
        self.assertIn("class JjHarness < Formula", formula)
        self.assertNotIn('version "0.1.0"', formula)
        self.assertIn("releases/download/v0.1.0/jj-harness-v0.1.0-aarch64-apple-darwin.tar.gz", formula)
        self.assertIn('homepage "https://github.com/josuejacobs/jjharness"', formula)
        self.assertIn('bin.install "jj-harness"', formula)
        self.assertIn('bin/"jj-harness"', formula)
        self.assertIn(f'sha256 "{"a" * 64}"', formula)
        self.assertIn(f'sha256 "{"d" * 64}"', formula)
        self.assertIn("#{bin}/jj-harness --list-sessions", formula)

    def test_render_beta_formula_installs_side_by_side(self) -> None:
        checksums = MOD.parse_checksums(sample_checksums_text("v0.1.0-beta.1"), "v0.1.0-beta.1")
        formula = MOD.render_formula("v0.1.0-beta.1", checksums)
        self.assertIn("class JjHarnessBeta < Formula", formula)
        self.assertNotIn('version "0.1.0-beta.1"', formula)
        self.assertIn(
            "releases/download/v0.1.0-beta.1/jj-harness-v0.1.0-beta.1-aarch64-apple-darwin.tar.gz",
            formula,
        )
        self.assertIn('bin.install "jj-harness" => "jj-harness-beta"', formula)
        self.assertIn('base_name: "jj-harness-beta"', formula)
        self.assertIn("#{bin}/jj-harness-beta --version", formula)
        self.assertIn("#{bin}/jj-harness-beta --list-sessions", formula)

    def test_alpha_tag_cannot_render_homebrew_formula(self) -> None:
        checksums = MOD.parse_checksums(sample_checksums_text("v0.1.0-alpha.1"), "v0.1.0-alpha.1")
        with self.assertRaises(ValueError):
            MOD.render_formula("v0.1.0-alpha.1", checksums)

    def test_missing_target_checksum_fails(self) -> None:
        incomplete = f"{'a' * 64}  jj-harness-v0.1.0-aarch64-apple-darwin.tar.gz\n"
        with self.assertRaises(ValueError):
            MOD.parse_checksums(incomplete, "v0.1.0")

    def test_cli_writes_output_file(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = pathlib.Path(tmp)
            sums_file = tmp_path / "SHA256SUMS.txt"
            out_file = tmp_path / "Formula" / "jj-harness-beta.rb"
            sums_file.write_text(sample_checksums_text("v0.2.0-beta.3"), encoding="utf-8")
            rc = MOD.main(["--tag", "v0.2.0-beta.3", "--checksums", str(sums_file), "--output", str(out_file)])
            self.assertEqual(rc, 0)
            self.assertTrue(out_file.exists())
            self.assertIn("jj-harness-v0.2.0-beta.3-aarch64-apple-darwin.tar.gz", out_file.read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
