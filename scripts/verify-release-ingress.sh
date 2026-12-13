#!/usr/bin/env bash
# CI only. Test the actual non-root ingress against the isolated dev stack;
# do not open the release port or contact an external database or directory.
set -euo pipefail
[[ "${GITHUB_ACTIONS:-}" == true && "${FUMISHIRU_DISPOSABLE_COMPOSE:-}" == 1 ]] || exit 2
cd "$(dirname "$0")/.."
umask 077
scratch=$(mktemp -d)
id=
cleanup() {
  if [[ -n "$id" ]]; then docker rm -f "$id" >/dev/null || :; fi
  rm -rf -- "$scratch"
}
trap cleanup EXIT
dev=(docker compose -f docker-compose.yml)
api=$("${dev[@]}" ps -q api)
web=$("${dev[@]}" ps -q web)
network=$(docker inspect -f '{{range $key,$value := .NetworkSettings.Networks}}{{$key}}{{end}}' "$api")
export FUMISHIRU_APP_IMAGE="$(docker inspect -f '{{.Config.Image}}' "$api")"
export FUMISHIRU_WEB_IMAGE="$(docker inspect -f '{{.Config.Image}}' "$web")"
[[ -n "$network" && -n "$FUMISHIRU_APP_IMAGE" && -n "$FUMISHIRU_WEB_IMAGE" ]]
export FUMISHIRU_SECRETS_DIR="$scratch" FUMISHIRU_ORIGINALS="$scratch/volume"
export FUMISHIRU_PG_HOST=pg.example.test FUMISHIRU_VOLUME_ID=ci-test
export FUMISHIRU_BIND_IP=127.0.0.1 FUMISHIRU_FQDN=kb.example.test
export FUMISHIRU_SCIM_SOURCE=10.0.0.1 OIDC_ISSUER=https://id.example.test OIDC_CLIENT_ID=ci OIDC_ROLE_MODE=manual
mkdir "$scratch/volume"
for secret in api_password worker_password session_key oidc_client_secret scim_token; do
  openssl rand -hex 32 > "$scratch/$secret"
done
openssl req -x509 -newkey rsa:2048 -nodes -sha256 -days 1 \
  -subj "/CN=$FUMISHIRU_FQDN" -addext "subjectAltName=DNS:$FUMISHIRU_FQDN" \
  -keyout "$scratch/web_key.pem" -out "$scratch/web_certificate.pem" 2>/dev/null
cp "$scratch/web_certificate.pem" "$scratch/pg_ca.pem"
# Only generated fixtures in a mode 0700 directory. No host credential is used.
chmod 0444 "$scratch/web_certificate.pem" "$scratch/web_key.pem"
rc=(docker compose -f deployment/production/compose.yml)
"${rc[@]}" config --quiet
"${rc[@]}" -f deployment/production/compose.oidc.yml -f deployment/production/compose.scim.yml config --quiet
if FUMISHIRU_VOLUME_ID='' "${rc[@]}" config --quiet >/dev/null 2>&1; then
  echo 'release profile accepted a missing volume id' >&2
  exit 1
fi

for mode in disabled restricted; do
  extra=()
  if [[ $mode == restricted ]]; then extra+=(-e FUMISHIRU_SCIM_SOURCE); fi
  id=$(docker run -d --network "$network" --read-only --tmpfs /tmp:rw,nosuid,nodev,mode=1777 \
    --user 10001:10001 --cap-drop ALL --security-opt no-new-privileges:true \
    --entrypoint /bin/sh -e FUMISHIRU_BIND_IP -e FUMISHIRU_FQDN "${extra[@]}" -p 127.0.0.1::8443 \
    -v "$PWD/deployment/production/runtime:/opt/fumi:ro" \
    -v "$scratch/web_certificate.pem:/run/secrets/web_certificate:ro" \
    -v "$scratch/web_key.pem:/run/secrets/web_key:ro" \
    "$FUMISHIRU_WEB_IMAGE" /opt/fumi/start-web.sh)
  port=$(docker port "$id" 8443/tcp)
  [[ $port =~ ^127\.0\.0\.1:([0-9]+)$ ]]
  port=${BASH_REMATCH[1]}
  origin="https://$FUMISHIRU_FQDN:$port"
  tls=(curl --silent --show-error --max-time 5 --noproxy '*' --cacert "$scratch/web_certificate.pem"
       --resolve "$FUMISHIRU_FQDN:$port:127.0.0.1")
  "${tls[@]}" --fail --retry 10 --retry-all-errors --retry-delay 1 -D "$scratch/headers" \
    "$origin/" >/dev/null || { docker logs "$id"; exit 1; }
  grep -iq '^strict-transport-security: max-age=' "$scratch/headers"
  "${tls[@]}" --fail "$origin/api/v1/auth/config" | python3 -c 'import json,sys; assert isinstance(json.load(sys.stdin),dict)'
  code=$("${tls[@]}" -o /dev/null -w '%{http_code}' "$origin/scim/v2/Users")
  if [[ $mode == disabled ]]; then [[ "$code" == 404 ]]; else [[ "$code" == 403 ]]; fi
  docker rm -f "$id" >/dev/null
  id=
done
echo 'Private TLS ingress, Web, API and SCIM route policy: OK (CI only)'
