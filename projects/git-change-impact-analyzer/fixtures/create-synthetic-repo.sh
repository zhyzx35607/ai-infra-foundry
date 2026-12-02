#!/bin/sh
set -eu
repo=$1
mkdir -p "$repo"
git -C "$repo" init -q
git -C "$repo" config user.name Fixture
git -C "$repo" config user.email fixture@example.invalid
commit() { git -C "$repo" add -A; GIT_AUTHOR_DATE="$1" GIT_COMMITTER_DATE="$1" git -C "$repo" commit -qm "$2"; }
mkdir -p "$repo/src" "$repo/docs"
printf 'pub fn core() { }\n' > "$repo/src/core.rs"
printf 'initial docs\n' > "$repo/docs/guide.md"
commit 2020-01-01T00:00:00Z 'initial'
printf 'pub fn core() { changed }\n' > "$repo/src/core.rs"
printf 'related change\n' > "$repo/docs/guide.md"
commit 2020-01-02T00:00:00Z 'core and guide'
git -C "$repo" mv docs/guide.md docs/manual.md
commit 2020-01-03T00:00:00Z 'rename guide'
printf 'pub fn core() { changed again }\n' > "$repo/src/core.rs"
commit 2020-01-04T00:00:00Z 'core only'
