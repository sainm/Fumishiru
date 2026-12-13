#!/bin/sh
set -eu
umask 077
. /opt/fumi/guard.sh
hostname_ok "${FUMISHIRU_FQDN:?}" || deny 'invalid private DNS name'
private_ipv4 "${FUMISHIRU_BIND_IP:?}" || deny 'ingress must bind a private IPv4 address'
SCIM_POLICY='return 404;'
if [ -n "${FUMISHIRU_SCIM_SOURCE:-}" ]; then
  private_ipv4 "$FUMISHIRU_SCIM_SOURCE" || deny 'invalid private directory gateway IPv4'
  SCIM_POLICY="allow $FUMISHIRU_SCIM_SOURCE; deny all;"
fi
export SCIM_POLICY
envsubst '$FUMISHIRU_FQDN $SCIM_POLICY' < /opt/fumi/nginx.conf.template > /tmp/fumi-nginx.conf
nginx -qt -c /tmp/fumi-nginx.conf
exec nginx -c /tmp/fumi-nginx.conf -g 'daemon off;'
