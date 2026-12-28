#!/usr/bin/env python3
"""Make and seal every secret value of one environment (docs/platform.md, "Seal all values of an environment").

Usage: scripts/service/seal-values.py --env <test|prod> --cert <certificate of the cluster>

The owner runs it on their own computer; it needs `kubeseal` and `openssl`. It first compares the certificate with the
SHA-256 that bootstrap-infrastructure names for the cluster, because `kubeseal` accepts any certificate. Then it makes
all values itself and asks for none. The printed lines hold sealed values only, which are no secret. No secret value is
shown, stored in a file or put on a command line. A second run makes new values, so use the lines of one run together.

Exit status: 0 everything is sealed; 1 a value could not be sealed, and nothing is printed; 2 usage error, a missing
tool or a wrong certificate.
"""
import argparse
import hashlib
import http.client
import pathlib
import re
import secrets
import subprocess
import sys

HOST = "raw.githubusercontent.com"
SETTINGS = "/VilnaCRM-Org/bootstrap-infrastructure/main/pulumi/clusters/Pulumi.{}.yaml"
CLUSTERS = {
    "test": {
        "stack": "rehearsal",
        "kafka": "kafka-test",
        "valkey": "valkey-test",
        "store": ("rediss", "valkey-0.valkey-test.svc.cluster.local", 6379, "0"),
        "log_proxy": False,
    },
    "prod": {
        "stack": "main",
        "kafka": "kafka",
        "valkey": "valkey",
        "store": ("rediss+sentinel", "valkey-sentinel.valkey.svc.cluster.local", 26379, "valkey"),
        "log_proxy": True,
    },
}
# The gateway reads its Secrets there through the Kubernetes API (ADR 0041). The namespace has one name in both clusters.
SECRETS = "api-gateway-secrets"
KAFKA_USERS = ("iam-control", "iam-control-probe", "iam-gateway", "iam-gateway-bootstrap")
# Login of PostgreSQL and the Secret of the gateway that holds its password.
LOGINS = {"iam_owner": "iam-migrate-database", "iam_runtime": "iam-control-database"}
# The key and the Secret of each login in the add-on `databases`; a strict value opens under this name only.
DATABASE_VALUES = {
    "iam_owner": ("encryptedPassword", "gateway-login"),
    "iam_runtime": ("runtime.encryptedPassword", "gateway-runtime-login"),
}


class Refused(Exception):
    """Nothing may be sealed."""


def output_of(*command, given=b""):
    """The standard output of a command; a secret goes in through the standard input, never as an argument."""
    return subprocess.run(command, input=given, stdout=subprocess.PIPE, check=True).stdout


def named_sum(stack):
    connection = http.client.HTTPSConnection(HOST, timeout=30)
    try:
        connection.request("GET", SETTINGS.format(stack))
        answer = connection.getresponse()
        text = answer.read().decode() if answer.status == http.client.OK else ""
    except http.client.HTTPException as error:
        raise Refused(f"{HOST} gave no answer: {error}") from error
    finally:
        connection.close()
    found = re.search(r"sealingCertSha256:\s*([0-9a-f]{64})\s*$", text, re.MULTILINE)
    if not found:
        raise Refused("bootstrap-infrastructure names no certificate for this cluster")
    return found.group(1)


def check_certificate(cert, wanted):
    try:
        # With a second block in the file, kubeseal could seal for another certificate than the one that is checked here.
        if pathlib.Path(cert).read_bytes().count(b"-----BEGIN ") != 1:
            raise Refused(f"{cert} must hold one certificate and nothing else")
    except OSError as error:
        raise Refused(f"{cert} cannot be read") from error
    try:
        given = hashlib.sha256(output_of("openssl", "x509", "-in", cert, "-outform", "DER")).hexdigest()
    except subprocess.CalledProcessError as error:
        raise Refused(f"{cert} is no certificate") from error
    if given != wanted:
        raise Refused(f"{cert} is not the certificate of this cluster ({given}, wanted {wanted})")


def sealed(cert, namespace, secret, value):
    blob = output_of(
        "kubeseal", "--raw", "--scope", "strict", "--cert", cert,
        "--namespace", namespace, "--name", secret, "--from-file=/dev/stdin", given=value.encode(),
    ).decode().strip()  # fmt: skip
    if not blob:
        raise ValueError("kubeseal printed nothing")
    return blob


def lines(environment, cert):
    """Every printed line; a password that two places need is made once and sealed for both."""
    cluster = CLUSTERS[environment]
    kafka = {user: secrets.token_hex(32) for user in KAFKA_USERS}
    logins = {login: secrets.token_hex(32) for login in LOGINS}
    valkey = secrets.token_hex(32)
    # Only prod has a proxy with a login in front of the log store.
    log_store = {"iam-control-log-store": secrets.token_hex(32)} if cluster["log_proxy"] else {}
    scheme, host, port, name = cluster["store"]

    yield f"# api-gateway-service, deploy/chart/values-{environment}.yaml"
    for user, password in kafka.items():
        blob = sealed(cert, cluster["kafka"], "kafka-user-api-gateway-service", password)
        yield f"vilna-service.kafka.sealedUsers.platform.{user}: {blob}"

    yield f"# bootstrap-infrastructure, platform/addons/api-gateway-secrets/values-{environment}.yaml"
    own = {
        **kafka,
        "iam-control-access-log": secrets.token_hex(32),
        **{secret: logins[login] for login, secret in LOGINS.items()},
        "iam-valkey": f"{scheme}://api-gateway-service:{valkey}@{host}:{port}/{name}",
        **log_store,
    }
    for secret, value in own.items():
        yield f"secrets.{secret}.encrypted: {sealed(cert, SECRETS, secret, value)}"

    yield f"# bootstrap-infrastructure, the values of the other add-ons for {environment}"
    for login, password in logins.items():
        key, secret = DATABASE_VALUES[login]
        yield f"databases, databases.gateway.{key}: {sealed(cert, 'databases', secret, password)}"
    for password in log_store.values():
        yield f"logs, proxy.encryptedPassword: {sealed(cert, 'logs', 'victoria-logs-gateway-login', password)}"
    # Valkey knows only the hash of the password.
    digest = hashlib.sha256(valkey.encode()).hexdigest()
    yield f"valkey, sealed.acl.api-gateway-service: {sealed(cert, cluster['valkey'], 'valkey-acl', digest)}"


def main(argv, wanted=named_sum):
    parser = argparse.ArgumentParser(description="Make and seal every secret value of one environment.")
    parser.add_argument("--env", choices=tuple(CLUSTERS), required=True)
    parser.add_argument("--cert", required=True)
    options = parser.parse_args(argv)
    try:
        check_certificate(options.cert, wanted(CLUSTERS[options.env]["stack"]))
        output_of("kubeseal", "--version")
    except (Refused, OSError, subprocess.CalledProcessError) as error:
        print(f"seal-values: {error}", file=sys.stderr)
        return 2
    try:
        # All or nothing: half a set would leave the two copies of a password apart.
        print("\n".join(list(lines(options.env, options.cert))))
    except (subprocess.CalledProcessError, ValueError, OSError) as error:
        # The message of a failed command names its arguments, which hold no secret.
        print(f"seal-values: nothing is printed, because a value could not be sealed: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
