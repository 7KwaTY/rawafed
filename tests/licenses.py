#!/usr/bin/env python3
"""Writes ui/licenses.txt: the licences of everything built into Rawafed.exe.
Run it after changing dependencies:   python3 tests/licenses.py          (--check: only compare)"""
import json, pathlib, subprocess, sys

root = pathlib.Path(__file__).resolve().parent.parent
target = "x86_64-pc-windows-msvc"
run = lambda *a: subprocess.run(["cargo", *a, "--locked"], cwd=root, check=True, capture_output=True, text=True).stdout
meta = {(p["name"], p["version"]): p for p in json.loads(run("metadata", "--format-version", "1"))["packages"]}
used = set()
for line in run("tree", "--target", target, "-e", "normal", "--prefix", "none", "--format", "{p}").splitlines():
    w = line.split()
    if len(w) > 1 and w[0] != "rawafed":
        used.add((w[0], w[1][1:]))
texts, listed, bare = {}, [], []
for k in sorted(used):
    p = meta[k]
    d = pathlib.Path(p["manifest_path"]).parent
    files = sorted(f for f in d.iterdir() if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "UNLICENSE", "NOTICE")))
    listed.append(f"{k[0]} {k[1]}: {p['license'] or 'see its text'}  {p['repository'] or ''}".rstrip())
    if not files:
        bare.append(k[0])
    for f in files:
        texts.setdefault("\n".join(l.rstrip() for l in f.read_text("utf-8", "replace").strip().splitlines()), []).append(f"{k[0]} {k[1]}")
for name, f in [("wintun.dll, by WireGuard LLC", "assets/wintun-LICENSE.txt"), ("WebView2Loader.dll, by Microsoft Corporation", "assets/WebView2Loader-LICENSE.txt"), ("El Messiri font", "ui/OFL-ElMessiri.txt"), ("Alexandria font", "ui/OFL-Alexandria.txt"), ("Handjet font", "ui/OFL-Handjet.txt")]:
    texts.setdefault((root / f).read_text("utf-8").strip(), []).append(name)
line = "=" * 78
own = "Rawafed, Copyright (C) 2026 7K, https://github.com/7KwaTY/rawafed\n\nFree software under the GNU General Public License, version 3 only, with additional terms. It comes with ABSOLUTELY NO WARRANTY. The source code is at the address above. The terms and the license:\n"
for f in ("ADDITIONAL-TERMS.md", "LICENSE"):
    own += "\n" + (root / f).read_text("utf-8").strip() + f"\n\n{line}\n"
out = own + "\nRawafed contains the work of others:\n\n" + "\n".join(listed) + "\n"
out += "wintun.dll: Wintun prebuilt binaries license  https://www.wintun.net\nWebView2Loader.dll: BSD-3-Clause  https://aka.ms/webview\nEl Messiri, Alexandria, Handjet: SIL Open Font License 1.1\n"
if bare:
    out += "\nThese come without a license file; the license named above applies: " + ", ".join(bare) + "\n"
for t, who in sorted(texts.items(), key=lambda x: x[1]):
    out += f"\n{line}\n{', '.join(dict.fromkeys(who))}\n{line}\n\n{t}\n"
f = root / "ui/licenses.txt"
if "--check" in sys.argv:
    sys.exit(0 if f.read_text("utf-8") == out else "ui/licenses.txt is out of date: run tests/licenses.py")
f.write_text(out, "utf-8")
print(len(listed), "crates,", len(out) // 1000, "KB")
