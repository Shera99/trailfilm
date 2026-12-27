"""Собирает THIRD-PARTY-LICENSES.txt из лицензий всех зависимостей программы."""

import json
import subprocess
from pathlib import Path


def run(*args: str) -> str:
    return subprocess.run(["cargo", *args], check=True, capture_output=True, text=True).stdout


def main() -> None:
    meta = json.loads(run("metadata", "--format-version", "1", "--locked"))
    # только то, что попадает в программу на любой из систем: без тестовых и сборочных пакетов
    tree = run("tree", "--edges", "normal", "--target", "all", "--prefix", "none", "--format", "{p}")
    used = {tuple(line.split()[:2]) for line in tree.splitlines() if line}
    parts = ["Third-party software and fonts included in trailfilm binaries.\n"]
    for package in sorted(meta["packages"], key=lambda p: (p["name"], p["version"])):
        name, version = package["name"], package["version"]
        if name == "trailfilm" or (name, f"v{version}") not in used:
            continue
        parts.append(f"\n{'=' * 72}\n{name} {version} — {package['license']}\n{package.get('repository') or ''}\n")
        root = Path(package["manifest_path"]).parent
        files = sorted(
            f for f in root.rglob("*")
            if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UFL", "OFL"))
        )
        for file in files:
            parts.append(f"\n--- {file.relative_to(root)} ---\n{file.read_text(errors='replace')}")
        if not files:
            print(f"нет файла лицензии: {name} {version} ({package['license']})")
    Path("THIRD-PARTY-LICENSES.txt").write_text("".join(parts))


main()
