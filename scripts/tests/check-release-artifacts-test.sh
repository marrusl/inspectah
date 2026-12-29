#!/usr/bin/env bash
# Tests for scripts/check-release-artifacts.sh.
#
# Drives the script against folders of small stand-in files. release.yml runs
# the same script on the real release artifacts.
# Run from anywhere: scripts/tests/check-release-artifacts-test.sh
# Written for bash 3.2 (macOS /bin/bash).
set -euo pipefail

REPO_ROOT=$(cd "$(dirname "$0")/../.." && pwd)
SCRIPT="$REPO_ROOT/scripts/check-release-artifacts.sh"

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

failures=0
passes=0

# expect <0|1> <description> <text the output must contain> <expected list>
# Runs the script on $WORK/dist and checks its exit status and output. The
# text ties each failure to its own reason, so one check cannot stand in for
# another.
expect() {
    local want=$1 desc=$2 text=$3 list=$4 got=0
    "$SCRIPT" "$WORK/dist" "$list" > "$WORK/out" 2>&1 || got=$?
    if [ "$got" -eq "$want" ] && grep -qF -- "$text" "$WORK/out" &&
        { [ "$want" -eq 0 ] || grep -q '^::error::' "$WORK/out"; }; then
        echo "ok: $desc"
        passes=$((passes + 1))
    else
        echo "FAIL: $desc (exit ${got})" >&2
        sed 's/^/    /' "$WORK/out" >&2
        failures=$((failures + 1))
    fi
}

digest() {
    printf '%s' "$1" | shasum -a 256 | cut -d' ' -f1
}

# A fresh dist holding the two good files.
reset() {
    rm -rf "$WORK/dist"
    mkdir "$WORK/dist"
    printf 'one' > "$WORK/dist/app-one"
    printf 'two' > "$WORK/dist/app-two"
}

ONE="$(digest one)  app-one"
TWO="$(digest two)  app-two"
GOOD="$ONE
$TWO"
DIFFERS="not the files the build legs reported"
MALFORMED="from the build legs, got"

reset
expect 0 "accepts exactly the expected files" "$ONE" "$GOOD"
expect 0 "accepts the list in another order" "$ONE" "$TWO
$ONE"

printf 'changed' > "$WORK/dist/app-one"
expect 1 "rejects a changed file" "$DIFFERS" "$GOOD"

reset
printf 'two' > "$WORK/dist/app-one"
printf 'one' > "$WORK/dist/app-two"
expect 1 "rejects two files swapped" "$DIFFERS" "$GOOD"

reset
rm "$WORK/dist/app-two"
expect 1 "rejects a missing file" "$DIFFERS" "$GOOD"

reset
printf 'x' > "$WORK/dist/app-three"
expect 1 "rejects an extra file" "$DIFFERS" "$GOOD"

reset
printf 'x' > "$WORK/dist/.hidden"
expect 1 "rejects a hidden file" "unexpected file .hidden" "$GOOD"

reset
mkdir "$WORK/dist/subdir"
expect 1 "rejects a subdirectory" "subdir in $WORK/dist is not a regular file" "$GOOD"

reset
mv "$WORK/dist/app-two" "$WORK/two"
ln -s "$WORK/two" "$WORK/dist/app-two"
expect 1 "rejects a symlink to the right bytes" "app-two in $WORK/dist is not a regular file" "$GOOD"

reset
printf 'x' > "$WORK/dist/app three"
expect 1 "rejects a name with a space" "unexpected file" "$GOOD"

# One file whose name spells the second line of the expected list. Printed
# as is, it would read as both files.
reset
rm "$WORK/dist/app-one" "$WORK/dist/app-two"
printf 'one' > "$WORK/dist/app-one
$TWO"
expect 1 "rejects a name with a newline that forges a line" "unexpected file" "$GOOD"

reset
rm "$WORK/dist/app-one" "$WORK/dist/app-two"
expect 1 "rejects an empty folder" "is empty" "$GOOD"
expect 1 "rejects an empty folder with an empty list" "$MALFORMED" ""
rmdir "$WORK/dist"
expect 1 "rejects a missing folder" "is not a folder" "$GOOD"

reset
expect 1 "rejects an empty list" "$MALFORMED" ""
expect 1 "rejects an empty digest" "$MALFORMED" "$ONE
  app-two"
rm "$WORK/dist/app-two"
expect 1 "rejects an empty digest for a file that is missing" "$MALFORMED" "$ONE
  app-two"

reset
expect 1 "rejects a short digest" "$MALFORMED" "$ONE
abc123  app-two"
expect 1 "rejects a line with no name" "$MALFORMED" "$ONE
$(digest two)  "
expect 1 "rejects a blank line" "$MALFORMED" "$ONE

$TWO"
expect 1 "rejects a file listed twice" "$DIFFERS" "$GOOD
$TWO"

echo "${passes} passed, ${failures} failed"
[ "$failures" -eq 0 ]
