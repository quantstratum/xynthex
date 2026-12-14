#!/bin/sh
# Builds the two images of the Swarm stack (Docker/docker-compose.yml,
# docs/deploy.md) for linux/amd64 from one commit and, with --push, pushes
# them and prints their digests.
#
# The context is a clean shallow clone of that commit, not the work tree:
# it is small, never dirty, and the script works from a worktree too. The
# tag is `<workspace version>-<short commit>`; the images carry the label
# org.opencontainers.image.revision.
#
# Usage: scripts/docker-images.sh [--push] [<commit>]   (default HEAD)
#   XYNTHEX_IMAGE_REPO  the repository prefix, required (the registry path
#                       the stack's XYNTHEX_IMAGE_REPO names)
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
repo=${XYNTHEX_IMAGE_REPO:?set XYNTHEX_IMAGE_REPO to the registry path of the images}
push=0
rev=HEAD
for arg in "$@"; do
    case $arg in
        --push) push=1 ;;
        -*) echo "usage: scripts/docker-images.sh [--push] [<commit>]" >&2; exit 2 ;;
        *) rev=$arg ;;
    esac
done
commit=$(git -C "$root" rev-parse --verify "$rev^{commit}")
short=$(git -C "$root" rev-parse --short=8 "$commit")
version=$(git -C "$root" show "$commit:Cargo.toml" | sed -n 's/^version = "\([^"]*\)"$/\1/p' | head -n 1)
[ -n "$version" ] || { echo "docker-images: no workspace version at $short" >&2; exit 2; }
tag="$version-$short"
if [ -n "$(git -C "$root" status --porcelain --untracked-files=no)" ]; then
    echo "docker-images: the work tree has uncommitted changes; building the commit $short, not them" >&2
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/xynthex-images.XXXXXX")
trap 'rm -rf "$work"' EXIT INT TERM
src="$work/src"
git init -q "$src"
git -C "$src" fetch -q --depth 1 "file://$root" "$commit"
git -C "$src" -c advice.detachedHead=false checkout -q FETCH_HEAD

for name in serve web; do
    DOCKER_BUILDKIT=1 docker build --platform linux/amd64 \
        --build-arg "REVISION=$commit" \
        -f "$src/Docker/Dockerfile.$name" -t "$repo/$name:$tag" "$src"
done
if [ "$push" = 1 ]; then
    for name in serve web; do
        docker push "$repo/$name:$tag" >&2
        digest=$(docker inspect --format '{{range .RepoDigests}}{{println .}}{{end}}' "$repo/$name:$tag" |
            grep -F "$repo/$name@" | head -n 1 | sed 's/.*@//')
        echo "docker-images: $repo/$name:$tag@$digest"
    done
else
    echo "docker-images: built $repo/serve:$tag and $repo/web:$tag (linux/amd64), not pushed"
fi
