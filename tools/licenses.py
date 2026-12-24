#!/usr/bin/env python3
"""Collects the license texts of everything that ends up inside RouterCraft's programs.

    python3 tools/licenses.py [OUT]        writes OUT (THIRD-PARTY-LICENSES.txt at the top by default)
    python3 tools/licenses.py --list       only lists what is in there, with each license

Run `npm ci` in ui/ first. The Rust crates come from `cargo metadata`, for every system RouterCraft is built
for; the screen's packages come from ui/node_modules. Build tools and test helpers don't end up in the
programs, so they are left out. It stops when something comes in under a license that isn't in GOOD:
that one needs a look before it ships in a GPL program.
"""
import argparse
import json
import os
import re
import subprocess
import sys

TOP = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TARGETS = ["x86_64-pc-windows-msvc", "aarch64-pc-windows-msvc", "x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"]
# The two programs: the desktop app and the server for the Raspberry Pi.
PROGRAMS = [("src-tauri/Cargo.toml", "gantry"), ("Cargo.toml", "gantry-dev-server")]
# Licenses that may be part of a GPL-3.0-or-later program.
GOOD = {
    "0BSD", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "BSD-2-Clause", "BSD-3-Clause", "BSL-1.0", "CC0-1.0", "ISC", "MIT", "MIT-0",
    "MPL-2.0", "MPL-2.0+", "OFL-1.1", "Unicode-3.0", "Unicode-DFS-2016", "Unlicense", "Zlib",
}
# Not a package: files of others that are part of the source.
FILES = [("Inter (typeface)", "", "OFL-1.1", "https://rsms.me/inter/", "ui/src/assets/fonts/OFL.txt")]
TEXT = re.compile(r"^(license|licence|copying|copyright|notice|unlicense)([-_. ].*)?$", re.I)


def crates():
    """{(name, version): (license, where from, folder)} of the crates linked into the programs."""
    found = {}
    for manifest, root in PROGRAMS:
        for target in TARGETS:
            meta = json.loads(subprocess.run(
                ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target, "--manifest-path", os.path.join(TOP, manifest)],
                check=True, capture_output=True, text=True).stdout)
            packages = {p["id"]: p for p in meta["packages"]}
            nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
            todo = [p["id"] for p in meta["packages"] if p["name"] == root and p["source"] is None]
            seen = set()
            while todo:
                one = todo.pop()
                if one in seen:
                    continue
                seen.add(one)
                p = packages[one]
                if p["source"] is not None:
                    where = p["repository"] or f"https://crates.io/crates/{p['name']}"
                    found[(p["name"], p["version"])] = (p["license"] or "", where, os.path.dirname(p["manifest_path"]), p["license_file"], p["authors"])
                # kind None = an ordinary dependency; the others are for building and testing.
                todo += [d["pkg"] for d in nodes[one]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
    return found


def npm():
    lock = json.load(open(os.path.join(TOP, "ui", "package-lock.json"), encoding="utf-8"))["packages"]
    found, todo = {}, [("", name) for name in lock[""].get("dependencies", {})]
    while todo:
        base, name = todo.pop()
        # The package's own node_modules first, then further up, the way Node looks.
        at = base
        while True:
            key = f"{at}/node_modules/{name}".lstrip("/")
            if key in lock:
                break
            if not at:
                sys.exit(f"{name} isn't in ui/package-lock.json")
            at = at.rpartition("/node_modules/")[0]
        folder = os.path.join(TOP, "ui", key)
        about = json.load(open(os.path.join(folder, "package.json"), encoding="utf-8"))
        if (about["name"], about["version"]) in found:
            continue
        where = about.get("homepage") or f"https://www.npmjs.com/package/{name}"
        author = about.get("author") or ""
        found[(about["name"], about["version"])] = (about.get("license", ""), where, folder, None, [author.get("name", "") if isinstance(author, dict) else author])
        todo += [(key, d) for d in lock[key].get("dependencies", {})]
    return found


def choices(license):
    """The licenses an expression names ("MIT/Apache-2.0" is the old way to write OR)."""
    return [x.strip(" ()") for x in re.split(r"\s+(?:OR|AND)\s+|/", license) if x.strip(" ()")]


def allowed(license):
    """Every part joined by AND has to be good, and one of those joined by OR."""
    parts = re.split(r"\s+AND\s+", license) if "(" not in license else re.findall(r"\(([^)]*)\)|([^\s()]+(?:\s+WITH\s+\S+)?)", re.sub(r"\s+AND\s+", " ", license))
    parts = [p if isinstance(p, str) else p[0] or p[1] for p in parts]
    return bool(license) and all(any(c in GOOD for c in choices(p)) for p in parts)


def texts(folder, extra):
    if folder is None:
        folder, extra = os.path.split(extra)
        names = [extra]
    else:
        names = found_in(folder)
        if extra and extra not in names:
            names.append(extra)
    out = []
    for n in names:
        path = os.path.join(folder, n)
        if os.path.isfile(path):
            with open(path, encoding="utf-8", errors="replace") as f:
                out.append(f.read().replace("\r\n", "\n").strip("\n"))
    return out


def found_in(folder):
    """The license files of a package: at its top, or in a folder of them."""
    names = [n for n in sorted(os.listdir(folder)) if TEXT.match(n) and os.path.isfile(os.path.join(folder, n))]
    names += [os.path.join(d, n) for d in ("LICENSES", "licenses", "license") if os.path.isdir(os.path.join(folder, d)) for n in sorted(os.listdir(os.path.join(folder, d)))]
    return names


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("out", nargs="?", default=os.path.join(TOP, "THIRD-PARTY-LICENSES.txt"))
    ap.add_argument("--list", action="store_true")
    a = ap.parse_args()
    parts = {**crates(), **npm()}
    for name, version, license, where, text in FILES:
        parts[(name, version)] = (license, where, None, os.path.join(TOP, text), [])
    order = sorted(parts, key=lambda k: (k[0].lower(), k[1]))
    bad = [f"{n} {v}: {parts[(n, v)][0] or 'no license named'}" for n, v in order if not allowed(parts[(n, v)][0])]
    if bad:
        sys.exit("Look at these before they ship in a GPL program (GOOD in tools/licenses.py):\n  " + "\n  ".join(bad))
    if a.list:
        for n, v in order:
            print(f"{n} {v}  [{parts[(n, v)][0]}]")
        return
    # The same text comes with many packages: print it once, with the names over it.
    groups, bare = {}, []
    for key in order:
        license, _, folder, extra, authors = parts[key]
        found = texts(folder, extra)
        for t in found:
            groups.setdefault(re.sub(r"\s+", " ", t), (t, []))[1].append(key)
        if not found:
            bare.append((key, license, authors))
    out = ["RouterCraft is built from the software below. Thank you to everybody who wrote it.",
           "RouterCraft itself is under the GNU General Public License, version 3 or later: see LICENSE.", "", f"{len(order)} packages:", ""]
    out += [f"  {' '.join((n, v)).strip()}  [{parts[(n, v)][0]}]  {parts[(n, v)][1]}" for n, v in order]
    if bare:
        out += ["", "These come without a copy of their license. It is the one named, and its text is below with others:", ""]
        for (n, v), license, authors in bare:
            by = ", ".join(re.sub(r"\s*<[^>]*>", "", a) for a in authors if a) or f"the {n} authors"
            out.append(f"  {n} {v}  [{license}]  Copyright {by}")
    for text, keys in groups.values():
        out += ["", "=" * 100, ", ".join(f"{n} {v}".strip() for n, v in keys), "-" * 100, "", text]
    with open(a.out, "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(out) + "\n")
    print(f"{a.out}: {len(order)} packages, {len(groups)} texts, {os.path.getsize(a.out) // 1024} KB")


if __name__ == "__main__":
    main()
