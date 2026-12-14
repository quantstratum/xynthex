#!/usr/bin/env python3
"""XM7-06 (X-M7 plan section 2.2): the third party notices of the
`xynthex-rl-py` wheel, `crates/xynthex-rl-py/THIRD-PARTY-NOTICES`, shipped
in `.dist-info/licenses/` beside `LICENSE`.

The crates are the normal (not dev, not build) dependency graph of
`xynthex-rl-py` with feature `python`, for every target, from
`cargo metadata --locked`; the workspace crates are under `LICENSE`. For
each crate the file names its version, license expression and repository
and carries the text of its license files (`LICENSE*`, `LICENCE*`,
`COPYING*`, `NOTICE*`, `UNLICENSE*` at the package root), each distinct
text once. Two embedded works are added by hand because no crate's root
names them: the FIX Orchestra repositories that `ironfix-dictionary`
embeds (`spec/orchestra/LICENSE`, Apache-2.0) and the dictionary of
`xynthex-fix` derived from them (`crates/xynthex-fix/dict/LICENSE`).

A crate that ships no license file fails the script unless NO_FILE_OK
names it with the reason, and so does a license identifier outside
ACCEPTED (an expression of ACCEPTED_EXPR excepted).

It also writes the wheel's SBOM, `crates/xynthex-rl-py/sbom/
xynthex-rl-py.cyclonedx.json` (CycloneDX 1.5, shipped in
`.dist-info/sboms/` through `[tool.maturin] sbom.include`, maturin's own
Rust SBOM being off): the same crates and the workspace crates they come
with, each with its name, version, purl and license expression, and the
dependency edges. No author field, no local path and no timestamp, so it
is the same on every host and passes the private references gate
(maturin's SBOM names `path+file://` sources under the build directory and
the crates' author addresses).

Usage: python3 scripts/third-party-notices.py [--check]
  writes both files, or with --check fails when a committed one differs.
"""

import hashlib
import json
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[1]
PKG = "xynthex-rl-py"
OUT = ROOT / "crates" / PKG / "THIRD-PARTY-NOTICES"
SBOM = ROOT / "crates" / PKG / "sbom" / f"{PKG}.cyclonedx.json"
LICENSE_FILE = re.compile(r"^(LICEN[CS]E|COPYING|NOTICE|UNLICENSE)([-_.].*)?$", re.I)
# Crates that ship no license file, each with the reason it is accepted
# (review H4): any other crate without one fails the script.
NO_FILE_OK = {
    # same copyright holder as this wheel (MIT terms as in LICENSE)
    "expiration_date": "none shipped; same copyright holder as this wheel",
    "ironsbe-core": "none shipped; same copyright holder as this wheel",
    "ironsbe-transport": "none shipped; same copyright holder as this wheel",
    "ordstate-core": "none shipped; same copyright holder as this wheel",
    "tessera-rl-core": "none shipped; same copyright holder as this wheel",
    "tessera-rl-engine": "none shipped; same copyright holder as this wheel",
    "tessera-rl-num": "none shipped; same copyright holder as this wheel",
    # not compiled into either wheel
    "valuable": "none shipped; cfg(tracing_unstable) only, not in the wheels",
    "r-efi": "none shipped; UEFI targets only, not in the wheels",
    "winapi-i686-pc-windows-gnu": "none shipped; Windows only, not in the wheels",
    "winapi-x86_64-pc-windows-gnu": "none shipped; Windows only, not in the wheels",
    "rsqlite-vfs": "none shipped; wasm32 only (rusqlite through sqlite-wasm-rs), not in the wheels",
}
# The accepted license identifiers (review H5); any other fails the script.
ACCEPTED = {"MIT", "MIT-0", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "Zlib",
            "BSL-1.0", "Unicode-3.0", "CC0-1.0", "Unlicense", "LLVM-exception"}
ACCEPTED_EXPR = {
    "MIT OR Apache-2.0 OR LGPL-2.1-or-later",  # r-efi: the MIT or Apache choice
    "MIT OR Apache-2.0 OR BSD-1-Clause",  # fiat-crypto: the MIT or Apache choice
}
EMBEDDED = [
    (
        "ironfix-dictionary",
        "spec/orchestra/LICENSE",
        "FIX Orchestra repositories (FIX Trading Community, "
        "https://github.com/FIXTradingCommunity/orchestrations), embedded in "
        "ironfix-dictionary through include_str!: Apache-2.0. "
        "Copyright (c) FIX Protocol Ltd. The upstream publishes no NOTICE file.",
    ),
]
WORKSPACE_EMBEDDED = [
    (
        "crates/xynthex-fix/dict/LICENSE",
        "The FIX 4.4 dictionary of xynthex-fix (crates/xynthex-fix/dict), "
        "derived from the FIX Orchestra repositories: Apache-2.0.",
    ),
]


def metadata() -> dict:
    out = subprocess.run(
        ["cargo", "metadata", "--locked", "--format-version", "1",
         "--features", "python", "--manifest-path", str(ROOT / "crates" / PKG / "Cargo.toml")],
        check=True, capture_output=True, text=True,
    ).stdout
    return json.loads(out)


def graph(meta: dict) -> list:
    pkgs = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    start = next(i for i, p in pkgs.items() if p["name"] == PKG and i in meta["workspace_members"])
    seen, todo = set(), [start]
    while todo:
        i = todo.pop()
        if i in seen:
            continue
        seen.add(i)
        for d in nodes[i]["deps"]:
            if any(k["kind"] is None for k in d["dep_kinds"]):
                todo.append(d["pkg"])
    members = set(meta["workspace_members"])
    return sorted((pkgs[i] for i in seen if i not in members), key=lambda p: (p["name"], p["version"])), seen, start


def purl(p: dict) -> str:
    return f"pkg:cargo/{p['name']}@{p['version']}"


def sbom(meta: dict, seen: set, start: str) -> str:
    pkgs = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    def comp(p):
        c = {"type": "library", "bom-ref": purl(p), "name": p["name"], "version": p["version"], "purl": purl(p)}
        if p.get("license"):
            c["licenses"] = [{"expression": p["license"].replace("/", " OR ")}]
        return c
    deps = []
    for i in sorted(seen, key=lambda i: purl(pkgs[i])):
        on = sorted({purl(pkgs[d["pkg"]]) for d in nodes[i]["deps"]
                     if d["pkg"] in seen and any(k["kind"] is None for k in d["dep_kinds"])})
        deps.append({"ref": purl(pkgs[i]), "dependsOn": on})
    root = comp(pkgs[start])
    root["type"] = "application"
    doc = {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "version": 1,
        "metadata": {"component": root},
        "components": [comp(pkgs[i]) for i in sorted(seen - {start}, key=lambda i: purl(pkgs[i]))],
        "dependencies": deps,
    }
    return json.dumps(doc, indent=2, sort_keys=True) + "\n"



def main() -> int:
    args = sys.argv[1:]
    if args not in ([], ["--check"]):
        print("usage: third-party-notices.py [--check]", file=sys.stderr)
        return 2
    meta = metadata()
    crates, seen, start = graph(meta)
    bom = sbom(meta, seen, start)
    texts, order, body, missing = {}, [], [], []
    for p in crates:
        root = pathlib.Path(p["manifest_path"]).parent
        files = sorted(f for f in root.iterdir() if f.is_file() and LICENSE_FILE.match(f.name))
        refs = []
        for f in files:
            t = f.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip("\n") + "\n"
            h = hashlib.sha256(t.encode()).hexdigest()[:12]
            if h not in texts:
                texts[h] = t
                order.append(h)
            refs.append(f"{f.name} [text {h}]")
        lic = p.get("license") or "(no license expression)"
        if not files and p["name"] not in NO_FILE_OK:
            missing.append(f"{p['name']} {p['version']}: no license file ({lic})")
        ids = set(re.findall(r"[A-Za-z0-9.+-]+", lic)) - {"AND", "OR", "WITH"}
        if lic not in ACCEPTED_EXPR and not ids <= ACCEPTED:
            missing.append(f"{p['name']} {p['version']}: license not accepted ({lic})")
        body.append(
            f"{p['name']} {p['version']}\n  license: {lic}\n"
            f"  repository: {p.get('repository') or '(none)'}\n"
            f"  files: {', '.join(refs) if refs else '(' + NO_FILE_OK.get(p['name'], 'none shipped') + ')'}\n"
        )
    extra = []
    by_name = {p["name"]: p for p in crates}
    for name, rel, what in EMBEDDED:
        p = by_name.get(name)
        if p is None:
            continue
        f = pathlib.Path(p["manifest_path"]).parent / rel
        extra.append((f"{what}\n  source: {name} {p['version']}, {rel}", f.read_text(encoding="utf-8")))
    for rel, what in WORKSPACE_EMBEDDED:
        extra.append((f"{what}\n  source: {rel}", (ROOT / rel).read_text(encoding="utf-8")))
    if missing:
        print("third-party-notices: refused:\n  " + "\n  ".join(missing), file=sys.stderr)
        return 1
    rule = "=" * 78 + "\n"
    out = [
        "Third party notices of xynthex-rl-py\n",
        "\n",
        "The wheel's extension module is built from the Rust crates listed below\n",
        "(the normal dependency graph of xynthex-rl-py, all targets) and embeds\n",
        "the works named in section 1. Generated by scripts/third-party-notices.py;\n",
        "do not edit by hand.\n",
        "\n",
        rule, "1. Embedded works\n", rule,
    ]
    for head, t in extra:
        out += ["\n", head, "\n\n", t.strip("\n") + "\n"]
    out += ["\n", rule, f"2. Crates ({len(crates)})\n", rule, "\n"]
    out += [b + "\n" for b in body]
    out += [rule, f"3. License texts ({len(order)})\n", rule]
    for h in order:
        out += ["\n", f"[text {h}]\n", "\n", texts[h]]
    data = "".join(out)
    if args == ["--check"]:
        for f, want in ((OUT, data), (SBOM, bom)):
            if not f.exists() or f.read_text(encoding="utf-8") != want:
                print(f"third-party-notices: {f.relative_to(ROOT)} is stale; run scripts/third-party-notices.py", file=sys.stderr)
                return 1
        print(f"third-party-notices: {OUT.relative_to(ROOT)} and {SBOM.relative_to(ROOT)} up to date ({len(crates)} crates)")
        return 0
    OUT.write_text(data, encoding="utf-8")
    SBOM.parent.mkdir(exist_ok=True)
    SBOM.write_text(bom, encoding="utf-8")
    print(f"third-party-notices: wrote {OUT.relative_to(ROOT)} ({len(crates)} crates, {len(order)} texts)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
