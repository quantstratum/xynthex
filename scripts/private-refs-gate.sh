#!/bin/sh
# XM7-04 (X-M7 plan section 4): the tree that is published (the 0.1.0
# snapshot), an unpacked `.crate` or an unpacked wheel holds no private
# reference: host and runner names, home and build paths, email
# addresses, tokens, team role and reviewer tool names, private projects,
# links to the private GitLab. Contents are read as bytes whatever their
# type (`grep -a`, LC_ALL=C: `registry/**` is marked binary, a wheel
# holds a shared library); names of files, directories and symlinks and
# symlink targets are checked too; a packed file fails (unpack it first).
#
# Usage: scripts/private-refs-gate.sh [DIR...]
#   no DIR: the tree of PRIVATE_REFS_REV (default HEAD), from `git archive`,
#           so what is checked is what is committed, not the work tree
#           (an `export-ignore` attribute would leave files out);
#   DIR:    everything under each DIR, paths taken relative to it.
#
# Two pattern sets, extended regular expressions, case insensitive:
#   - the generic ones below, safe to publish (home paths, emails, private
#     addresses, token shapes);
#   - the deny list of the private names, kept OUTSIDE the public tree:
#     the file named by XYNTHEX_PRIVATE_DENY (default
#     ~/.config/xynthex/private-deny.txt; in CI a file variable), one
#     pattern per line, `#` comments; CR, BOM and trailing blanks are
#     dropped. A missing or empty deny list, one with fewer than
#     XYNTHEX_PRIVATE_DENY_MIN patterns (default 1) or an invalid pattern
#     fails the gate. UTF-16 text is not covered.
# A hit is exempt only through scripts/private-refs-allow.txt: lines
# `<path ERE><TAB><match ERE>`, each anchored whole; the path is matched
# as is, the match case insensitively.
set -eu
LC_ALL=C; export LC_ALL   # H2: bytes, not characters (BSD grep skips lines that are not valid UTF-8)
here=$(cd "$(dirname "$0")" && pwd)
DENY="${XYNTHEX_PRIVATE_DENY:-$HOME/.config/xynthex/private-deny.txt}"
ALLOW="${PRIVATE_REFS_ALLOW:-$here/private-refs-allow.txt}"
fail() { echo "private-refs-gate: $*" >&2; exit 1; }
[ -f "$DENY" ] || fail "no deny list at $DENY (set XYNTHEX_PRIVATE_DENY)"
[ -f "$ALLOW" ] || fail "no allow list at $ALLOW"

work=$(mktemp -d)
trap 'chmod -R u+rwx "$work" 2>/dev/null; rm -rf "$work"' EXIT

# H4, H10: the deny list without CR, BOM, trailing blanks, comments; never empty.
deny="$work/deny"
bom=$(printf '\357\273\277')
tr -d '\r' < "$DENY" | sed -e "1s/^$bom//" -e 's/[[:space:]]*$//' \
  | { grep -v -E '^[[:space:]]*(#|$)' || true; } > "$deny"
[ -s "$deny" ] || fail "the deny list $DENY holds no pattern"
min="${XYNTHEX_PRIVATE_DENY_MIN:-1}"
[ "$(wc -l < "$deny")" -ge "$min" ] || fail "the deny list $DENY holds fewer than $min patterns"

pat="$work/patterns"
{
  cat <<'GENERIC'
/Users/[A-Za-z0-9._-]+
/home/[A-Za-z0-9._-]+
/root/[A-Za-z0-9._-]+
\\/(Users|home|root)\\/[A-Za-z0-9._-]+
[A-Za-z]:\\+Users\\+[A-Za-z0-9._-]+
[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}
(192\.168|172\.(1[6-9]|2[0-9]|3[01])|100\.(6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7]))\.[0-9]{1,3}\.[0-9]{1,3}
[A-Za-z0-9-]+\.(local|lan|internal|ts\.net)([^A-Za-z0-9_]|$)
glpat-[A-Za-z0-9_-]{16,}
gl(rt|dt|cbt|ptt|ft|soat)-[A-Za-z0-9_-]{16,}
gh[pousr]_[A-Za-z0-9]{30,}
github_pat_[A-Za-z0-9_]{30,}
(^|[^A-Za-z0-9])cio[A-Za-z0-9]{32}
npm_[A-Za-z0-9]{36}
(^|[^A-Za-z0-9])sk-[A-Za-z0-9_-]{20,}
eyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}
AKIA[0-9A-Z]{16}
-----BEGIN [A-Z ]*PRIVATE KEY
(ssh-(rsa|ed25519|dss)|ecdsa-sha2-[a-z0-9-]+) AAAA[A-Za-z0-9+/]{20,}
xox[abpr]-[A-Za-z0-9-]{10,}
pypi-AgE[A-Za-z0-9_-]{20,}
GENERIC
  cat "$deny"
} > "$pat"
# H1: every pattern compiles (grep exits 2 on a bad ERE; 1 is "no match").
rc=0; grep -E -f "$pat" /dev/null > /dev/null 2> "$work/err" || rc=$?
{ [ "$rc" -le 1 ] && [ ! -s "$work/err" ]; } || { cat "$work/err" >&2; fail "a pattern is not a valid ERE"; }

# H6: with no DIR, the committed tree, not the work tree.
git_mode=0
if [ "$#" -eq 0 ]; then
  git_mode=1
  mkdir "$work/tree"
  git archive --format=tar -o "$work/tree.tar" "${PRIVATE_REFS_REV:-HEAD}"
  tar -x -f "$work/tree.tar" -C "$work/tree"
  set -- "$work/tree"
fi

hits="$work/hits"; : > "$hits"; total=0
for d in "$@"; do
  [ -d "$d" ] || fail "$d is not a directory"
  if [ "$git_mode" = 1 ]; then prefix=""; else prefix="${d%/}/"; fi
  # H5: paths relative to the directory, so where it lives never matches.
  (
    cd "$d"
    find . -type f -print0 > "$work/files"
    if [ -s "$work/files" ]; then
      # Contents: `path:line:match`, the match alone so a binary line stays short.
      xargs -0 grep -a -H -n -o -i -E -f "$pat" -- < "$work/files" > "$work/c" 2> "$work/err" || true
      # H1: a file that grep could not read is a failure, not a clean file.
      [ ! -s "$work/err" ] || { cat "$work/err" >&2; fail "grep could not read every file under $d"; }
      awk -v p="$prefix" '{ sub(/^\.\//, ""); print p $0 }' "$work/c" >> "$hits"
    fi
    # Names of files, directories and symlinks, and symlink targets: `path:name:match`.
    find . -mindepth 1 -print | sed 's|^\./||' > "$work/names"
    find . -type l -print | while IFS= read -r l; do
      printf '%s -> %s\n' "${l#./}" "$(readlink "$l")"
    done >> "$work/names"
    grep -i -E -f "$pat" "$work/names" > "$work/badnames" || true
    while IFS= read -r f; do
      printf '%s\n' "$f" | grep -o -i -E -f "$pat" | awk -v f="$prefix$f" '{ print f ":name:" $0 }'
    done < "$work/badnames" >> "$hits"
    # H5: a packed or compressed file hides its contents from grep.
    find . -type f \( -name '*.crate' -o -name '*.whl' -o -name '*.zip' -o -name '*.tar' \
      -o -name '*.tgz' -o -name '*.gz' -o -name '*.zst' -o -name '*.xz' -o -name '*.bz2' \) -print \
      | sed 's|^\./||' | awk -v p="$prefix" '{ print p $0 ":packed:unpack it first" }' >> "$hits"
    tr -cd '\0' < "$work/files" | wc -c | tr -d ' ' > "$work/n"
  )
  total=$((total + $(cat "$work/n")))
done
[ "$total" -gt 0 ] || fail "no files to check"

bad=$(awk -v allow="$ALLOW" '
  BEGIN {
    while ((getline line < allow) > 0) {
      if (line ~ /^[[:space:]]*(#|$)/) continue
      n = split(line, a, "\t")
      if (n != 2) { print "allow list: bad line: " line; continue }
      # H9: the whole alternation is anchored.
      ap[++k] = "^(" a[1] ")$"; am[k] = "^(" tolower(a[2]) ")$"
    }
  }
  {
    path = $0; sub(/:.*/, "", path)
    m = $0; sub(/^[^:]*:[^:]*:/, "", m)
    for (i = 1; i <= k; i++) if (path ~ ap[i] && tolower(m) ~ am[i]) next
    print
  }' "$hits")
if [ -n "$bad" ]; then
  echo "private-refs-gate: private references found:" >&2
  printf '%s\n' "$bad" >&2
  exit 1
fi
echo "private-refs-gate: $total files clean ($(wc -l < "$pat" | tr -d ' ') patterns, $(wc -l < "$deny" | tr -d ' ') from the deny list)"
