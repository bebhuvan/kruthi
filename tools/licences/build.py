#!/usr/bin/env python3
"""Write the licences of all the software inside Kruthi into packaging/THIRD-PARTY.txt.

    tools/licences/build.py            # after a change to Cargo.lock
    tools/licences/build.py --check    # only see whether the file is up to date

It goes into every download, as those licences ask for. It covers all systems at once.
"""

import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "packaging/THIRD-PARTY.txt"
APPS = ["kruthi-app", "kruthi-android"]
NAMES = re.compile(r"^(licen[cs]e|copying|notice|unlicense|copyright)", re.IGNORECASE)
LINE = "=" * 80


def cargo(*args):
    done = subprocess.run(["cargo", *args], cwd=ROOT, capture_output=True, encoding="utf-8")
    if done.returncode != 0:
        sys.exit(done.stderr)
    return done.stdout


def parts():
    """The packages that are built into the apps, without what is only used to build or test."""
    known = {}
    for package in json.loads(cargo("metadata", "--locked", "--format-version", "1"))["packages"]:
        known[package["name"], package["version"]] = package
    used = set()
    for app in APPS:
        tree = cargo("tree", "--locked", "-p", app, "--target", "all", "-e", "normal", "--prefix", "none", "-f", "{p}")
        used |= {tuple(line.split()[:2]) for line in tree.splitlines() if line.strip()}
    found = [known[name, version.lstrip("v")] for name, version in used]
    return sorted((p for p in found if p["source"]), key=lambda p: (p["name"], p["version"]))


def texts(package):
    folder = Path(package["manifest_path"]).parent
    files = sorted(f for f in folder.iterdir() if f.is_file() and NAMES.match(f.name))
    read = [f.read_text(encoding="utf-8", errors="replace") for f in files]
    return ["\n".join(line.rstrip() for line in text.strip().splitlines()) for text in read if text.strip()]


def standard(licence, package):
    """For a package that comes without the text of its licence."""
    authors = ", ".join(re.sub(r"\s*<[^>]*>", "", a) for a in package["authors"]) or f"the {package['name']} authors"
    if "Apache-2.0" in licence:
        return (ROOT / "LICENSE-APACHE").read_text(encoding="utf-8").strip()
    if licence == "MIT":
        ours = (ROOT / "LICENSE-MIT").read_text(encoding="utf-8").strip()
        return re.sub(r"Copyright[^\n]*", f"Copyright (c) {authors}", ours, count=1)
    if licence == "BSL-1.0":
        return (Path(__file__).parent / "BSL-1.0.txt").read_text(encoding="utf-8").strip()
    sys.exit(f"{package['name']} {package['version']} has no text for its licence, {licence}")


def build():
    packages = parts()
    by_text = {}
    lines = [
        "The software inside Kruthi",
        "",
        "Kruthi is built with the packages below. Each is under the licence named beside it,",
        "whose text follows. Kruthi's own licence and those of its typefaces are in other files.",
        "Made by tools/licences/build.py. Do not change it by hand.",
        "",
    ]
    for p in packages:
        name = f"{p['name']} {p['version']}"
        licence = p["license"] or sys.exit(f"{name} names no licence")
        lines.append(f"{name}  ({licence})  {p['repository'] or ''}".rstrip())
        if licence == "MPL-2.0":
            lines.append(f"    Its source code, unchanged: https://crates.io/crates/{p['name']}/{p['version']}")
        for text in texts(p) or [standard(licence, p)]:
            by_text.setdefault(text, []).append(name)
    for text, names in by_text.items():
        lines += ["", LINE, "For " + ", ".join(names) + ":", "", text]
    return "\n".join(lines) + "\n"


def main():
    text = build()
    if "--check" not in sys.argv[1:]:
        OUT.write_text(text, encoding="utf-8", newline="\n")
        print(f"{OUT.relative_to(ROOT)}: {len(text) // 1024} KB")
    elif not OUT.is_file() or OUT.read_text(encoding="utf-8") != text:
        sys.exit("packaging/THIRD-PARTY.txt is out of date. Run tools/licences/build.py.")


if __name__ == "__main__":
    main()
