#!/usr/bin/env python3
"""Stage or package the ride-std bundle (bundle.json, *.wasm, and module ui/ assets)."""

from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import shutil
import zipfile
from pathlib import Path

MODULE_UI_SOURCES: dict[str, Path] = {
    "ride-std-persona": Path("crates/ride-std/ride-std-persona/ui"),
}


def collect_ui_files(root: Path, manifest: dict) -> list[tuple[Path, str]]:
    files: list[tuple[Path, str]] = []
    for mod in manifest.get("modules", []):
        ui = mod.get("ui")
        if not ui:
            continue
        mod_name = mod["name"]
        src_dir = root / MODULE_UI_SOURCES.get(
            mod_name, Path("crates/ride-std") / mod_name / "ui"
        )
        if not src_dir.is_dir():
            raise FileNotFoundError(f"missing ui directory for {mod_name}: {src_dir}")
        assets_rel = ui["assets"].strip("/")
        entry_rel = ui["entry"].lstrip("/")
        found_entry = False
        for file_path in sorted(src_dir.rglob("*")):
            if not file_path.is_file():
                continue
            rel = file_path.relative_to(src_dir).as_posix()
            arcname = f"{assets_rel}/{rel}"
            if arcname == entry_rel:
                found_entry = True
            files.append((file_path, arcname))
        if not found_entry:
            raise FileNotFoundError(
                f"ui.entry `{entry_rel}` for {mod_name} not found under {src_dir}"
            )
    return files


def stage_dir(root: Path, target_dir: Path) -> None:
    manifest_path = root / "crates/ride-std/bundle.json"
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    target_dir.mkdir(parents=True, exist_ok=True)
    shutil.copy2(manifest_path, target_dir / "bundle.json")
    for src, arcname in collect_ui_files(root, manifest):
        dest = target_dir / arcname
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src, dest)


def package_release(
    root: Path,
    wasm_dir: Path,
    dist_dir: Path,
    tag: str,
    git_sha: str,
    built_at: str,
) -> Path:
    manifest_path = root / "crates/ride-std/bundle.json"
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    name = manifest["name"]
    version = manifest["version"]
    protocol = manifest["protocol"]
    permissions = manifest.get("permissions", {"dangerous": []})

    dist_dir.mkdir(parents=True, exist_ok=True)
    asset_name = f"{name}-{version}.zip"
    zip_path = dist_dir / asset_name

    seen: set[str] = set()
    wasm_files: list[str] = []
    for mod in manifest.get("modules", []):
        wasm = mod.get("wasm")
        if wasm and wasm not in seen:
            seen.add(wasm)
            wasm_files.append(wasm)

    ui_files = collect_ui_files(root, manifest)

    with zipfile.ZipFile(zip_path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        zf.write(manifest_path, "bundle.json")
        for wasm in wasm_files:
            src = wasm_dir / wasm
            if not src.is_file():
                raise FileNotFoundError(f"missing compiled wasm artifact: {src}")
            zf.write(src, wasm)
        for src, arcname in ui_files:
            zf.write(src, arcname)

    raw_zip = zip_path.read_bytes()
    release_manifest = {
        "format": 1,
        "tag": tag,
        "built_at": built_at,
        "git_sha": git_sha,
        "bundles": [
            {
                "name": name,
                "version": version,
                "protocol": protocol,
                "asset": asset_name,
                "sha256": hashlib.sha256(raw_zip).hexdigest(),
                "size": len(raw_zip),
                "permissions": permissions,
            }
        ],
    }
    (dist_dir / "ride-release.json").write_text(
        json.dumps(release_manifest, indent=2) + "\n",
        encoding="utf-8",
    )
    return zip_path


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", type=Path, default=Path("."))
    parser.add_argument(
        "--wasm-dir", type=Path, default=Path("target/wasm32-wasip2/release")
    )
    parser.add_argument("--stage-only", action="store_true")
    parser.add_argument("--dist-dir", type=Path, default=Path("dist"))
    parser.add_argument("--tag", default="dev")
    parser.add_argument("--git-sha", default="00000000")
    parser.add_argument(
        "--built-at",
        default=datetime.datetime.now(datetime.timezone.utc).strftime(
            "%Y-%m-%dT%H:%M:%SZ"
        ),
    )
    args = parser.parse_args()
    root = args.root.resolve()
    if args.stage_only:
        stage_dir(root, (root / args.wasm_dir).resolve())
    else:
        package_release(
            root,
            (root / args.wasm_dir).resolve(),
            (root / args.dist_dir).resolve(),
            args.tag,
            args.git_sha[:8],
            args.built_at,
        )


if __name__ == "__main__":
    main()
