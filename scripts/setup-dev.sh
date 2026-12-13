#!/usr/bin/env bash
# Set up a clone for development: point git at the committed hooks in
# .githooks/. Git runs hooks only from .git/hooks unless core.hooksPath says
# otherwise, so without this the hooks never run and nothing warns you.
#
# Safe to run again; it prints what it did. Run from anywhere in the clone:
#   scripts/setup-dev.sh
set -euo pipefail

HOOKS_PATH=.githooks

cd "$(git rev-parse --show-toplevel)"

# git config --get exits 1 when the key is unset; any other failure is real.
rc=0
current=$(git config --local --get core.hooksPath) || rc=$?
if [ "$rc" -ne 0 ] && [ "$rc" -ne 1 ]; then
    echo "setup-dev: cannot read core.hooksPath (git config exit $rc)" >&2
    exit 1
fi

if [ "$current" = "$HOOKS_PATH" ]; then
    echo "setup-dev: core.hooksPath is already $HOOKS_PATH, nothing to do"
    exit 0
fi

git config --local core.hooksPath "$HOOKS_PATH"
if [ -n "$current" ]; then
    echo "setup-dev: set core.hooksPath to $HOOKS_PATH (was $current)"
else
    echo "setup-dev: set core.hooksPath to $HOOKS_PATH"
fi
