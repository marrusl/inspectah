#!/usr/bin/env bash
# Tests for scripts/setup-dev.sh.
#
# Runs the script in a throwaway git repository and checks core.hooksPath
# and what the script printed.
# Run from anywhere: scripts/tests/setup-dev-test.sh
# Written for bash 3.2 (macOS /bin/bash).
set -euo pipefail

REPO_ROOT=$(cd "$(dirname "$0")/../.." && pwd)
SCRIPT="$REPO_ROOT/scripts/setup-dev.sh"

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

failures=0
passes=0

fail() {
    echo "FAIL: $*" >&2
    failures=$((failures + 1))
}

ok() {
    echo "ok: $*"
    passes=$((passes + 1))
}

R="$WORK/repo"
git init -q "$R"
mkdir -p "$R/sub"

OUT=
RC=0
# run_setup <directory>: run the script from that directory.
run_setup() {
    RC=0
    OUT=$(cd "$1" && "$SCRIPT" 2>&1) || RC=$?
}

hooks_path() {
    git -C "$R" config --local --get core.hooksPath || true
}

# check <description> <expected hooksPath> <expected output fragment>
check() {
    if [ "$RC" -ne 0 ]; then
        fail "$1: exit $RC: $OUT"
    elif [ "$(hooks_path)" != "$2" ]; then
        fail "$1: core.hooksPath is '$(hooks_path)', want '$2'"
    else
        case "$OUT" in
            *"$3"*) ok "$1" ;;
            *) fail "$1: output lacks '$3': $OUT" ;;
        esac
    fi
}

run_setup "$R/sub"
check "a fresh clone gets core.hooksPath, from any directory" .githooks \
    "set core.hooksPath to .githooks"

run_setup "$R"
check "a second run changes nothing and says so" .githooks "already .githooks"

git -C "$R" config core.hooksPath /elsewhere
run_setup "$R"
check "a different value is replaced and named" .githooks "was /elsewhere"

echo
echo "$passes passed, $failures failed"
[ "$failures" -eq 0 ]
