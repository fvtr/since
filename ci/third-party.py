#!/usr/bin/env python3
"""Writes THIRD-PARTY.txt: the licences of the crates that end up inside the program.

    python3 ci/third-party.py          write it
    python3 ci/third-party.py --check  say whether it is still right
"""
import json, re, subprocess, sys
from pathlib import Path

TARGETS = [
    "aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl", "x86_64-pc-windows-msvc", "aarch64-pc-windows-msvc",
]
ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "THIRD-PARTY.txt"


def cargo(*args):
    return subprocess.run(["cargo", *args], cwd=ROOT, check=True, capture_output=True, text=True).stdout


def linked():
    """Name and version of every crate that is linked in. Build scripts and macros stay out: they only run while building."""
    seen = set()
    for target in TARGETS:
        for line in cargo("tree", "--locked", "--target", target, "-e", "normal,no-proc-macro", "--prefix", "none", "-f", "{p}").splitlines():
            if m := re.match(r"(\S+) v(\S+)", line):
                seen.add(m.groups())
    return seen


def texts(package):
    """The licence files a crate carries. Where MIT is one of several to choose from, that one."""
    folder = Path(package["manifest_path"]).parent
    files = sorted(f for f in folder.iterdir() if f.is_file() and re.match(r"(?i)(licen[cs]e|copying|notice|unlicense)", f.name))
    choice = re.split(r"\s+OR\s+|/", package["license"] or "")
    mit = [f for f in files if re.search(r"(?i)mit", f.name)]
    if "MIT" in choice and mit:
        files = mit + [f for f in files if re.match(r"(?i)notice", f.name)]
    return [f.read_text("utf-8", "replace").replace("\r\n", "\n").strip() for f in files]


def build():
    meta = json.loads(cargo("metadata", "--format-version", "1", "--locked"))
    want, own = linked(), {p for p in meta["workspace_members"]}
    groups, bare = {}, []
    for p in sorted(meta["packages"], key=lambda p: (p["name"], p["version"])):
        if (p["name"], p["version"]) not in want or p["id"] in own:
            continue
        found = texts(p)
        if not found:
            bare.append(p)
        for text in found:
            groups.setdefault(text, []).append(p)
    out = ["This program contains the Rust standard library (MIT or Apache-2.0, https://github.com/rust-lang/rust)",
           "and these packages from crates.io. Each block names the packages its text belongs to.", ""]
    for text, packages in groups.items():
        out += ["=" * 80, *[f"{p['name']} {p['version']}  ({p['license']})  {p['repository'] or ''}".rstrip() for p in packages], "=" * 80, "", text, ""]
    for p in bare:
        out += ["=" * 80, f"{p['name']} {p['version']}  ({p['license']})  {p['repository'] or ''}".rstrip(), "=" * 80, "",
                "The package carries no licence file. Its authors: " + (", ".join(re.sub(r"\s*<[^>]*>", "", a) for a in p["authors"]) or "not named") + ".", ""]
    return "\n".join(out).rstrip() + "\n", len(want) - len(own), [p["name"] for p in bare]


text, count, bare = build()
if "--check" in sys.argv:
    if not OUT.exists() or OUT.read_text("utf-8") != text:
        sys.exit("THIRD-PARTY.txt is out of date: python3 ci/third-party.py")
    print("THIRD-PARTY.txt is up to date")
else:
    OUT.write_text(text, "utf-8")
    print(f"{count} packages, {len(text) // 1000} kB" + (f", without a licence file: {', '.join(bare)}" if bare else ""))
