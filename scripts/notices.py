#!/usr/bin/env python3
"""Writes THIRD_PARTY_NOTICES.txt: the licenses of everything inside our programs."""
import json, pathlib, subprocess

root = pathlib.Path(__file__).resolve().parent.parent
targets = ["x86_64-unknown-linux-musl", "x86_64-pc-windows-gnu", "aarch64-apple-darwin", "aarch64-linux-android"]
meta = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version=1", "--locked", *(f"--filter-platform={t}" for t in targets)], cwd=root))
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
used, queue = set(), list(meta["workspace_members"])
while queue:
    i = queue.pop()
    if i not in used:
        used.add(i)
        queue += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
texts = {}
for p in sorted((p for p in meta["packages"] if p["id"] in used - set(meta["workspace_members"])), key=lambda p: p["name"]):
    folder = pathlib.Path(p["manifest_path"]).parent
    files = sorted(f for f in folder.iterdir() if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE")))
    # Of two to choose from, the short one.
    files = [f for f in files if "MIT" in f.name.upper()] or files
    text = "\n\n".join(f.read_text(errors="replace").strip() for f in files) or "No license file; it says: " + (p["license"] or "nothing")
    texts.setdefault(text, []).append(f"{p['name']} {p['version']} ({p['license'] or 'see below'})")
line = "=" * 78
out = "Third-party software in the programs of MPX Fleet.\nThe apps (client/) also contain Flutter and its packages; the app lists their licenses itself.\nThe Rust standard library: MIT OR Apache-2.0, https://github.com/rust-lang/rust\n"
for text, names in texts.items():
    out += f"\n{line}\n" + "\n".join(names) + f"\n{line}\n{text}\n"
(root / "THIRD_PARTY_NOTICES.txt").write_text(out)
