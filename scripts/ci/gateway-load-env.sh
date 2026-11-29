#!/usr/bin/env bash
# Make the ephemeral credentials of the gateway jobs of the workflows (Story 16.6) and print them as NAME=value
# lines, to be appended to "$GITHUB_ENV".
#
# Usage: scripts/ci/gateway-load-env.sh >> "$GITHUB_ENV"
# Generates an RSA key pair in a temporary directory that is kept for the job (the public half is the key file of
# the gateway and of the service under test, JWT_PUBLIC_KEYS_HOST_FILE) and signs four short-lived tokens:
# an administrator (subject `load-admin`, bootstrapped by tests/Load/execute-load-test.sh through
# IAM_BOOTSTRAP_ADMIN), a caller without rights (`load-nobody`, the refused flood), a reader for the proxied
# routes (`load-reader`). No key or token is committed; the tokens live for 15 minutes (900 s, the
# default of JWT_SERVICE_TOKEN_MAX_LIFETIME: IAM's own API refuses a service token that lives longer) and are masked in the log.
# Reads JWT_ISSUER, JWT_AUDIENCE and JWT_CALLER_AUDIENCE (defaults as in docs/environment.md).
# Exit status: 0, or 2 when the key or a token cannot be made.
set -euo pipefail

command -v openssl >/dev/null || { echo "gateway-load-env.sh: openssl is required" >&2; exit 2; }

workdir="$(mktemp -d)"
base64url() { openssl base64 -A | tr '+/' '-_' | tr -d '='; }

openssl genrsa -out "$workdir/private.pem" 2048 2>/dev/null || { echo "gateway-load-env.sh: could not generate a key" >&2; exit 2; }
openssl rsa -in "$workdir/private.pem" -pubout -out "$workdir/public-keys.pem" 2>/dev/null || { echo "gateway-load-env.sh: could not export the public key" >&2; exit 2; }
chmod 644 "$workdir/public-keys.pem"

issuer="${JWT_ISSUER:-vilnacrm-user-service}"
audience="${JWT_AUDIENCE:-vilnacrm-api}"
caller_audience="${JWT_CALLER_AUDIENCE:-vilnacrm-iam}"
now="$(date +%s)"
header="$(printf '%s' '{"alg":"RS256","typ":"JWT"}' | base64url)"

# sign_token <subject> <role>
sign_token() {
  local payload signature
  payload="$(printf '{"iss":"%s","aud":["%s","%s"],"sub":"%s","sid":"%s-session","jti":"%s-%s","roles":["%s"],"iat":%s,"nbf":%s,"exp":%s}' \
    "$issuer" "$audience" "$caller_audience" "$1" "$1" "$1" "$now" "$2" "$now" "$now" "$((now + 900))" | base64url)"
  signature="$(printf '%s.%s' "$header" "$payload" | openssl dgst -sha256 -sign "$workdir/private.pem" | base64url)"
  [ -n "$signature" ] || { echo "gateway-load-env.sh: could not sign the token of $1" >&2; exit 2; }
  printf '%s.%s.%s' "$header" "$payload" "$signature"
}

admin_token="$(sign_token load-admin ROLE_SERVICE)"
nobody_token="$(sign_token load-nobody ROLE_SERVICE)"
reader_token="$(sign_token load-reader ROLE_SERVICE)"
for token in "$admin_token" "$nobody_token" "$reader_token"; do
  printf '::add-mask::%s\n' "$token" >&2
done

printf 'JWT_PUBLIC_KEYS_HOST_FILE=%s\n' "$workdir/public-keys.pem"
printf 'IAM_ADMIN_TOKEN=%s\n' "$admin_token"
printf 'IAM_NO_RIGHTS_TOKEN=%s\n' "$nobody_token"
printf 'IAM_BOOTSTRAP_ADMIN=%s\n' load-admin
printf 'GATEWAY_ACCESS_TOKEN=%s\n' "$reader_token"
