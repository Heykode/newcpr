"""Offline checks for maintenance diagnostics; no live sessions or changes."""
import unittest
from unittest.mock import Mock

from relogin_worker_test import login, response, worker


class SecurityDiagnosticsTests(unittest.TestCase):
    def test_failed_checks_keep_the_read_stage_and_prior_uncertainty(self):
        for started, read_count, stage in (
            (False, 1, "totp_check"),
            (True, 1, "totp_recheck"),
            (False, 2, "password_eligibility"),
            (True, 2, "password_eligibility"),
        ):
            with self.subTest(started=started, stage=stage):
                instance = login()
                instance.effect_started = started
                replies = [response(worker.WEB, {})] * (read_count - 1)
                instance.web_api = Mock(side_effect=[*replies, worker.LoginError("timeout")])
                with self.assertRaisesRegex(worker.LoginError, "timeout"):
                    instance.security()
                self.assertEqual(instance.stage, stage)
                self.assertEqual(instance.effect_started, started)
                self.assertEqual(instance.web_api.call_count, read_count)

    def test_completed_probe_does_not_mislabel_a_later_failure(self):
        instance = login()
        instance.request["action"] = "security"
        instance.web_api = Mock(return_value=response(worker.WEB, {}))
        instance.security()
        self.assertEqual(instance.stage, "security")
        self.assertFalse(instance.effect_started)
