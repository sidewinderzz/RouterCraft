#!/usr/bin/env python3
"""RouterCraft's version number. It stands in several files, and all of them have to say the same.

    python3 tools/version.py           prints the number, and stops when two files disagree
    python3 tools/version.py 0.2.0     writes a new number into all of them
    python3 tools/version.py --notes   prints what CHANGELOG.md says about this version
"""
import os
import re
import sys

TOP = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# Where the number stands: the part before it, for each file. RouterCraft's own packages are named in the
# lock files too, and a build with --locked wants the same number there.
OWN = r'name = "gantry(?:-\w+)*"\nversion = "'
PLACES = [
    ("Cargo.toml", r'\[workspace\.package\]\nversion = "'),
    ("Cargo.lock", OWN),
    ("src-tauri/Cargo.toml", OWN),
    ("src-tauri/Cargo.lock", OWN),
    ("ui/package.json", r'"name": "gantry-ui",\n(?:  "private": true,\n)?  "version": "'),
    ("ui/package-lock.json", r'"name": "gantry-ui",\n\s*"version": "'),
]


def read(path):
    with open(os.path.join(TOP, path), encoding="utf-8", newline="") as f:
        return f.read()


def notes(version):
    part = re.search(rf"^## {re.escape(version)}(?!\S)[^\n]*\n(.*?)(?=^## |\Z)", read("CHANGELOG.md"), re.M | re.S)
    if not part or not part[1].strip():
        sys.exit(f"CHANGELOG.md says nothing about {version}")
    return part[1].strip()


def main():
    new = sys.argv[1] if len(sys.argv) > 1 and sys.argv[1] != "--notes" else None
    if new and not re.fullmatch(r"\d+\.\d+\.\d+", new):
        sys.exit("A version is three numbers, like 0.2.0")
    found = {}
    for path, before in PLACES:
        text = read(path)
        spot = re.compile("(" + before.replace(r"\n", r"\r?\n") + r')(\d+\.\d+\.\d+)(?=")')
        numbers = {m[2] for m in spot.finditer(text)}
        if not numbers:
            sys.exit(f"{path}: no version number where one should be")
        for n in numbers:
            found.setdefault(n, []).append(path)
        if new:
            with open(os.path.join(TOP, path), "w", encoding="utf-8", newline="") as f:
                f.write(spot.sub(lambda m: m[1] + new, text))
    if new:
        print(f"{', '.join(found)} -> {new}")
    elif len(found) > 1:
        sys.exit("The files disagree:\n" + "\n".join(f"  {n}: {', '.join(sorted(set(p)))}" for n, p in sorted(found.items())))
    elif "--notes" in sys.argv:
        print(notes(*found))
    else:
        print(*found)


if __name__ == "__main__":
    main()
