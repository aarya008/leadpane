"""Writes THIRD-PARTY-LICENSES.txt: the licences of every library inside leadpane.exe.

Run it after a change to Cargo.lock:  python scripts/licenses.py
"""
import collections, glob, json, os, subprocess

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
META = json.loads(subprocess.run(
    ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", "x86_64-pc-windows-msvc"],
    cwd=ROOT, stdout=subprocess.PIPE, check=True).stdout)
NAMES = ("license", "licence", "copying", "notice", "unlicense")
MIT = """MIT License

Copyright (c) {who}

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE."""

nodes = {n["id"]: n for n in META["resolve"]["nodes"]}
root = META["resolve"]["root"]
seen, todo = set(), [root]
while todo:
    i = todo.pop()
    if i not in seen:
        seen.add(i)
        todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]

packages = sorted((p for p in META["packages"] if p["id"] in seen - {root}), key=lambda p: (p["name"], p["version"]))
texts = collections.defaultdict(list)
for p in packages:
    label = f"{p['name']} {p['version']}"
    files = [f for f in sorted(glob.glob(os.path.join(os.path.dirname(p["manifest_path"]), "*")))
             if os.path.isfile(f) and os.path.basename(f).lower().startswith(NAMES)]
    for f in files:
        text = open(f, encoding="utf-8", errors="replace").read().replace("\r\n", "\n").strip()
        texts[text].append(label)
    if not files:
        # The package was released without its licence file.
        assert "MIT" in p["license"], label
        who = ", ".join(a.split(" <")[0] for a in p["authors"]) or f"The {p['name']} developers"
        texts[MIT.format(who=who)].append(label)

out = ["Leadpane contains the libraries below, and the Rust standard library (MIT OR Apache-2.0,",
       "The Rust Project Developers). Leadpane itself is under the MIT license, see LICENSE.", ""]
out += [f"{p['name']} {p['version']}: {p['license']}" for p in packages]
for text, users in texts.items():
    out += ["", "=" * 80, "Used by: " + ", ".join(dict.fromkeys(users)), "=" * 80, "", text]
with open(os.path.join(ROOT, "THIRD-PARTY-LICENSES.txt"), "w", encoding="utf-8", newline="\n") as f:
    f.write("\n".join(out) + "\n")
print(len(packages), "libraries,", len(texts), "different texts")
