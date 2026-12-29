#!/usr/bin/env python3
"""Self-test of platform-readiness.py, and the agreement of the reviewed routes with the route files."""
import importlib.util
import json
import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest

import yaml

REPO = pathlib.Path(__file__).resolve().parents[2]
SCRIPT = REPO / "scripts/service/platform-readiness.py"
USERS = ("iam-control", "iam-control-probe", "iam-gateway", "iam-gateway-bootstrap")
KEY = "-----BEGIN PUBLIC KEY-----\nMIIB\n-----END PUBLIC KEY-----\n"


def complete():
    return {
        "bootstrap": {"adminUserId": "11111111-1111-4111-8111-111111111111"},
        "jwt": {"publicKeys": KEY},
        "accessLog": {"queryLogin": {"username": "iam-control", "secret": "iam-log-query"}},
        "vilna-service": {"kafka": {"sealedUsers": {"platform": {user: "Ag" + "A" * 700 for user in USERS}}}},
    }


def chart(name):
    return yaml.safe_load((REPO / "deploy/chart" / name).read_text(encoding="utf-8"))


class Readiness(unittest.TestCase):
    def run_with(self, values, environment="prod"):
        with tempfile.NamedTemporaryFile("w", suffix=".yaml", encoding="utf-8") as file:
            yaml.safe_dump(values, file)
            file.flush()
            command = (sys.executable, str(SCRIPT), "--env", environment, "--values", file.name)
            return subprocess.run(command, capture_output=True, text=True, check=False)

    def test_complete_values_pass(self):
        result = self.run_with(complete())
        self.assertEqual((result.returncode, result.stderr), (0, ""))

    def test_each_missing_value_is_named_and_none_is_shown(self):
        def change(path, value):
            values = complete()
            node = values
            for key in path[:-1]:
                node = node[key]
            node[path[-1]] = value
            return values

        platform = ("vilna-service", "kafka", "sealedUsers", "platform")
        for path, value in (
            (("bootstrap", "adminUserId"), "00000000-0000-0000-0000-000000000000"),
            (("bootstrap", "adminUserId"), " "),
            (("bootstrap", "adminUserId"), "nonsense"),
            (("bootstrap", "adminUserId"), None),
            (("bootstrap", "adminUserId"), 0),
            (("jwt", "publicKeys"), ""),
            (("jwt", "publicKeys"), KEY.replace("PUBLIC", "PRIVATE")),
            ((*platform, "iam-gateway"), "Placeholder" * 7),
            ((*platform, "iam-control-probe"), None),
            (("jwt", "issuer"), "<issuer>"),
            (("accessLog", "queryLogin"), {"username": "", "secret": ""}),
            (("accessLog", "queryLogin"), {"username": "iam-control", "secret": ""}),
        ):
            with self.subTest(path=path, value=value):
                result = self.run_with(change(path, value))
                self.assertEqual((result.returncode, result.stdout), (1, ""))
                self.assertIn(".".join(path), result.stderr)
                self.assertEqual(len(result.stderr.splitlines()), 1)
                if isinstance(value, str) and value.strip():
                    self.assertNotIn(value, result.stderr)

    def test_a_missing_administrator_is_a_reminder_and_no_failure(self):
        values = complete()
        values["bootstrap"]["adminUserId"] = ""
        for environment, when in (("test", "after the first sign-up"), ("prod", "before real users arrive")):
            with self.subTest(environment):
                result = self.run_with(values, environment)
                self.assertEqual((result.returncode, len(result.stderr.splitlines())), (0, 1))
                self.assertIn("reminder: bootstrap.adminUserId", result.stderr)
                self.assertIn(when, result.stderr)

    def test_the_store_of_test_needs_no_login(self):
        values = complete()
        del values["accessLog"]
        self.assertEqual(self.run_with(values, "test").returncode, 0)

    def test_the_environments_share_no_key(self):
        spec = importlib.util.spec_from_file_location("readiness", SCRIPT)
        readiness = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(readiness)
        values = readiness.merged(chart("values.yaml"), complete())
        other = KEY.replace("MIIB", "MIIC")
        for text, found in ((other, 0), (other + KEY, 1), (KEY.replace("MIIB", "MI\nIB"), 1)):
            with self.subTest(text):
                lines = list(readiness.findings(values, {"jwt": {"publicKeys": text}}, "prod"))
                self.assertEqual(len(lines), found, lines)

    def test_a_key_in_the_values_of_both_environments_is_shared(self):
        with tempfile.TemporaryDirectory() as folder:
            copy = pathlib.Path(folder)
            shutil.copytree(REPO / "deploy/chart", copy / "deploy/chart")
            script = copy / "scripts/service" / SCRIPT.name
            script.parent.mkdir(parents=True)
            shutil.copy(SCRIPT, script)
            for name, keys in (("values.yaml", KEY), ("values-test.yaml", None), ("values-prod.yaml", None)):
                path = copy / "deploy/chart" / name
                values = yaml.safe_load(path.read_text(encoding="utf-8"))
                values.setdefault("jwt", {}).pop("publicKeys", None)
                if keys:
                    values["jwt"]["publicKeys"] = keys
                path.write_text(yaml.safe_dump(values), encoding="utf-8")
            result = subprocess.run((sys.executable, str(script), "--env", "prod"), capture_output=True, text=True, check=False)
        self.assertIn("jwt.publicKeys holds a key of the other environment", result.stderr)

    def test_a_file_that_cannot_be_read_is_a_usage_error(self):
        command = (sys.executable, str(SCRIPT), "--env", "test", "--values", "/nonexistent.yaml")
        self.assertEqual(subprocess.run(command, capture_output=True, check=False).returncode, 2)


class ReviewedRoutes(unittest.TestCase):
    """The chart admits exactly what deploy/routes declares, so that neither changes alone."""

    def test_the_route_files_and_the_reviewed_list_agree(self):
        reviewed = chart("values.yaml")["serviceAccounts"]["principals"]["user-service"]["routes"]
        for environment, domain in (("test", "vilnacrmtest.com"), ("prod", "vilnacrm.com")):
            with self.subTest(environment):
                values = chart(f"values-{environment}.yaml")
                own = values["serviceAccounts"]["principals"]["user-service"]["routes"]
                app, site = f"https://app.{domain}", [f"https://{domain}", f"https://www.{domain}"]
                self.assertEqual(own["origins"], [app])
                self.assertEqual(own["operationOrigins"], {"POST /api/graphql": site})
                path = REPO / f"deploy/routes/{environment}/user-service.json"
                declared = json.loads(path.read_text(encoding="utf-8"))
                self.assertEqual([declared["host"]], own["hosts"])
                routes = declared["routes"]
                for route in (route for route in routes if route.get("cors")):
                    operations = [f"{method} {route['pathPattern']}" for method in route["methods"]]
                    website = operations == ["POST /api/graphql"]
                    with self.subTest(operations):
                        self.assertEqual(route["cors"]["origins"], [app, *site] if website else [app])
                        self.assertEqual(route["cors"]["allowCredentials"], not website)
                anonymous = [f"{m} {route['pathPattern']}" for route in routes if route["anonymous"] for m in route["methods"]]
                self.assertEqual(sorted(anonymous), reviewed["anonymous"])
                own_account = {"POST /api/signout", "POST /api/users/{id}/avatar", "DELETE /api/users/{id}/avatar"}
                self.assertEqual({entry for entry in anonymous if entry in own_account}, own_account)
                closed = ("/2fa/", "/social-identities", "/avatars", "/oauth/authorize", "/signout/all", "/passkeys/register", "/batch")
                self.assertFalse([entry for entry in anonymous if any(part in entry for part in closed)])
                social = {entry for entry in anonymous if "/social" in entry}
                start = "GET /api/auth/social/{provider}"
                self.assertEqual(social, {start, f"{start}/callback"})
                # A script of the CRM ends the flow; the start is a navigation, so no page may read it.
                readable = {route["pathPattern"] for route in routes if route.get("cors") and "/auth/social" in route["pathPattern"]}
                self.assertEqual(readable, {"/api/auth/social/{provider}/callback"})
                users = [entry for entry in anonymous if "/api/users" in entry and entry not in own_account]
                self.assertEqual(sorted(users), ["PATCH /api/users/confirm", "POST /api/users"])
                prefixes = set()
                for route in routes:
                    pattern = route["pathPattern"]
                    below = [prefix for prefix in reviewed["pathPrefixes"] if f"{pattern}/".startswith(f"{prefix}/")]
                    self.assertEqual(len(below), 1, pattern)
                    prefixes.update(below)
                self.assertEqual(sorted(prefixes), reviewed["pathPrefixes"])


if __name__ == "__main__":
    unittest.main()
