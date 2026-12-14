#!/bin/sh
# The frontend checks of ADR 0015 decision 8, shared by `make frontend-ci`
# and the CI job (the Node image has no make): the Node pin, install from
# the lockfile, format, lint with zero warnings, type check, tests and the
# production build.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
sh "$root/scripts/node-pin-check.sh"
cd "$root/frontend"
npm ci
npm run ci
