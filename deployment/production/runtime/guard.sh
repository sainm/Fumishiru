#!/bin/sh
# Shell helpers shared by the non-root containers. No eval/source of config or credentials.
deny() { echo "Fumishiru: $1" >&2; exit 1; }
hostname_ok() {
  printf '%s\n' "$1" | awk -F. '
    NR!=1 || NF<2 || $NF !~ /[a-z]/ || length($0)>253 {exit 1}
    {for (i=1;i<=NF;i++) if (length($i)>63 || $i !~ /^[a-z0-9]([a-z0-9-]*[a-z0-9])?$/) exit 1}'
}
private_ipv4() {
  printf '%s\n' "$1" | awk -F. '
    NR!=1 || NF!=4 {exit 1}
    {for (i=1;i<=NF;i++) if ($i !~ /^(0|[1-9][0-9]?[0-9]?)$/ || $i>255) exit 1}
    !($1==10 || ($1==172 && $2>=16 && $2<=31) || ($1==192 && $2==168) || $0=="127.0.0.1"){exit 1}'
}
secret() {
  # Single nonempty line; the caller specifies a minimum length in bytes.
  [ -f "$1" ] && [ -r "$1" ] || deny "secret file missing or unreadable"
  LC_ALL=C awk -v min="$2" 'NR!=1 || length($0)<min || length($0)>4096 || /[[:cntrl:]]/ || /^[[:space:]]*$/ {exit 1}
    END {if (NR!=1) exit 1}' "$1" || deny "secret file has invalid format"
  cat "$1"
}
