#!/usr/bin/env python3
"""List what a person still has to fill in before an environment is switched on (docs/platform.md).

Usage: scripts/service/platform-readiness.py --env test|prod [--values FILE]
Reads the values of the chart with the file of the environment on top. The Kafka passwords must be real blobs of
`kubeseal`, the public keys of User service must be set, and no setting may hold a `<placeholder>`. An administrator who is
not named yet (an empty value) is only a reminder. The two environments may share no key, and prod needs the login of the log store. The missing digest of the image is no finding: the release record brings it. It prints the names of the
values, never a value. Exit status: 0 the values are complete; 1 a finding; 2 usage error.
"""
import argparse
import re
import sys
from pathlib import Path

import yaml

CHART = Path(__file__).resolve().parents[2] / "deploy/chart"
NOBODY = "00000000-0000-0000-0000-000000000000"
USER = re.compile(r"[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}")
PLACEHOLDER = re.compile(r"<[a-z][a-z0-9-]*>")
# A blob of kubeseal is base64 and holds at least a 4096-bit wrapped key.
BLOB = re.compile(r"Ag[A-Za-z0-9+/]{598,}={0,2}")
KEY = re.compile(r"-----BEGIN PUBLIC KEY-----[^-]+-----END PUBLIC KEY-----")
KEYS = re.compile(r"(-----BEGIN PUBLIC KEY-----\n[A-Za-z0-9+/=\n]+-----END PUBLIC KEY-----\s*)+")


def leaves(node, path=()):
    if isinstance(node, dict):
        for key, value in node.items():
            yield from leaves(value, (*path, str(key)))
    elif isinstance(node, list):
        for index, value in enumerate(node):
            yield from leaves(value, (*path, str(index)))
    else:
        yield path, node


def merged(base, over):
    """The values as Helm merges them: maps key by key, anything else is replaced."""
    if isinstance(base, dict) and isinstance(over, dict):
        return {**base, **{key: merged(base.get(key), value) for key, value in over.items()}}
    return over


def at(values, *path):
    for key in path:
        values = (values or {}).get(key) if isinstance(values, dict) else None
    return values


def keys(values):
    text = str(at(values, "jwt", "publicKeys") or "")
    return {"".join(block.split()) for block in KEY.findall(text)}


def unsealed(values):
    sealed = at(values, "vilna-service", "kafka", "sealedUsers", "platform") or {}
    for user in at(values, "vilna-service", "kafka", "users") or []:
        if not BLOB.fullmatch(str(sealed.get(user["name"]) or "")):
            yield f"vilna-service.kafka.sealedUsers.platform.{user['name']} is no output of kubeseal --raw"
    if not at(values, "vilna-service", "kafka", "users"):
        yield "vilna-service.kafka.users is empty"


def findings(values, others, environment):
    for path, value in leaves(values):
        if PLACEHOLDER.search(str(value or "")):
            yield f"{'.'.join(path)} holds a placeholder"
    person = at(values, "bootstrap", "adminUserId")
    if person != "" and (person == NOBODY or not USER.fullmatch(str(person))):
        yield "bootstrap.adminUserId is no user: set the UUID of the first administrator, or '' while there is none"
    if not KEYS.fullmatch(str(at(values, "jwt", "publicKeys") or "")):
        yield "jwt.publicKeys holds no public key: set the one of User service"
    if keys(values) & keys(others):
        yield "jwt.publicKeys holds a key of the other environment: tokens of one would be valid in the other"
    login = at(values, "accessLog", "queryLogin") or {}
    if environment == "prod" and not (login.get("username") and login.get("secret")):
        yield "accessLog.queryLogin is empty: prod reads the log store only through the proxy with a login"
    yield from unsealed(values)


def reminders(values, environment):
    if at(values, "bootstrap", "adminUserId") == "":
        when = "before real users arrive" if environment == "prod" else "after the first sign-up"
        yield f"bootstrap.adminUserId is empty: if the gateway has no administrator yet, name one {when}"


def main():
    parser = argparse.ArgumentParser(description="List what a person still has to fill in.")
    parser.add_argument("--env", choices=("test", "prod"), required=True)
    parser.add_argument("--values", type=Path)
    options = parser.parse_args()
    path = options.values or CHART / f"values-{options.env}.yaml"
    try:
        other = CHART / f"values-{'test' if options.env == 'prod' else 'prod'}.yaml"
        base, over, others = (
            yaml.safe_load(file.read_text(encoding="utf-8")) or {} for file in (CHART / "values.yaml", path, other)
        )
    except (OSError, yaml.YAMLError):
        print(f"platform-readiness: cannot read {path}", file=sys.stderr)
        return 2
    values = merged(base, over)
    found = list(findings(values, merged(base, others), options.env))
    for line in found:
        print(f"platform-readiness: {options.env}: {line}", file=sys.stderr)
    for line in reminders(values, options.env):
        print(f"platform-readiness: {options.env}: reminder: {line}", file=sys.stderr)
    if found:
        return 1
    print(f"platform-readiness: the values of {options.env} are complete")
    return 0


if __name__ == "__main__":
    sys.exit(main())
