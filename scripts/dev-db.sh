#!/usr/bin/env bash
# Development PostgreSQL 19 in podman, for running Larder and its database tests.
#
#   scripts/dev-db.sh up       start (creating it and a password on first use)
#   scripts/dev-db.sh down     stop; data is kept
#   scripts/dev-db.sh url      print the connection URL (contains the password)
#   scripts/dev-db.sh psql     open psql inside the container
#   scripts/dev-db.sh destroy  remove the container and its data volume
#
# The password lives in the untracked `.env` (LARDER_DEV_DB_PASSWORD). Never
# commit it or paste the URL into logs.
set -euo pipefail

readonly CONTAINER=larder-dev-db
readonly VOLUME=larder-dev-db-data
readonly IMAGE=docker.io/library/postgres:19
readonly PORT=55432
readonly ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
readonly ENV_FILE="$ROOT/.env"

password() {
  touch "$ENV_FILE"
  local value
  value="$(sed -n 's/^LARDER_DEV_DB_PASSWORD=//p' "$ENV_FILE" | tail -n 1)"
  if [[ -z "$value" ]]; then
    value="$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')"
    printf 'LARDER_DEV_DB_PASSWORD=%s\n' "$value" >>"$ENV_FILE"
  fi
  printf '%s' "$value"
}

running() {
  [[ "$(podman inspect -f '{{.State.Running}}' "$CONTAINER" 2>/dev/null)" == "true" ]]
}

up() {
  local pw
  pw="$(password)"
  if ! podman container exists "$CONTAINER"; then
    podman run -d --name "$CONTAINER" \
      -e POSTGRES_PASSWORD="$pw" \
      -e POSTGRES_DB=larder \
      -p "127.0.0.1:$PORT:5432" \
      -v "$VOLUME:/var/lib/postgresql" \
      "$IMAGE" >/dev/null
  elif ! running; then
    podman start "$CONTAINER" >/dev/null
  fi
  for _ in $(seq 1 60); do
    if podman exec "$CONTAINER" pg_isready -U postgres -d larder -q 2>/dev/null; then
      echo "PostgreSQL 19 ready on 127.0.0.1:$PORT (database larder)"
      return 0
    fi
    sleep 0.5
  done
  echo "PostgreSQL did not become ready; see: podman logs $CONTAINER" >&2
  return 1
}

case "${1:-}" in
  up) up ;;
  down) podman stop "$CONTAINER" >/dev/null && echo stopped ;;
  url) printf 'postgres://postgres:%s@127.0.0.1:%s/larder\n' "$(password)" "$PORT" ;;
  psql) exec podman exec -it "$CONTAINER" psql -U postgres -d larder ;;
  destroy)
    podman rm -f "$CONTAINER" >/dev/null 2>&1 || true
    podman volume rm "$VOLUME" >/dev/null 2>&1 || true
    echo "removed container and volume"
    ;;
  *)
    sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'
    exit 2
    ;;
esac
