#!/usr/bin/env bash
# Opt-in only. Never create a probe in raw/, imports/ or a production project.
set -euo pipefail
[ "${FUMISHIRU_DISPOSABLE_COMPOSE:-}" = 1 ] || { echo '使い捨て Compose 専用です' >&2; exit 2; }
cd "$(dirname "$0")/.."
run() { docker compose -f docker-compose.yml exec -T "$1" sh -ec "$2" -- "${@:3}"; }
probe=$(run api 'umask 077; mktemp -d /data/.fumishiru-io.XXXXXXXX')
[[ "$probe" =~ ^/data/\.fumishiru-io\.[0-9A-Za-z]{8}$ ]] || exit 1
cleanup() { run api 'rm -f -- "$1/request" "$1/reply"; rmdir "$1"' "$probe"; }
trap cleanup EXIT
nonce=$(openssl rand -hex 16)
run api 'printf %s "$2" > "$1/request"' "$probe" "$nonce"
run worker 'test "$(cat "$1/request")" = "$2"; printf %s "$2" > "$1/reply"' "$probe" "$nonce"
run api 'test "$(cat "$1/reply")" = "$2"' "$probe" "$nonce"
echo '使い捨て原本領域: API ↔ worker 読み書き OK'
