#!/bin/sh
# Exercise the mark2 binary with a local stub, optionally also a live model.
set -eu
if [ "$#" -gt 1 ] || { [ "$#" -eq 1 ] && [ "$1" != "--live" ]; }; then
    echo 'Usage: check-e2e.sh [--live]' >&2
    exit 2
fi

cd "$(dirname "$0")/.."
echo 'E2E: CLI with a loopback provider stub' >&2
cargo test -p mark2-cli --test stdin_prompt

if [ "$#" -eq 1 ]; then
    echo 'E2E: CLI with the configured local model' >&2
    exec cargo test -p mark2-cli --test e2e_local -- --ignored --test-threads=1
fi
