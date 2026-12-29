#!/usr/bin/env bash
# Checks that a folder of downloaded release artifacts holds exactly the
# files the build legs made. Called by .github/workflows/release.yml; tested
# by scripts/tests/check-release-artifacts-test.sh.
#
#   check-release-artifacts.sh <folder> <expected>
#       <expected> is one `<sha256>  <name>` line per file, as sha256sum
#       prints them. The folder must hold those files, with those digests,
#       and nothing else.
#
# A changed, missing, extra or hidden file fails, and so does an entry that
# is not a regular file. An expected line that is not a full digest and a
# plain name fails too: a build leg that reported no digest leaves one.
#
# A failed check prints an `::error::` line and exits 1. A tool that fails
# on its own, such as `sort`, can also stop the run, without that line.
# Written for bash 3.2 (macOS /bin/bash).
set -euo pipefail
export LC_ALL=C

usage() {
    echo "usage: $0 <folder> <expected>" >&2
    exit 2
}

error() {
    echo "::error::$*; do not release these files" >&2
    exit 1
}

[ $# -eq 2 ] || usage
dir=$1 expected=$2

# Names are held to these characters on both sides. A newline in a file name
# could otherwise forge a second line in the list compared below.
NAME='[A-Za-z0-9][A-Za-z0-9._-]*'
NAME_RE="^${NAME}\$"
LINE_RE="^[0-9a-f]{64}  ${NAME}\$"

[ -d "$dir" ] || error "${dir} is not a folder"

# An empty list is one empty line here, so it fails as well.
while IFS= read -r line; do
    [[ "$line" =~ $LINE_RE ]] || error "expected '<sha256>  <name>' from the build legs, got '${line}'"
done <<< "$expected"

shopt -s dotglob nullglob
actual=
for path in "$dir"/*; do
    name=${path##*/}
    [[ "$name" =~ $NAME_RE ]] || error "unexpected file $(printf '%q' "$name") in ${dir}"
    if [ -L "$path" ] || [ ! -f "$path" ]; then
        error "${name} in ${dir} is not a regular file"
    fi
    # shasum, not sha256sum: older macOS has only shasum.
    digest=$(shasum -a 256 < "$path" | cut -d' ' -f1) || error "could not read ${name} in ${dir}"
    actual="${actual}${actual:+$'\n'}${digest}  ${name}"
done
[ -n "$actual" ] || error "${dir} is empty"

# Sorted into variables, not inside the diff: a sort that failed there would
# go unseen, and two empty lists compare equal.
expected=$(sort <<< "$expected")
actual=$(sort <<< "$actual")
if [ "$expected" != "$actual" ]; then
    diff <(echo "$expected") <(echo "$actual") >&2 || true
    error "the artifacts are not the files the build legs reported (< expected, > downloaded)"
fi
echo "$actual"
