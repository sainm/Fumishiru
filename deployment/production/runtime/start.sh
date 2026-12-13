#!/bin/sh
set -eu
umask 077
. /opt/fumi/guard.sh
: "${FUMISHIRU_VOLUME_ID:?}" "${FUMISHIRU_PG_HOST:?}"
hostname_ok "$FUMISHIRU_PG_HOST" || deny 'invalid PG16 hostname'
[ -s /run/secrets/pg_ca ] || deny 'PG16 CA certificate is required'
case "${1:-}" in
  api)
    role=systivra_app
    hostname_ok "${FUMISHIRU_FQDN:?}" || deny 'invalid DNS name'
    [ "${PUBLIC_BASE_URL:-}" = "https://$FUMISHIRU_FQDN" ] && [ "${SESSION_COOKIE_SECURE:-}" = true ] ||
      deny 'HTTPS and Secure cookies required'
    case "${SESSION_IDLE_MINUTES:-}" in ''|0*|*[!0-9]*) deny 'idle timeout required' ;; esac
    [ "$SESSION_IDLE_MINUTES" -le 720 ] || deny 'idle timeout must be at most 720 minutes'
    SESSION_SECRET=$(secret /run/secrets/session_key 32)
    export SESSION_SECRET
    if [ "${FUMISHIRU_SCIM:-0}" = 1 ]; then
      SCIM_BEARER_TOKEN=$(secret /run/secrets/scim_token 32)
      export SCIM_BEARER_TOKEN
    fi
    if [ "${FUMISHIRU_OIDC:-0}" = 1 ]; then
      case "${OIDC_ISSUER:-}" in https://?*) ;; *) deny 'HTTPS issuer required' ;; esac
      : "${OIDC_CLIENT_ID:?}"
      case "${OIDC_ROLE_MODE:-}" in manual|directory) ;; *) deny 'OIDC role mode required' ;; esac
      OIDC_CLIENT_SECRET=$(secret /run/secrets/oidc_client_secret 1)
      export OIDC_CLIENT_SECRET
    fi
    fumishiru-check-originals --readable
    ;;
  worker)
    role=systivra_scheduler
    fumishiru-check-originals
    ;;
  *) deny 'expected api or worker' ;;
esac
# Percent encode the password byte by byte. A password must never set URL options.
password=$(secret "/run/secrets/${1}_password" 16)
encoded=$(printf %s "$password" | od -An -v -tx1 | awk '{for (i=1;i<=NF;i++) printf "%%%s", $i}')
[ -n "$encoded" ] || deny 'invalid PG16 password'
DATABASE_URL="postgres://$role:$encoded@$FUMISHIRU_PG_HOST:5432/systivra?sslmode=verify-full&sslrootcert=/run/secrets/pg_ca"
export DATABASE_URL
unset password encoded
exec "fumishiru-$1"
