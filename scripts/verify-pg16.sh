#!/usr/bin/env bash
# 使い捨て PostgreSQL に対する読み取り専用の前提チェック。
set -euo pipefail
db="${1:-postgres}"
version="$(psql -X --set=ON_ERROR_STOP=1 --dbname="$db" -Atc 'SHOW server_version_num;')"
if [[ ! "$version" =~ ^16[0-9]{4}$ ]]; then
  printf 'PostgreSQL 16 is required; server_version_num=%s\n' "$version" >&2
  exit 1
fi
available="$(psql -X --set=ON_ERROR_STOP=1 --dbname="$db" -Atc "SELECT count(*) FROM pg_available_extensions WHERE name IN ('vector', 'pg_trgm');")"
if [[ "$available" != 2 ]]; then
  printf 'PostgreSQL 16 requires vector and pg_trgm.\n' >&2
  exit 1
fi
printf 'PostgreSQL 16 and required extensions available (%s).\n' "$version"
