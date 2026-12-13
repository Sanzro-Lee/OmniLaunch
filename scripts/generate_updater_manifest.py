#!/usr/bin/env python3
"""Create the signed Tauri updater manifest for the current GitHub release."""
from __future__ import annotations

import json
import os
import sys
from datetime import datetime, timezone
from pathlib import Path


def entry(dist: Path, filename: str, target: str, tag: str, repo: str) -> tuple[str, dict[str, str]]:
    artifact = dist / filename
    signature = dist / f"{filename}.sig"
    if not artifact.is_file() or not signature.is_file():
        raise SystemExit(f"Missing signed updater artifact: {artifact} and {signature}")
    url = f"https://github.com/{repo}/releases/download/{tag}/{filename}"
    value = signature.read_text(encoding="utf-8").strip()
    if not value or not artifact.stat().st_size:
        raise SystemExit(f"Empty updater asset or signature: {filename}")
    return target, {"signature": value, "url": url}


def main() -> None:
    if len(sys.argv) != 3:
        raise SystemExit("usage: generate_updater_manifest.py <dist-dir> <version>")
    dist = Path(sys.argv[1])
    version = sys.argv[2]
    repo = os.environ.get("GITHUB_REPOSITORY", "Sanzro-Lee/OmniLaunch")
    tag = f"v{version}"
    platforms = dict([
        entry(dist, "OmniLaunch-windows-x86_64-nsis.exe", "windows-x86_64-nsis", tag, repo),
        entry(dist, "OmniLaunch-darwin-aarch64.app.tar.gz", "darwin-aarch64-app", tag, repo),
    ])
    # package_macos.sh assembles the .app from cargo build. Without a
    # Tauri bundle marker the updater requests the OS-architecture key.
    platforms["darwin-aarch64"] = platforms["darwin-aarch64-app"]
    manifest = {
        "version": version,
        "notes": f"OmniLaunch {version}",
        "pub_date": datetime.now(timezone.utc).isoformat(),
        "platforms": platforms,
    }
    (dist / "latest.json").write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
