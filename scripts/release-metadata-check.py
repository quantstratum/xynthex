#!/usr/bin/env python3
"""XM7-07 (X-M7 plan, row XM7-07): the release metadata checks.

- every workspace member has the workspace version, and the wheel takes
  it (`dynamic = ["version"]` in its pyproject.toml);
- licenses: `license = "MIT"` on every member, `MIT AND Apache-2.0` on
  `xynthex-fix` (its dict/ is derived from FIX Orchestra), `MIT` in the
  wheel's pyproject.toml, the root LICENSE and the wheel's link to it
  present (LICENSE inside each `.crate` is checked by
  scripts/package-check.sh, inside each wheel by scripts/wheel-release.sh);
- the 16 crates of plan 2.1 and xynthex-history (XM9-M1b: the edge,
  the scenarios and the binary depend on it) are exactly the members cargo would publish:
  `publish = true` on them, `publish = false` on every other member;
- every external requirement of the 17 manifests (all dependency tables,
  target specific ones included, and the workspace entries they inherit)
  is MAJOR.MINOR: `X.Y`, no operator, no patch, no git, no path; every
  requirement on one of the 17 is the MAJOR.MINOR of the workspace version;
- the placeholder grep of plan row XM7-07 (the placeholder of the public
  repository URL and a CHANGELOG heading without its date, in every
  tracked file but the plan). Without `--tag` the one hit allowed is the
  CHANGELOG heading of the workspace version, so the grep is exercised on
  every branch pipeline and the tag needs only the date;
- with `--tag TAG` (CI on tags `v*`): TAG is `v` and the workspace version,
  and the grep finds nothing.

Usage: scripts/release-metadata-check.py [--tag TAG] [ROOT]
Needs Python 3.11 or later (tomllib) and git; stdlib only.
"""
import argparse
import re
import subprocess
import sys
from pathlib import Path

if sys.version_info < (3, 11):
    sys.exit("release-metadata-check: needs Python 3.11 or later (tomllib)")
import tomllib

PUBLISHED = [
    "xynthex-types", "xynthex-kernels", "xynthex-tape", "xynthex-core",
    "xynthex-driver", "xynthex-gateway", "xynthex-agents", "xynthex-fix",
    "xynthex-sbe", "xynthex-history", "xynthex-ws", "xynthex-metrics", "xynthex-scenarios",
    "xynthex-registry", "xynthex-rl", "xynthex-bench", "xynthex-cli",
]
LICENSES = {"xynthex-fix": "MIT AND Apache-2.0"}
MAJOR_MINOR = re.compile(r"[0-9]+\.[0-9]+")
DEP_TABLES = ("dependencies", "dev-dependencies", "build-dependencies")
SOURCES = ("git", "path", "registry", "registry-index", "branch", "rev", "tag")
# In two pieces each: this file is one of the files the grep reads.
PLACEHOLDERS = ("PUBLIC_REPO" "_URL", r"\] - " "unreleased")

errors = []


def err(msg):
    errors.append(msg)


def inherited(pkg, key, wpkg):
    v = pkg.get(key)
    if isinstance(v, dict) and v.get("workspace") is True:
        return wpkg.get(key)
    return v


def dep_tables(manifest):
    for t in DEP_TABLES:
        yield t, manifest.get(t, {})
    for cfg, tables in manifest.get("target", {}).items():
        for t in DEP_TABLES:
            yield f"target.{cfg}.{t}", tables.get(t, {})


def main(argv):
    ap = argparse.ArgumentParser(add_help=False)
    ap.add_argument("--tag", metavar="TAG")
    ap.add_argument("root", nargs="?", default=".")
    args = ap.parse_args(argv)
    root = Path(args.root).resolve()
    ws = tomllib.loads((root / "Cargo.toml").read_text())
    wpkg = ws["workspace"]["package"]
    wdeps = ws["workspace"].get("dependencies", {})
    version = wpkg["version"]
    internal_req = ".".join(version.split(".")[:2])
    if not (root / "LICENSE").is_file():
        err("no LICENSE at the root")
    if not (root / "crates/xynthex-rl-py/LICENSE").is_file():
        err("no crates/xynthex-rl-py/LICENSE (the link to the root LICENSE)")
    if wpkg.get("license") != "MIT":
        err(f"[workspace.package] license is {wpkg.get('license')!r}, not 'MIT'")

    members = {}
    for m in ws["workspace"]["members"]:
        man = tomllib.loads((root / m / "Cargo.toml").read_text())
        members[man["package"]["name"]] = man
    for name in PUBLISHED:
        if name not in members:
            err(f"{name}: not a workspace member")

    for name, man in sorted(members.items()):
        pkg = man["package"]
        v = inherited(pkg, "version", wpkg)
        if v != version:
            err(f"{name}: version {v!r}, workspace {version!r}")
        lic = inherited(pkg, "license", wpkg)
        want = LICENSES.get(name, "MIT")
        if lic != want:
            err(f"{name}: license {lic!r}, want {want!r}")
        # Exactly true or false: a registry list or an inherited value
        # would publish too, so neither passes for `false`.
        publish = inherited(pkg, "publish", wpkg) if "publish" in pkg else True
        if publish is not (name in PUBLISHED):
            err(f"{name}: publish = {publish!r}, plan 2.1 says {name in PUBLISHED}")
        if name not in PUBLISHED:
            continue
        for table, deps in dep_tables(man):
            for dep, spec in deps.items():
                if isinstance(spec, dict) and spec.get("workspace") is True:
                    spec = wdeps.get(dep)
                    where = f"[workspace.dependencies] {dep} (from {name})"
                else:
                    where = f"{name} [{table}] {dep}"
                if spec is None:
                    err(f"{where}: inherited but not in [workspace.dependencies]")
                    continue
                if isinstance(spec, str):
                    spec = {"version": spec}
                req = spec.get("version")
                target = spec.get("package", dep)
                if target in members:
                    # Internal: a path with the requirement of the release;
                    # the unpublished ones are path only (cargo strips them).
                    if target in PUBLISHED and req != internal_req:
                        err(f"{where}: requirement {req!r}, want {internal_req!r}")
                    continue
                for bad in SOURCES:
                    if bad in spec:
                        err(f"{where}: `{bad}` source")
                if req is None or not MAJOR_MINOR.fullmatch(req):
                    err(f"{where}: requirement {req!r} is not MAJOR.MINOR")

    py = tomllib.loads((root / "crates/xynthex-rl-py/pyproject.toml").read_text())
    proj = py.get("project", {})
    if "version" in proj or "version" not in proj.get("dynamic", []):
        err("xynthex-rl-py pyproject.toml: version must be dynamic (the workspace version)")
    if proj.get("license") != "MIT":
        err(f"xynthex-rl-py pyproject.toml: license {proj.get('license')!r}, not 'MIT'")
    if "LICENSE" not in proj.get("license-files", []):
        err("xynthex-rl-py pyproject.toml: LICENSE not in license-files")

    if args.tag is not None and args.tag != f"v{version}":
        err(f"tag {args.tag!r} is not 'v{version}' (the workspace version)")
    r = subprocess.run(
        ["git", "grep", "-n", "-e", PLACEHOLDERS[0], "-e", PLACEHOLDERS[1],
         "--", ":!docs/plan/x-m7.md"],
        cwd=root, capture_output=True, text=True)
    if r.returncode == 0:
        hits = r.stdout.rstrip().splitlines()
        if args.tag is None:
            pending = re.compile(
                r"CHANGELOG\.md:[0-9]+:## \[" + re.escape(version) + PLACEHOLDERS[1])
            hits = [h for h in hits if not pending.fullmatch(h)]
        if hits:
            err("placeholders left:\n" + "\n".join(hits))
    elif r.returncode != 1:
        err(f"git grep failed ({r.returncode}): {r.stderr.strip()}")

    if errors:
        for e in errors:
            print(f"release-metadata-check: {e}", file=sys.stderr)
        return 1
    print(f"release-metadata-check: {len(members)} members at {version}, "
          f"{len(PUBLISHED)} published, licenses and requirements ok"
          + (f", no placeholders (tag {args.tag})" if args.tag else ""))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
