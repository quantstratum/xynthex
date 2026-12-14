#!/bin/sh
# One Node line (ADR 0015 decision 1): frontend/.nvmrc, the engines field
# of frontend/package.json, the image of the frontend CI job and the build
# image of Docker/Dockerfile.web must name the same version. The same check
# for Rust: the build image of Docker/Dockerfile.serve names the channel of
# rust-toolchain.toml. The deployment images are pinned by digest too.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
pin=$(tr -d ' \n' < "$root/frontend/.nvmrc")
engines=$(sed -n 's/.*"node": "\([^"]*\)".*/\1/p' "$root/frontend/package.json" | head -n 1)
image=$(sed -n 's/.*node:\([0-9][0-9.]*\)-bookworm-slim.*/\1/p' "$root/.gitlab-ci.yml" | sort -u)
docker_node=$(sed -n 's/^FROM node:\([0-9][0-9.]*\)-bookworm-slim@sha256:[0-9a-f]\{64\} .*/\1/p' "$root/Docker/Dockerfile.web")
channel=$(sed -n 's/^channel = "\([^"]*\)"$/\1/p' "$root/rust-toolchain.toml")
docker_rust=$(sed -n 's/^FROM rust:\([0-9][0-9.]*\)-slim-bookworm@sha256:[0-9a-f]\{64\} .*/\1/p' "$root/Docker/Dockerfile.serve")
unpinned=$(grep -h '^FROM ' "$root/Docker/Dockerfile.serve" "$root/Docker/Dockerfile.web" | grep -v '@sha256:[0-9a-f]\{64\}' || true)
fail=0
[ "$engines" = "$pin" ] || { echo "node pin: package.json engines '$engines' != .nvmrc '$pin'"; fail=1; }
[ "$image" = "$pin" ] || { echo "node pin: CI image '$image' != .nvmrc '$pin'"; fail=1; }
[ "$docker_node" = "$pin" ] || { echo "node pin: Docker/Dockerfile.web '$docker_node' != .nvmrc '$pin' (or not pinned by digest)"; fail=1; }
[ -n "$channel" ] && [ "$docker_rust" = "$channel" ] || { echo "rust pin: Docker/Dockerfile.serve '$docker_rust' != rust-toolchain.toml '$channel' (or not pinned by digest)"; fail=1; }
[ -z "$unpinned" ] || { echo "image pin: a FROM without a digest: $unpinned"; fail=1; }
[ "$fail" = 0 ] && echo "node pin: $pin; rust pin: $channel; Docker images pinned by digest"
exit "$fail"
