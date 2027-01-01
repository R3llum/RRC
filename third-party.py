#!/usr/bin/env python3
"""Writes THIRD-PARTY.txt: the licenses of all libraries that are linked into the core. `third-party.py check` only tells
whether it is right."""
import json, os, re, subprocess, sys

TARGET = "aarch64-unknown-linux-gnu"
FILE = "THIRD-PARTY.txt"
LLVM = "Apache-2.0 WITH LLVM-exception"
# Where a library leaves the choice, we take the first of these.
WANTED = [LLVM, "MIT", "Zlib"]
HEAD = """The core of RRC (rrc_libretro.so) contains the libraries below. This file was written by third-party.py.

It also contains parts of the standard library of Rust, which is available under the MIT license or Apache-2.0, at your
choice (Copyright (c) The Rust Project Contributors; its text is that of the MIT license below), and of LLVM's compiler-rt and libunwind,
under Apache-2.0 with LLVM exceptions.
"""


def linked():
    """Name and version of all packages in the core, but ours."""
    tree = ["cargo", "tree", "-p", "rrc-libretro", "-e", "normal", "--target", TARGET, "--prefix", "none", "--format", "{p}"]
    lines = subprocess.run(tree, capture_output=True, text=True, check=True).stdout.splitlines()
    return {tuple(line.replace(" v", " ").split()[:2]) for line in lines if line and not line.startswith("rrc-")}


def packages():
    data = subprocess.run(["cargo", "metadata", "--format-version", "1"], capture_output=True, text=True, check=True).stdout
    names = linked()
    return sorted((p for p in json.loads(data)["packages"] if (p["name"], p["version"]) in names), key=lambda p: (p["name"], p["version"]))


def chosen(package):
    choices = re.split(r" OR | */ *", package["license"])
    return next(wanted for wanted in WANTED if wanted in choices)


def text_of(package, license_name):
    """The text in the package, or None if it has none of its own."""
    folder = os.path.dirname(package["manifest_path"])
    files = [name for name in sorted(os.listdir(folder)) if name.upper().startswith("LICENSE")]
    mine = [name for name in files if "MIT" in name] if license_name == "MIT" else []
    for name in mine or [name for name in files if "APACHE" not in name]:
        with open(os.path.join(folder, name), encoding="utf-8") as file:
            return file.read().strip()
    if license_name == LLVM:
        return None  # All of these have the same text, and some leave it out.
    sys.exit(f"{package['name']} has no text of its license")


def written():
    texts = {}
    for package in packages():
        name = chosen(package)
        key = name if name == LLVM else text_of(package, name)
        text = texts.setdefault(key, [name, None, []])
        text[1] = text[1] or text_of(package, name)
        text[2].append(f"{package['name']} {package['version']} ({package['repository'] or 'no address'})")
    parts = [HEAD]
    for name, text, users in sorted(texts.values(), key=lambda item: item[2]):
        parts.append("=" * 100 + f"\n{name}, for:\n\n" + "\n".join(f"  {user}" for user in users) + f"\n\n{text}\n")
    return "\n".join(parts)


text = written()
if sys.argv[1:] == ["check"]:
    with open(FILE, encoding="utf-8") as file:
        if file.read() != text:
            sys.exit(f"{FILE} is not that of the libraries in Cargo.lock. ./third-party.py writes it again.")
else:
    with open(FILE, "w", encoding="utf-8") as file:
        file.write(text)
