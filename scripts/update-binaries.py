#!/usr/bin/env python3
"""Backfill `main.binaries` in plugins/unreal-angelscript/plugin.json.

Two modes:

  # From a local binaries-manifest.json (written by the Release workflow)
  python3 scripts/update-binaries.py --manifest path/to/binaries-manifest.json

  # From a GitHub Release (downloads the manifest, or falls back to hashing the ZIPs)
  python3 scripts/update-binaries.py --repo fengling375/winc-unreal-angelscript --tag v0.1.0

Only the Python standard library is used.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
import urllib.error
import urllib.request
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
PLUGIN_JSON = REPO_ROOT / "plugins" / "unreal-angelscript" / "plugin.json"
DEFAULT_MANIFEST_NAME = "binaries-manifest.json"
TARGETS = ("macos-arm64", "macos-x64", "windows-arm64", "windows-x64")
URL_PATTERN = re.compile(
    r"^https://github\.com/[0-9A-Za-z-]+/[0-9A-Za-z._-]+/releases/download/"
    r"[0-9A-Za-z._-]+/[0-9A-Za-z._-]+\.zip$"
)
SHA256_PATTERN = re.compile(r"^[0-9a-f]{64}$")
MAX_SIZE = 268435456  # 268 MiB, same upper bound as the registry schema.


def fail(message: str) -> None:
    print(f"error: {message}", file=sys.stderr)
    raise SystemExit(1)


def check_target(target: str) -> dict[str, object]:
    if not isinstance(target, dict):
        fail("binary entry must be an object with url, sha256 and size")
    url = target.get("url")
    sha256 = target.get("sha256")
    size = target.get("size")
    if not isinstance(url, str) or not URL_PATTERN.match(url):
        fail(f"invalid url: {url!r}")
    if not isinstance(sha256, str) or not SHA256_PATTERN.match(sha256):
        fail(f"invalid sha256 (expected 64 lowercase hex chars): {sha256!r}")
    if type(size) is not int or size <= 0 or size > MAX_SIZE:
        fail(f"invalid size (expected positive integer <= {MAX_SIZE}): {size!r}")
    return {"url": url, "sha256": sha256, "size": size}


def from_manifest_document(document: object) -> dict[str, dict[str, object]]:
    """Accept `{ "binaries": {...} }` or a bare `{ "macos-arm64": {...}, ... }` mapping."""
    if not isinstance(document, dict):
        fail("manifest must be a JSON object")
    source = document.get("binaries", document)
    if not isinstance(source, dict):
        fail("manifest 'binaries' must be a JSON object")
    missing = [t for t in TARGETS if t not in source]
    if missing:
        fail("manifest is missing binaries for: " + ", ".join(missing))
    return {t: check_target(source[t]) for t in TARGETS}


def fetch(url: str, timeout: float = 30.0) -> bytes:
    request = urllib.request.Request(url, headers={"User-Agent": "winc-unreal-angelscript-update-binaries"})
    try:
        with urllib.request.urlopen(request, timeout=timeout) as response:
            return response.read()
    except urllib.error.HTTPError as exc:
        fail(f"GET {url} failed: HTTP {exc.code}")
    except urllib.error.URLError as exc:
        fail(f"GET {url} failed: {exc.reason}")
    raise AssertionError("unreachable")


def from_github_release(repo: str, tag: str) -> dict[str, dict[str, object]]:
    if not re.fullmatch(r"[0-9A-Za-z-]+/[0-9A-Za-z._-]+", repo):
        fail(f"invalid --repo (expected owner/name): {repo!r}")
    if not re.fullmatch(r"[0-9A-Za-z._-]+", tag):
        fail(f"invalid --tag: {tag!r}")
    base = f"https://github.com/{repo}/releases/download/{tag}"
    manifest_url = f"{base}/{DEFAULT_MANIFEST_NAME}"
    try:
        document = json.loads(fetch(manifest_url).decode("utf-8"))
    except json.JSONDecodeError as exc:
        fail(f"{manifest_url} is not valid JSON: {exc}")
    else:
        binaries = from_manifest_document(document)
        # Guard against a manifest that points at a different release/repository.
        expected_prefix = f"https://github.com/{repo}/releases/download/{tag}/"
        for target_name, entry in binaries.items():
            if not entry["url"].startswith(expected_prefix):
                fail(f"manifest url for {target_name} is outside {base}: {entry['url']}")
        print(f"Read {manifest_url}")
        return binaries

    print(f"No {DEFAULT_MANIFEST_NAME} in {tag}; hashing the ZIP archives directly", file=sys.stderr)
    binaries = {}
    for target_name in TARGETS:
        url = f"{base}/unreal-angelscript-{target_name}.zip"
        data = fetch(url, timeout=120.0)
        binaries[target_name] = check_target(
            {
                "url": url,
                "sha256": hashlib.sha256(data).hexdigest(),
                "size": len(data),
            }
        )
        print(f"Read {url} ({len(data)} bytes)")
    return binaries


def write_plugin_json(manifest_path: Path, binaries: dict[str, dict[str, object]]) -> None:
    text = manifest_path.read_text(encoding="utf-8")
    manifest = json.loads(text)
    if not isinstance(manifest, dict) or not isinstance(manifest.get("main"), dict):
        fail(f"{manifest_path} has no 'main' object")
    manifest["main"]["binaries"] = {t: binaries[t] for t in TARGETS}
    indent = detect_indent(text)
    formatted = json.dumps(manifest, indent=indent, ensure_ascii=False) + "\n"
    manifest_path.write_text(formatted, encoding="utf-8")
    try:
        shown = manifest_path.resolve().relative_to(REPO_ROOT)
    except ValueError:
        shown = manifest_path
    print(f"Updated {shown}")


def detect_indent(text: str) -> int:
    for line in text.splitlines()[1:]:
        stripped = line.lstrip(" ")
        if stripped and len(line) - len(stripped) > 0:
            return len(line) - len(stripped)
    return 2


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--manifest", type=Path, help="Path to a local binaries-manifest.json")
    source.add_argument("--repo", help="GitHub repository, e.g. fengling375/winc-unreal-angelscript")
    parser.add_argument("--tag", help="Release tag, e.g. v0.1.0 (required with --repo)")
    parser.add_argument(
        "--plugin-json",
        type=Path,
        default=PLUGIN_JSON,
        help=f"Plugin manifest to update (default: {PLUGIN_JSON})",
    )
    args = parser.parse_args(argv)

    if args.manifest is not None:
        try:
            document = json.loads(args.manifest.read_text(encoding="utf-8"))
        except OSError as exc:
            fail(f"cannot read {args.manifest}: {exc}")
        except json.JSONDecodeError as exc:
            fail(f"{args.manifest} is not valid JSON: {exc}")
        binaries = from_manifest_document(document)
    else:
        if not args.tag:
            parser.error("--repo requires --tag")
        binaries = from_github_release(args.repo, args.tag)

    write_plugin_json(args.plugin_json, binaries)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
