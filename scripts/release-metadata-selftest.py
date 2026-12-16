#!/usr/bin/env python3
"""XM7-07: scripts/release-metadata-check.py on altered copies of the
manifests. The copy as committed passes; each alteration is refused, and
for its own reason (the message is checked); the tag part is run on a
copy with the CHANGELOG heading dated and not dated. The cases are
written against the workspace version as committed, so a release bump
needs no change here.

Usage: scripts/release-metadata-selftest.py   (from the root of the checkout)
Needs Python 3.11 or later and git; stdlib only.
"""
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CHECK = ROOT / "scripts/release-metadata-check.py"
W = "Cargo.toml"
TYPES = "crates/xynthex-types/Cargo.toml"
FIX = "crates/xynthex-fix/Cargo.toml"
CLIENT = "crates/xynthex-fix-client/Cargo.toml"
CLI = "crates/xynthex-cli/Cargo.toml"
SBE = "crates/xynthex-sbe/Cargo.toml"
PY = "crates/xynthex-rl-py/pyproject.toml"
LOG = "CHANGELOG.md"
GIT = "https://example.invalid/x.git"
# In two pieces: this file is one of the files the check greps.
URL_MARK = "PUBLIC_REPO" "_URL"
UNDATED = "] - " "unreleased"


def fail(msg):
    sys.exit(f"release-metadata-selftest: {msg}")


def workspace_version():
    """The `[workspace.package]` version of the root Cargo.toml."""
    text = (ROOT / W).read_text()
    m = re.search(r'^\[workspace\.package\]\n(?:(?!\[).*\n)*?version = "([0-9]+)\.([0-9]+)\.([0-9]+)"$',
                  text, flags=re.M)
    if m is None:
        fail(f"{W} holds no [workspace.package] version: update the self test")
    return tuple(int(g) for g in m.groups())


MAJOR, MINOR, PATCH = workspace_version()
VERSION = f"{MAJOR}.{MINOR}.{PATCH}"
# MAJOR.MINOR: what an internal requirement must be.
REQ = f"{MAJOR}.{MINOR}"
# A version that is not the workspace one.
OTHER = f"{MAJOR}.{MINOR}.{PATCH + 1}"


def sub(f, old, new):
    def edit(root):
        text = (root / f).read_text()
        if old not in text:
            fail(f"{f} holds no {old!r}: update the self test")
        (root / f).write_text(text.replace(old, new, 1))
    return edit


def add(f, text):
    def edit(root):
        with open(root / f, "a") as out:
            out.write(text)
    return edit


def remove(f):
    return lambda root: (root / f).unlink()


def both(*edits):
    def edit(root):
        for e in edits:
            e(root)
    return edit


def libc(spec):
    return sub(FIX, 'libc = "0.2"', f"libc = {spec}")


def heading(tail):
    """Set the CHANGELOG heading of the workspace version, dated or not,
    whatever is committed."""
    def edit(root):
        text = (root / LOG).read_text()
        new, n = re.subn(r"^## \[" + re.escape(VERSION) + r"\] - .*$",
                         f"## [{VERSION}{tail}", text, count=1, flags=re.M)
        if n != 1:
            fail(f"{LOG} holds no {VERSION} heading: update the self test")
        (root / LOG).write_text(new)
    return edit


DATED = heading("] - 2026-01-01")
UNDATED_HEADING = heading(UNDATED)
# (what, the text the refusal must hold, the alteration, arguments)
REFUSED = [
    ("a member with its own version", f"xynthex-types: version '{OTHER}'",
     sub(TYPES, "version.workspace = true", f'version = "{OTHER}"')),
    ("a static version in the wheel", "version must be dynamic",
     sub(PY, 'dynamic = ["version"]', f'version = "{VERSION}"')),
    ("another license on a member", "xynthex-types: license 'Apache-2.0'",
     sub(TYPES, "license.workspace = true", 'license = "Apache-2.0"')),
    ("no license on a member", "xynthex-types: license None",
     sub(TYPES, "license.workspace = true\n", "")),
    ("xynthex-fix as MIT only", "xynthex-fix: license 'MIT'",
     sub(FIX, 'license = "MIT AND Apache-2.0"', "license.workspace = true")),
    ("another workspace license", "[workspace.package] license",
     sub(W, 'license = "MIT"', 'license = "MIT OR Apache-2.0"')),
    ("no LICENSE at the root", "no LICENSE at the root", remove("LICENSE")),
    ("no LICENSE link for the wheel", "no crates/xynthex-rl-py/LICENSE",
     remove("crates/xynthex-rl-py/LICENSE")),
    ("another license in the wheel", "pyproject.toml: license 'Apache-2.0'",
     sub(PY, 'license = "MIT"', 'license = "Apache-2.0"')),
    ("no LICENSE in license-files", "LICENSE not in license-files",
     sub(PY, 'license-files = ["LICENSE", ', "license-files = [")),
    ("one of the 16 unpublished", "xynthex-types: publish = False",
     sub(TYPES, "publish = true", "publish = false")),
    ("a test client published", "xynthex-fix-client: publish = True",
     sub(CLIENT, "publish = false", "publish = true")),
    ("a test client with no publish key", "xynthex-fix-client: publish = True",
     sub(CLIENT, "publish = false\n", "")),
    ("a test client with a registry list", "xynthex-fix-client: publish = ['crates-io']",
     sub(CLIENT, "publish = false", 'publish = ["crates-io"]')),
    ("a test client inheriting publish", "xynthex-fix-client: publish = True",
     both(sub(CLIENT, "publish = false", "publish.workspace = true"),
          sub(W, 'license = "MIT"', 'license = "MIT"\npublish = true'))),
    ("one of the 16 out of the workspace", "xynthex-types: not a workspace member",
     sub(W, '    "crates/xynthex-types",\n', "")),
    ("a patch version", "libc: requirement '0.2.1'", libc('"0.2.1"')),
    ("an operator", "libc: requirement '^0.2'", libc('"^0.2"')),
    ("a major only", "libc: requirement '0'", libc('"0"')),
    ("a wildcard", "libc: requirement '*'", libc('"*"')),
    ("two comparators", "libc: requirement '0.2, <0.3'", libc('"0.2, <0.3"')),
    ("a line feed after X.Y", "is not MAJOR.MINOR", libc('"0.2\\n"')),
    ("a git source", "libc: `git` source", libc(f'{{ version = "0.2", git = "{GIT}" }}')),
    ("a git source with no version", "libc: requirement None", libc(f'{{ git = "{GIT}" }}')),
    ("a path source", "libc: `path` source", libc('{ version = "0.2", path = "../x" }')),
    ("another registry", "libc: `registry` source",
     libc('{ version = "0.2", registry = "other" }')),
    ("another registry index", "libc: `registry-index` source",
     libc('{ version = "0.2", registry-index = "https://example.invalid/index" }')),
    ("a renamed dependency with a patch version", "c: requirement '0.2.1'",
     sub(FIX, 'libc = "0.2"', 'c = { package = "libc", version = "0.2.1" }')),
    ("an inherited patch version", "[workspace.dependencies] thiserror",
     sub(W, 'thiserror = "2.0"', 'thiserror = "2.0.1"')),
    ("an inherited git source", "thiserror (from xynthex-",
     sub(W, 'thiserror = "2.0"', f'thiserror = {{ version = "2.0", git = "{GIT}" }}')),
    ("a target specific patch version", "[target.cfg(unix).dependencies] libc",
     add(TYPES, '\n[target.\'cfg(unix)\'.dependencies]\nlibc = "0.2.3"\n')),
    ("a dev dependency with a patch version", "[dev-dependencies] bytes",
     sub(CLI, 'bytes = "1.12"', 'bytes = "1.12.0"')),
    ("a build dependency with a patch version", "[build-dependencies] ironsbe-codegen",
     sub(SBE, 'ironsbe-codegen = "0.8"', 'ironsbe-codegen = "0.8.1"')),
    ("an external crate named like ours", "xynthex-other: `git` source",
     sub(FIX, 'libc = "0.2"', f'libc = "0.2"\nxynthex-other = {{ version = "0.1", git = "{GIT}" }}')),
    ("an internal requirement with a patch version",
     f"requirement '{REQ}.0', want '{REQ}'",
     sub(W, f'xynthex-types = {{ version = "{REQ}"',
         f'xynthex-types = {{ version = "{REQ}.0"')),
    ("a placeholder of the repository URL", "placeholders left",
     add("README.md", f"\nsee {URL_MARK}\n")),
    ("an undated heading of another version", "placeholders left",
     add(LOG, f"\n## [0.0.9{UNDATED}\n")),
    ("the tag with the heading not dated", "CHANGELOG.md:", UNDATED_HEADING, "--tag",
     f"v{VERSION}"),
    ("a tag of another version", f"tag 'v{OTHER}' is not 'v{VERSION}'", DATED, "--tag",
     f"v{OTHER}"),
]
ACCEPTED = [
    ("the manifests as committed", lambda root: None),
    ("the tag with the heading dated", DATED, "--tag", f"v{VERSION}"),
    ("a patch version in an unpublished crate",
     sub(CLIENT, 'async-trait = "0.1"', 'async-trait = "0.1.5"')),
]


def run(base, n, edit, *args):
    root = base / str(n)
    shutil.copytree(base / "copy", root, symlinks=True)
    edit(root)
    subprocess.run(["git", "init", "-q", "."], cwd=root, check=True)
    subprocess.run(["git", "add", "-A"], cwd=root, check=True)
    r = subprocess.run([sys.executable, "-I", str(CHECK), *args, str(root)],
                       capture_output=True, text=True)
    return r.returncode, r.stdout + r.stderr


def main():
    files = subprocess.run(
        ["git", "ls-files", W, "LICENSE", LOG, "README.md", "crates/*/Cargo.toml",
         PY, "crates/xynthex-rl-py/LICENSE"],
        cwd=ROOT, capture_output=True, text=True, check=True).stdout.split()
    with tempfile.TemporaryDirectory(prefix="release-metadata-selftest.") as tmp:
        base = Path(tmp)
        for f in files:
            (base / "copy" / f).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / f, base / "copy" / f, follow_symlinks=False)
        n = 0
        for what, edit, *args in ACCEPTED:
            n += 1
            rc, out = run(base, n, edit, *args)
            if rc != 0:
                fail(f"{what}: refused: {out.strip()}")
        for what, text, edit, *args in REFUSED:
            n += 1
            rc, out = run(base, n, edit, *args)
            if rc == 0:
                fail(f"{what}: passes")
            if "Traceback" in out or text not in out:
                fail(f"{what}: refused, but not for {text!r}: {out.strip()}")
    print(f"release-metadata-selftest: ok, {len(ACCEPTED)} accepted, {len(REFUSED)} refused")


if __name__ == "__main__":
    main()
