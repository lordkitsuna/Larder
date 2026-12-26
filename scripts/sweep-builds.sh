#!/usr/bin/env bash
# Deletes build output that no build has used for DAYS days (default 2), so
# old builds don't pile up on the shared disk. Run it after each build
# (AGENTS.md "Quirks").
#
# cargo-sweep would do this, but 0.8.0 knows only Cargo's old layout
# (`.fingerprint/`, `deps/`); Cargo 1.100 keeps each unit in
# `target/.../build/<crate>/<hash>/`. A unit Cargo still uses has its
# fingerprint read on every build, which updates the files' access time, so a
# unit folder none of whose files was read or written within DAYS days is
# stale. The default is 2 because `relatime` updates an access time at most
# once a day. Incremental caches go the same way. Nothing else is touched.
#
# Usage: scripts/sweep-builds.sh [--dry-run] [DAYS]
set -euo pipefail
cd "$(dirname "$0")/.."

dry_run=false
if [[ ${1:-} == --dry-run ]]; then
  dry_run=true
  shift
fi
days=${1:-2}
if [[ ! $days =~ ^[0-9]+$ ]] || ((days < 1)); then
  echo "usage: $0 [--dry-run] [DAYS], DAYS a whole number of at least 1" >&2
  exit 2
fi
minutes=$((days * 24 * 60))
[[ -d target ]] || exit 0

# Refuse while a build holds one of the target locks.
while IFS= read -r -d '' lock; do
  if ! flock -n "$lock" true; then
    echo "a build is running ($lock); try again when it has finished" >&2
    exit 1
  fi
done < <(find target -name .cargo-lock -type f -print0)

before=$(du -sh target | cut -f1)
count=0
while IFS= read -r -d '' unit; do
  # Files only: listing a folder (as this script does) updates the folder's
  # own access time, not its files'.
  if [[ -n $(find "$unit" -type f \( -amin -"$minutes" -o -mmin -"$minutes" \) -print -quit) ]]; then
    continue
  fi
  # A folder without files counts by its own change time.
  if [[ -z $(find "$unit" -type f -print -quit) && -n $(find "$unit" -maxdepth 0 -mmin -"$minutes" -print) ]]; then
    continue
  fi
  count=$((count + 1))
  if $dry_run; then
    echo "would remove $unit ($(du -sh "$unit" | cut -f1))"
  else
    rm -rf -- "${unit:?}"
  fi
done < <(find target -regextype posix-extended -type d \
  \( -regex '.*/build/[^/]+/[0-9a-f]{16}' -o -regex '.*/incremental/[^/]+' \) -print0 -prune)

if $dry_run; then
  echo "would remove $count unused for $days days; target is $before"
else
  echo "removed $count unused for $days days; target: $before -> $(du -sh target | cut -f1)"
fi
