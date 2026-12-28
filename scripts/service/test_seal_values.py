#!/usr/bin/env python3
"""Self-test of seal-values.py: what is sealed for whom, and when nothing is."""
import base64
import contextlib
import hashlib
import importlib.util
import io
import json
import os
import pathlib
import subprocess
import tempfile
import unittest

import yaml

REPO = pathlib.Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("seal_values", REPO / "scripts/service/seal-values.py")
SEAL = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(SEAL)

# Stands in for kubeseal: the "blob" is the arguments and the value, so a test can read both.
KUBESEAL = """#!/usr/bin/env python3
import base64, json, os, sys
if "--version" in sys.argv:
    sys.exit(0)
if os.environ.get("REFUSED", "-") in sys.argv:
    sys.exit(1)
print(base64.b64encode(json.dumps([sys.argv[1:], sys.stdin.read()]).encode()).decode())
"""
PLACES = {
    "test": ("kafka-test", "valkey-test", "rediss://", "@valkey-0.valkey-test.svc.cluster.local:6379/0"),
    "prod": ("kafka", "valkey", "rediss+sentinel://", "@valkey-sentinel.valkey.svc.cluster.local:{}/valkey".format(26379)),
}
# The key in the add-on `databases`, its Secret there, and the Secret of the gateway with the same password.
DATABASE_VALUES = (
    ("encryptedPassword", "gateway-login", "iam-migrate-database"),
    ("runtime.encryptedPassword", "gateway-runtime-login", "iam-control-database"),
)
KAFKA = "vilna-service.kafka.sealedUsers.platform."


class Sealing(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        base = pathlib.Path(folder.name)
        tool = base / "kubeseal"
        tool.write_text(KUBESEAL, encoding="utf-8")
        tool.chmod(0o755)
        path = os.environ["PATH"]
        self.addCleanup(os.environ.__setitem__, "PATH", path)
        os.environ["PATH"] = f"{base}:{path}"
        self.cert = str(base / "cluster.pem")
        subject = ("-subj", "/CN=test", "-days", "1", "-keyout", str(base / "key.pem"), "-out", self.cert)
        command = ("openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", *subject)
        subprocess.run(command, check=True, capture_output=True)
        der = subprocess.run(("openssl", "x509", "-in", self.cert, "-outform", "DER"), check=True, capture_output=True)
        self.sum = hashlib.sha256(der.stdout).hexdigest()

    def seal(self, environment, wanted=None):
        """The exit status, the namespace, Secret and value of each printed name, and both outputs."""
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            status = SEAL.main(("--env", environment, "--cert", self.cert), wanted=lambda stack: wanted or self.sum)
        found = {}
        for line in out.getvalue().splitlines():
            if line.startswith("#"):
                continue
            name, blob = line.rsplit(": ", 1)
            arguments, value = json.loads(base64.b64decode(blob))
            self.assertNotIn(value, " ".join(arguments))
            option = dict(zip(arguments, arguments[1:]))
            self.assertEqual((option["--scope"], option["--cert"]), ("strict", self.cert))
            found[name] = (option["--namespace"], option["--name"], value)
        return status, found, out.getvalue(), err.getvalue()

    def test_every_value_is_sealed_for_its_place(self):
        for environment, (kafka, valkey, scheme, address) in PLACES.items():
            with self.subTest(environment):
                status, found, out, _ = self.seal(environment)
                self.assertEqual(status, 0)
                own = {name.split(".")[1]: value for name, value in found.items() if name.startswith("secrets.")}
                for secret, (namespace, name, _) in own.items():
                    self.assertEqual((namespace, name), ("api-gateway-secrets", secret))
                for user in SEAL.KAFKA_USERS:
                    wanted = (kafka, "kafka-user-api-gateway-service", own[user][2])
                    self.assertEqual(found[KAFKA + user], wanted)
                    self.assertRegex(own[user][2], r"^[0-9a-f]{64}$")
                for key, name, secret in DATABASE_VALUES:
                    there = found[f"databases, databases.gateway.{key}"]
                    self.assertEqual(there, ("databases", name, own[secret][2]))
                url = own["iam-valkey"][2]
                self.assertTrue(url.startswith(scheme + "api-gateway-service:") and url.endswith(address), environment)
                digest = hashlib.sha256(url.split(":")[2].split("@")[0].encode()).hexdigest()
                there = found["valkey, sealed.acl.api-gateway-service"]
                self.assertEqual(there, (valkey, "valkey-acl", digest))
                values = {value for _, _, value in found.values()}
                if environment == "prod":
                    there = found["logs, proxy.encryptedPassword"]
                    self.assertEqual(there, ("logs", "victoria-logs-gateway-login", own["iam-control-log-store"][2]))
                self.assertEqual(len(values), 10 if environment == "prod" else 9)
                for value in values:
                    self.assertNotIn(value, out)

    def test_the_chart_and_the_script_name_the_same_values(self):
        for environment in PLACES:
            with self.subTest(environment):
                text = (REPO / f"deploy/chart/values-{environment}.yaml").read_text(encoding="utf-8")
                users = yaml.safe_load(text)["vilna-service"]["kafka"]["sealedUsers"]["platform"]
                self.assertEqual(set(users), set(SEAL.KAFKA_USERS))
        text = (REPO / "deploy/chart/values.yaml").read_text(encoding="utf-8")
        users = yaml.safe_load(text)["vilna-service"]["kafka"]["users"]
        self.assertEqual({user["name"] for user in users}, set(SEAL.KAFKA_USERS))

    def test_the_secrets_are_those_that_the_chart_reads(self):
        chart = "".join(path.read_text(encoding="utf-8") for path in (REPO / "deploy/chart").glob("templates/*.tpl"))
        chart += (REPO / "deploy/chart/values.yaml").read_text(encoding="utf-8")
        for environment, count in (("test", 8), ("prod", 9)):
            text = chart + (REPO / f"deploy/chart/values-{environment}.yaml").read_text(encoding="utf-8")
            names = {name.split(".")[1] for name in self.seal(environment)[1] if name.startswith("secrets.")}
            self.assertEqual(len(names), count)
            for name in names:
                self.assertRegex(text, rf"\b{name}(/|\b)")

    def test_a_second_run_makes_other_values(self):
        first, second = self.seal("test")[1], self.seal("test")[1]
        self.assertFalse({value[2] for value in first.values()} & {value[2] for value in second.values()})

    def test_a_certificate_of_another_cluster_seals_nothing(self):
        status, found, _, err = self.seal("test", wanted="0" * 64)
        self.assertEqual((status, found), (2, {}))
        self.assertIn("not the certificate of this cluster", err)

    def test_a_file_with_a_second_certificate_seals_nothing(self):
        path = pathlib.Path(self.cert)
        path.write_text(path.read_text(encoding="utf-8") * 2, encoding="utf-8")
        status, _, out, err = self.seal("prod")
        self.assertEqual((status, out), (2, ""))
        self.assertIn("one certificate and nothing else", err)

    def test_one_failed_value_prints_nothing(self):
        os.environ["REFUSED"] = "valkey-acl"
        self.addCleanup(os.environ.pop, "REFUSED")
        status, _, out, err = self.seal("prod")
        self.assertEqual((status, out), (1, ""))
        self.assertIn("nothing is printed", err)


if __name__ == "__main__":
    unittest.main()
