from pathlib import Path
import sys
import tempfile
import unittest

import yaml

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from check_initial_config import check


class InitialConfigTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.draft = Path(directory.name) / "draft.yaml"
        source = Path(__file__).resolve().parents[1] / "config.example.yaml"
        self.full = (source.read_text(encoding="utf-8")
                     .replace("&postgres_password ''", f"&postgres_password '{'1' * 48}'")
                     .replace("&redis_password ''", f"&redis_password '{'2' * 48}'")
                     .replace("default_password: ''", "default_password: 'sample''value!94'"))

    def validate(self, text):
        self.draft.write_text(text, encoding="utf-8")
        result = check(self.draft)
        self.assertEqual(self.draft.read_text(encoding="utf-8"), text)
        return result

    def test_full_template_and_optional_fields(self):
        self.assertIsNone(self.validate(self.full))
        config = yaml.safe_load(self.full)
        config["store"]["pool"] = {"max_connections": 12}
        config["openai"]["wire_profile"]["residency"] = None
        config["api"]["cors_allowed_origins"] = ["https://example.org"]
        self.assertIsNone(self.validate(yaml.safe_dump(config)))

    def test_truncated_or_incomplete_template(self):
        for boundary in ["\nadmin:", "\napi:", "\nopenai:", "\nxai:", "\nservices:", "\n  redis-credentials:", "\n        - ping"]:
            with self.subTest(boundary=boundary):
                self.assertIn(boundary, self.full)
                self.assertTrue(self.validate(self.full.split(boundary)[0]))
        for change in [
            self.full.replace("schema_version: 1", "schema_version: true"),
            self.full.replace("  session_ttl_minutes: 1440", ""),
            self.full.replace("*postgres_password", "*redis_password"),
            self.full.replace("*redis_password", "*postgres_password", 1),
            self.full.replace("- ping", "- pin"),
            self.full + "\ninvalid: [",
        ]:
            self.assertTrue(self.validate(change))

    def test_invalid_passwords_are_not_echoed(self):
        for password in ["short", " 12345678901\u3000", "abcdefghijklm\u0080", "aaaaaaaaaaaa$", "Codex-Proxy-Rs", "一" * 4]:
            config = yaml.safe_load(self.full)
            config["admin"]["default_password"] = password
            error = self.validate(yaml.safe_dump(config))
            self.assertTrue(error)
            self.assertNotIn(password, error)
        self.assertTrue(self.validate(self.full.replace("1" * 48, "x" * 48)))
