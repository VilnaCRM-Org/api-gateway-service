#!/usr/bin/env bash
# Make the ephemeral credentials of the federated end-to-end job (Story 6.1 of issue #27) and print them as NAME=value
# lines, to be appended to "$GITHUB_ENV".
#
# Usage: scripts/ci/federation-e2e-env.sh >> "$GITHUB_ENV"
# The first call generates an RSA key pair in a temporary directory that is kept for the job and prints it as
# FEDERATION_E2E_KEY_DIR; its public half is the key file of `app` and `iam-gateway` (JWT_PUBLIC_KEYS_HOST_FILE). A
# later call with FEDERATION_E2E_KEY_DIR set signs new tokens with the same key, so the job mints them again right
# before the scenarios: a token lives 15 minutes (900 s, the default of JWT_SERVICE_TOKEN_MAX_LIFETIME), less than the
# start of the stack and the build of the suite take together. It signs:
#   - IAM_ADMIN_TOKEN: the service `federation-e2e-admin` (IAM_BOOTSTRAP_ADMIN), the bootstrapped administrator that
#     runs scripts/federation-seed.sh and the management calls of the scenarios;
#   - FEDERATION_READER_TOKEN: a ROLE_USER token of the user of FEDERATION_READER_SUBJECT, the reader the seed assigns
#     `iam-platform-admin` and `federation-reader` (gql:stub:*) to;
#   - FEDERATION_REVOCABLE_TOKEN: a token of the same user in a session of its own, named after the time of the call,
#     which a scenario revokes;
#   - FEDERATION_NO_KEYS_TOKEN: the service `federation-e2e-nobody`, which holds none of the stub's keys.
# No key or token is committed; the tokens are masked in the log.
# Reads JWT_ISSUER, JWT_AUDIENCE and JWT_CALLER_AUDIENCE (defaults as in docs/environment.md) and FEDERATION_E2E_KEY_DIR.
# Exit status: 0, or 2 when the key or a token cannot be made.
set -euo pipefail

command -v openssl >/dev/null || { echo "federation-e2e-env.sh: openssl is required" >&2; exit 2; }

reader_id='0190f2a8-7b3c-7d4e-8f10-00000000fe01'
keydir="${FEDERATION_E2E_KEY_DIR:-}"
if [ -z "$keydir" ] || [ ! -s "$keydir/private.pem" ]; then
  keydir="$(mktemp -d)"
  openssl genrsa -out "$keydir/private.pem" 2048 2>/dev/null \
    || { echo "federation-e2e-env.sh: could not generate a key" >&2; exit 2; }
  openssl rsa -in "$keydir/private.pem" -pubout -out "$keydir/public-keys.pem" 2>/dev/null \
    || { echo "federation-e2e-env.sh: could not export the public key" >&2; exit 2; }
  chmod 644 "$keydir/public-keys.pem"
fi

base64url() { openssl base64 -A | tr '+/' '-_' | tr -d '='; }
issuer="${JWT_ISSUER:-vilnacrm-user-service}"
audience="${JWT_AUDIENCE:-vilnacrm-api}"
caller_audience="${JWT_CALLER_AUDIENCE:-vilnacrm-iam}"
now="$(date +%s)"
header="$(printf '%s' '{"alg":"RS256","typ":"JWT"}' | base64url)"

# sign_token <subject> <session> <role>
sign_token() {
  local payload signature
  payload="$(printf '{"iss":"%s","aud":["%s","%s"],"sub":"%s","sid":"%s","jti":"%s-%s","roles":["%s"],"iat":%s,"nbf":%s,"exp":%s}' \
    "$issuer" "$audience" "$caller_audience" "$1" "$2" "$2" "$now" "$3" "$now" "$now" "$((now + 900))" | base64url)"
  signature="$(printf '%s.%s' "$header" "$payload" | openssl dgst -sha256 -sign "$keydir/private.pem" | base64url)"
  [ -n "$signature" ] || { echo "federation-e2e-env.sh: could not sign the token of $1" >&2; exit 2; }
  printf '%s.%s.%s' "$header" "$payload" "$signature"
}

admin_token="$(sign_token federation-e2e-admin federation-e2e-admin-session ROLE_SERVICE)"
reader_token="$(sign_token "$reader_id" federation-e2e-reader-session ROLE_USER)"
revocable_token="$(sign_token "$reader_id" "federation-e2e-revocable-${now}" ROLE_USER)"
nobody_token="$(sign_token federation-e2e-nobody federation-e2e-nobody-session ROLE_SERVICE)"
for token in "$admin_token" "$reader_token" "$revocable_token" "$nobody_token"; do
  printf '::add-mask::%s\n' "$token" >&2
done

printf 'FEDERATION_E2E_KEY_DIR=%s\n' "$keydir"
printf 'JWT_PUBLIC_KEYS_HOST_FILE=%s\n' "$keydir/public-keys.pem"
printf 'IAM_BOOTSTRAP_ADMIN=%s\n' federation-e2e-admin
printf 'FEDERATION_READER_SUBJECT=user:%s\n' "$reader_id"
printf 'IAM_ADMIN_TOKEN=%s\n' "$admin_token"
printf 'FEDERATION_READER_TOKEN=%s\n' "$reader_token"
printf 'FEDERATION_REVOCABLE_TOKEN=%s\n' "$revocable_token"
printf 'FEDERATION_NO_KEYS_TOKEN=%s\n' "$nobody_token"
