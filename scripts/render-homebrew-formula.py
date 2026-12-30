#!/usr/bin/env python3
"""Render Homebrew formulae for jj-harness prod and beta release channels.

Usage:
  # Detect channel metadata from a SemVer tag (used by GitHub Actions):
  python3 scripts/render-homebrew-formula.py --detect-channel v0.1.0-beta.1

  # Render a formula from a release tag and SHA256SUMS.txt file:
  python3 scripts/render-homebrew-formula.py \
      --tag v0.1.0 \
      --checksums SHA256SUMS.txt \
      --output Formula/jj-harness.rb
"""

from __future__ import annotations

import argparse
import json
import pathlib
import re
import sys

DEFAULT_REPO = "josuejacobs/jjharness"

PROD_TAG_RE = re.compile(r"^v(\d+\.\d+\.\d+)$")
BETA_TAG_RE = re.compile(r"^v(\d+\.\d+\.\d+-beta\.\d+)$")
PRERELEASE_TAG_RE = re.compile(r"^v(\d+\.\d+\.\d+-[0-9A-Za-z.-]+)$")
SHA256_RE = re.compile(r"^[0-9a-f]{64}$")

REQUIRED_TARGETS = (
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "aarch64-unknown-linux-musl",
    "x86_64-unknown-linux-musl",
)


def classify_tag(tag: str) -> dict[str, object]:
    """Classify a Git release tag into channel, version, prerelease, and formula path."""
    if match := PROD_TAG_RE.match(tag):
        return {
            "tag": tag,
            "version": match.group(1),
            "is_prerelease": False,
            "channel": "prod",
            "formula_path": "Formula/jj-harness.rb",
        }
    if match := BETA_TAG_RE.match(tag):
        return {
            "tag": tag,
            "version": match.group(1),
            "is_prerelease": True,
            "channel": "beta",
            "formula_path": "Formula/jj-harness-beta.rb",
        }
    if match := PRERELEASE_TAG_RE.match(tag):
        return {
            "tag": tag,
            "version": match.group(1),
            "is_prerelease": True,
            "channel": "none",
            "formula_path": "",
        }
    raise ValueError(
        f"Unsupported tag {tag!r}: expected SemVer tag like v0.1.0, v0.1.0-beta.1, or v0.1.0-alpha.1"
    )


def parse_checksums(checksums_text: str, tag: str) -> dict[str, str]:
    """Parse SHA256SUMS.txt and return target -> sha256 for all required targets."""
    by_filename: dict[str, str] = {}
    for line_no, raw_line in enumerate(checksums_text.splitlines(), start=1):
        line = raw_line.strip()
        if not line:
            continue
        parts = line.split()
        if len(parts) != 2:
            raise ValueError(f"Malformed checksum line {line_no}: {raw_line!r}")
        digest, filename = parts[0].lower(), parts[1].lstrip("*")
        if not SHA256_RE.match(digest):
            raise ValueError(f"Invalid SHA-256 digest on line {line_no}: {digest!r}")
        by_filename[pathlib.PurePosixPath(filename).name] = digest

    result: dict[str, str] = {}
    missing: list[str] = []
    for target in REQUIRED_TARGETS:
        expected_file = f"jj-harness-{tag}-{target}.tar.gz"
        if expected_file not in by_filename:
            missing.append(expected_file)
        else:
            result[target] = by_filename[expected_file]

    if missing:
        raise ValueError(f"Missing required release archive checksums: {', '.join(missing)}")
    return result


def render_formula(tag: str, checksums: dict[str, str], repo: str = DEFAULT_REPO, channel: str | None = None) -> str:
    """Render Formula/jj-harness.rb (prod) or Formula/jj-harness-beta.rb (beta)."""
    info = classify_tag(tag)
    resolved_channel = channel or str(info["channel"])
    version = str(info["version"])

    if resolved_channel not in {"prod", "beta"}:
        raise ValueError(
            f"Tag {tag!r} maps to channel {resolved_channel!r}; only 'prod' and 'beta' render Homebrew formulae"
        )

    for target in REQUIRED_TARGETS:
        digest = checksums.get(target, "")
        if not SHA256_RE.match(digest):
            raise ValueError(f"Missing or invalid SHA-256 for target {target!r}")

    base_url = f"https://github.com/{repo}/releases/download/{tag}"

    if resolved_channel == "prod":
        class_name = "JjHarness"
        desc = "Minimal, modular Rust AI coding agent harness"
        bin_name = "jj-harness"
        install_block = (
            '  def install\n'
            '    bin.install "jj-harness"\n'
            '    generate_completions_from_executable(bin/"jj-harness", "--completions")\n'
            '  end'
        )
    else:
        class_name = "JjHarnessBeta"
        desc = "Minimal, modular Rust AI coding agent harness (beta channel)"
        bin_name = "jj-harness-beta"
        install_block = (
            '  def install\n'
            '    bin.install "jj-harness" => "jj-harness-beta"\n'
            '    generate_completions_from_executable(\n'
            '      bin/"jj-harness-beta",\n'
            '      "--completions",\n'
            '      base_name: "jj-harness-beta",\n'
            '    )\n'
            '  end'
        )

    return f'''class {class_name} < Formula
  desc "{desc}"
  homepage "https://github.com/{repo}"
  version "{version}"
  license "MIT"

  on_macos do
    on_arm do
      url "{base_url}/jj-harness-{tag}-aarch64-apple-darwin.tar.gz"
      sha256 "{checksums['aarch64-apple-darwin']}"
    end

    on_intel do
      url "{base_url}/jj-harness-{tag}-x86_64-apple-darwin.tar.gz"
      sha256 "{checksums['x86_64-apple-darwin']}"
    end
  end

  on_linux do
    on_arm do
      url "{base_url}/jj-harness-{tag}-aarch64-unknown-linux-musl.tar.gz"
      sha256 "{checksums['aarch64-unknown-linux-musl']}"
    end

    on_intel do
      url "{base_url}/jj-harness-{tag}-x86_64-unknown-linux-musl.tar.gz"
      sha256 "{checksums['x86_64-unknown-linux-musl']}"
    end
  end

{install_block}

  test do
    assert_match version.to_s, shell_output("#{{bin}}/{bin_name} --version")
    output = shell_output(
      "JJ_HARNESS_SESSIONS_DIR=#{{testpath}}/sessions " \\
      "JJ_HARNESS_LOG_FILE=#{{testpath}}/test.log " \\
      "#{{bin}}/{bin_name} --list-sessions",
    )
    assert_match "No saved sessions.", output
  end
end
'''


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Render Homebrew formulae for jj-harness releases.")
    parser.add_argument(
        "--detect-channel",
        metavar="TAG",
        help="Classify a SemVer tag and print JSON metadata (version, is_prerelease, channel, formula_path).",
    )
    parser.add_argument("--tag", help="Release Git tag (e.g. v0.1.0 or v0.1.0-beta.1).")
    parser.add_argument("--checksums", type=pathlib.Path, help="Path to SHA256SUMS.txt.")
    parser.add_argument("--channel", choices=("prod", "beta"), help="Optional channel override.")
    parser.add_argument("--repo", default=DEFAULT_REPO, help=f"GitHub owner/repo (default: {DEFAULT_REPO}).")
    parser.add_argument("--output", type=pathlib.Path, help="Write rendered formula to this path instead of stdout.")
    args = parser.parse_args(argv)

    if args.detect_channel:
        print(json.dumps(classify_tag(args.detect_channel)))
        return 0

    if not args.tag or not args.checksums:
        parser.error("--tag and --checksums are required unless --detect-channel is used")

    checksums = parse_checksums(args.checksums.read_text(encoding="utf-8"), args.tag)
    rendered = render_formula(args.tag, checksums, repo=args.repo, channel=args.channel)

    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(rendered, encoding="utf-8")
    else:
        sys.stdout.write(rendered)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
