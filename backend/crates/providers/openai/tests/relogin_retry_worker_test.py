"""Offline retry classification; reuses the existing synthetic login harness."""
import types
import unittest

from relogin_worker_test import login, worker


class FailureTests(unittest.TestCase):
    def test_inconclusive_directory_is_not_missing_workspace_evidence(self):
        free = {"id": "free", "plan_type": "free"}
        for directory in ([], {}, [None], {"other": None}, [free, {}], {"error": {"code": "busy"}},
                          [free, {"id": " team "}],
                          [free, {"account": None}], [free, {"id": "other", "error": "timeout"}]):
            with self.subTest(directory=directory):
                with self.assertRaisesRegex(worker.LoginError, "^workspace_unknown$"):
                    worker.select_workspace(directory, "team")
        with self.assertRaisesRegex(worker.LoginError, "^workspace_missing$"):
            worker.select_workspace([free], "team")

    def test_directory_errors_are_not_confirmed_workspace_denials(self):
        for error in ("temporary failure", {"code": "timeout"}, {"message": "organization_disabled"}):
            with self.subTest(error=error):
                items = [{"id": "team", "error": error}, {"id": "team", "plan_type": "team"}]
                with self.assertRaisesRegex(worker.LoginError, "^workspace_unknown$"):
                    worker.select_workspace(items, "team")
                self.assertFalse(worker.workspace_directory(items)[0]["available"])
                items.append({"account": {"id": "team", "is_removed": True}})
                with self.assertRaisesRegex(worker.LoginError, "^workspace_unavailable$"):
                    worker.select_workspace(items, "team")
        for code in ("deactivated_workspace", "workspace_deactivated", "organization_disabled"):
            with self.assertRaisesRegex(worker.LoginError, "^workspace_unavailable$"):
                worker.select_workspace([{"id": "team", "error": {"code": code}}], "team")

    def test_recovery_evidence_requires_explicit_rejection_and_matching_operation(self):
        for status, path, code, rejected in [
            (400, "password", "invalid_username_or_password", True),
            (400, "mfa", "invalid_mfa_code", True),
            (401, "password", "token_expired", False),
            (403, "password", "access_denied", False),
            (403, "mfa", "invalid_password", False),
            (429, "password", "invalid_password", False),
            (503, "password", "invalid_username_or_password", False),
        ]:
            with self.subTest(status=status, path=path, code=code):
                instance = login()
                instance.session.request = lambda *args, **kwargs: types.SimpleNamespace(
                    content=b"{}", status_code=status, json=lambda: {"error": {"code": code}},
                )
                with self.assertRaises(worker.LoginError) as caught:
                    instance.fetch("POST", worker.AUTH + f"/api/accounts/{path}/verify")
                self.assertEqual(isinstance(caught.exception, worker.AuthenticationRejected), rejected)

    def test_only_explicit_terminal_codes_stop_login(self):
        for status, code, expected in [
            (403, "account_banned", "account_banned"),
            (401, "account_deactivated", "account_banned"),
            (400, "account_disabled", "account_banned"),
            (403, "account_suspended", "account_banned"),
            (403, "deactivated_workspace", "workspace_unavailable"),
            (401, "workspace_deactivated", "workspace_unavailable"),
            (403, "organization_disabled", "workspace_unavailable"),
            (401, "invalid_token", "upstream_rejected"),
            (403, "access_denied", "upstream_rejected"),
            (500, "account_banned", "upstream_rejected"),
            (429, "account_banned", "rate_limited"),
        ]:
            with self.subTest(status=status, code=code):
                instance = login()
                instance.session.request = lambda *args, **kwargs: types.SimpleNamespace(
                    content=b"{}", status_code=status,
                    json=lambda: {"error": {"code": code, "message": "test-only-private-diagnostic"}},
                )
                with self.assertRaisesRegex(worker.LoginError, f"^{expected}$"):
                    instance.fetch("GET", worker.AUTH + "/authorize")

    def test_text_html_and_wrong_password_are_not_proof_of_a_ban(self):
        for error in ["account_banned", {"message": "account_banned"}, None]:
            instance = login()
            instance.session.request = lambda *args, **kwargs: types.SimpleNamespace(
                content=b"{}", status_code=403, json=lambda: {"error": error},
            )
            with self.assertRaisesRegex(worker.LoginError, "^password_rejected$"):
                instance.fetch("POST", worker.AUTH + "/api/accounts/password/verify")


if __name__ == "__main__":
    unittest.main()
