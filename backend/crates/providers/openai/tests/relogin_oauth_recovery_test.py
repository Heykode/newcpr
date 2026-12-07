"""Synthetic HTTP replay for saved-Web-session OAuth recovery; no network access."""
import base64
import hashlib
import io
import json
import time
import unittest
from http.cookiejar import Cookie, CookieJar
from unittest.mock import Mock, patch
from urllib.parse import parse_qs, urlparse

from relogin_worker_test import login, response, token, worker


def login_start():
    return {"page": {"type": "login_start"}, "method": "GET",
            "continue_url": worker.AUTH + "/log-in"}


class Replay:
    def __init__(self, first=None, saved=True, action="authorize"):
        self.instance = login()
        self.instance.selected = None
        self.instance.web_token = None
        self.instance.request["action"] = action
        if saved:
            self.instance.request["web_session"] = {"email": "test@example.invalid"}
        self.instance.proxy = "http://proxy.example:8080"
        self.instance.session.cookies.jar = CookieJar()
        self.cookie("saved-session")
        self.instance.session.cookies.clear = Mock(wraps=self.instance.session.cookies.jar.clear)
        self.instance.session.request = self.fetch
        self.first = first if first is not None else login_start()
        self.first_status = 200
        self.first_url = None
        self.repeat = False
        self.late_restart = False
        self.web_logins = 0
        self.directories = 0
        self.directory_expired = False
        self.web_session_expired = False
        self.stale_callback = False
        self.replacement_accounts = [{"id": "team-id", "plan_type": "business"}]
        self.fresh_email = "test@example.invalid"
        self.password_error = None
        self.authorizations = []
        self.exchanges = []
        self.calls = []
        self.before_login = []

    def cookie(self, value):
        self.instance.session.cookies.jar.set_cookie(Cookie(
            0, "fixture", value, None, False, "chatgpt.com", False, False,
            "/", True, True, None, True, None, None, {}, False))

    def fetch(self, method, url, **kwargs):
        self.calls.append((method, url, kwargs))
        path = urlparse(url).path
        body, status, location = {}, 200, None
        if path == "/api/auth/session":
            body = {"accessToken": "fixture-web", "user": {
                "email": self.fresh_email if self.web_logins else "test@example.invalid"}}
            if self.web_session_expired and not self.web_logins:
                body = {}
        elif path == "/api/auth/csrf":
            self.before_login.append((len(self.instance.session.cookies.jar),
                                      self.instance.web_snapshot(), self.instance.web_token))
            self.web_logins += 1
            body = {"csrfToken": "fixture-csrf"}
        elif path == "/api/auth/signin/openai":
            body = {"url": worker.AUTH + "/fixture-web-authorize"}
        elif path == "/fixture-web-authorize":
            body = {"page": {"type": "login_identifier"}}
        elif path == "/api/accounts/authorize/continue":
            body = {"page": {"type": "login_password"}}
        elif path == "/api/accounts/password/verify":
            if self.password_error:
                body, status = {"error": {"code": self.password_error}}, 401
            else:
                body = {"page": {"type": "mfa_challenge", "payload": {"factor_id": "fixture-factor"}}}
        elif path == "/api/accounts/mfa/verify":
            self.cookie("fresh-session")
            location = worker.WEB + "/"
        elif path == "/":
            pass
        elif path == "/backend-api/accounts/check/v4-2023-04-27":
            self.directories += 1
            if self.directory_expired and self.directories == 1:
                body, status = {"error": {"code": "token_revoked"}}, 401
            else:
                body = {"accounts": self.replacement_accounts if self.web_logins else [
                    {"id": "team-id", "plan_type": "business"}]}
        elif path == "/oauth/authorize":
            self.authorizations.append(parse_qs(urlparse(url).query))
            if len(self.authorizations) == 1 or self.repeat:
                body, status = self.first, self.first_status
                url = self.first_url or url
            else:
                body = self.account_choice()
        elif path == "/api/accounts/session/select":
            body = login_start() if self.late_restart else {"page": {"type": "codex_consent"}}
        elif path == "/api/accounts/workspace/select":
            state = self.authorizations[0 if self.stale_callback else -1]["state"][0]
            location = worker.CALLBACK + "?code=fixture-code&state=" + state
        elif path == "/oauth/token":
            self.exchanges.append(kwargs["data"])
            auth = {"chatgpt_account_id": "team-id", "chatgpt_user_id": "fixture-user",
                    "chatgpt_plan_type": "business"}
            body = {"access_token": token({"exp": time.time() + 3600, "https://api.openai.com/auth": auth}),
                    "id_token": token({"email": "test@example.invalid", "https://api.openai.com/auth": auth}),
                    "refresh_token": "fixture-refresh"}
        elif path == "/backend-api/wham/usage":
            body = {"account_id": "team-id", "plan_type": "business", "rate_limit": {}}
        else:
            raise AssertionError("unexpected endpoint: " + path)
        result = response(url, body, location)
        result.content = b"{}"
        if not location:
            result.status_code = status
        return result

    @staticmethod
    def account_choice():
        return {"page": {"type": "choose_an_account", "payload": {
            "unified_sessions": [{"id": "fixture-choice"}]}}}

    def run(self):
        # Keep TOTP away from the worker's end-of-period wait.
        with patch.object(worker.time, "time", return_value=60):
            return self.instance.run()


class OAuthRecoveryTests(unittest.TestCase):
    def test_valid_saved_web_session_restarts_full_login_then_exchanges_fresh_code(self):
        replay = Replay()
        deadline, session = replay.instance.deadline, replay.instance.session
        result = replay.run()
        self.assertTrue(result["ok"])
        self.assertEqual(result["document"]["account_id"], "team-id")
        self.assertEqual(replay.web_logins, 1)
        self.assertEqual(replay.directories, 2)
        self.assertEqual(replay.before_login, [(0, None, None)])
        self.assertEqual([c["value"] for c in result["web_session"]["cookies"]], ["fresh-session"])
        self.assertIs(replay.instance.session, session)
        self.assertEqual(replay.instance.deadline, deadline)
        self.assertEqual(len(replay.authorizations), 2)
        self.assertEqual(len(replay.exchanges), 1)
        first, second = replay.authorizations
        self.assertNotEqual(first["state"], second["state"])
        self.assertNotEqual(first["code_challenge"], second["code_challenge"])
        verifier = replay.exchanges[0]["code_verifier"]
        challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip("=")
        self.assertEqual(second["code_challenge"], [challenge])
        paths = [urlparse(url).path for _, url, _ in replay.calls]
        self.assertEqual(paths.count("/api/accounts/password/verify"), 1)
        self.assertEqual(paths.count("/api/accounts/mfa/verify"), 1)
        self.assertNotIn("/log-in", paths)
        for _, _, options in replay.calls:
            self.assertEqual(options["proxy"], replay.instance.proxy)
            self.assertTrue(options["verify"])
            self.assertFalse(options["allow_redirects"])

    def test_working_reuse_first_login_and_force_login_keep_original_paths(self):
        for saved, action, logins in ((True, "authorize", 0), (False, "authorize", 1),
                                      (True, "force_login", 1), (True, "switch_workspace", 0)):
            with self.subTest(saved=saved, action=action):
                replay = Replay(first=Replay.account_choice(), saved=saved, action=action)
                self.assertTrue(replay.run()["ok"])
                self.assertEqual(replay.web_logins, logins)
                self.assertEqual(len(replay.authorizations), 1)

    def test_repeated_restart_or_already_fresh_login_stops_without_looping(self):
        for saved, action, expired, expected in ((True, "authorize", False, 2),
                                                (False, "authorize", False, 1),
                                                (True, "force_login", False, 1),
                                                (True, "authorize", True, 1)):
            with self.subTest(saved=saved, action=action, expired=expired):
                replay = Replay(saved=saved, action=action)
                replay.repeat, replay.directory_expired = True, expired
                with self.assertRaisesRegex(worker.LoginError, "^interaction_required$"):
                    replay.run()
                self.assertEqual(replay.web_logins, 1)
                self.assertEqual(len(replay.authorizations), expected)
                self.assertFalse(replay.exchanges)

    def test_imprecise_restart_signals_do_not_trigger_recovery(self):
        changes = [{"method": "POST"}, {"method": None},
                   {"continue_url": "/log-in"}, {"continue_url": worker.AUTH + "/email-verification"},
                   {"continue_url": "https://example.invalid/log-in"},
                   {"page": {"type": "login_start", "payload": {"challenge": "required"}}},
                   {"error": {"code": "interaction_required"}}]
        for change in changes:
            with self.subTest(change=change):
                replay = Replay(first={**login_start(), **change})
                with self.assertRaises(worker.LoginError):
                    replay.run()
                self.assertEqual(replay.web_logins, 0)
        for url in (worker.AUTH + "/log-in", "https://example.invalid/oauth/authorize"):
            replay = Replay()
            replay.first_url = url
            with self.assertRaises(worker.LoginError):
                replay.run()
            self.assertEqual(replay.web_logins, 0)

    def test_other_errors_and_later_login_pages_do_not_trigger_recovery(self):
        for body, status, code in (({"page": {"type": "email_otp_verification"}}, 200, "email_verification_required"),
                                   ({"page": {"type": "phone_verification"}}, 200, "interaction_required"),
                                   ({"page": {"type": "captcha"}}, 200, "interaction_required"),
                                   ({"error": {"code": "account_banned"}}, 403, "account_banned"),
                                   (login_start(), 429, "rate_limited"),
                                   (login_start(), 401, "upstream_rejected")):
            with self.subTest(status=status, code=code):
                replay = Replay(first=body)
                replay.first_status = status
                with self.assertRaisesRegex(worker.LoginError, "^" + code + "$"):
                    replay.run()
                self.assertEqual(replay.web_logins, 0)
        replay = Replay(first=Replay.account_choice())
        replay.late_restart = True
        with self.assertRaisesRegex(worker.LoginError, "^interaction_required$"):
            replay.run()
        self.assertEqual(replay.web_logins, 0)

    def test_recovery_preserves_target_even_when_new_directory_has_higher_plan(self):
        replay = Replay()
        replay.replacement_accounts.append({"id": "other-id", "plan_type": "enterprise"})
        self.assertTrue(replay.run()["ok"])
        choices = [options["json"]["workspace_id"] for _, url, options in replay.calls
                   if urlparse(url).path == "/api/accounts/workspace/select"]
        self.assertEqual(choices, ["team-id"])

    def test_missing_target_wrong_identity_and_bad_password_stop_recovery(self):
        for case, code in (("missing", "workspace_missing"), ("identity", "identity_mismatch"),
                           ("password", "password_rejected")):
            with self.subTest(case=case):
                replay = Replay()
                if case == "missing":
                    replay.replacement_accounts = [{"id": "other-id", "plan_type": "enterprise"}]
                elif case == "identity":
                    replay.fresh_email = "other@example.invalid"
                else:
                    replay.password_error = "invalid_username_or_password"
                with self.assertRaisesRegex(worker.LoginError, "^" + code + "$"):
                    replay.run()
                self.assertEqual(replay.web_logins, 1)
                self.assertFalse(replay.exchanges)
                if case != "missing":
                    self.assertIsNone(replay.instance.web_snapshot())

    def test_original_directory_expiry_recovery_still_succeeds(self):
        replay = Replay(first=Replay.account_choice())
        replay.directory_expired = True
        self.assertTrue(replay.run()["ok"])
        self.assertEqual(replay.web_logins, 1)
        self.assertEqual(replay.directories, 2)

    def test_expired_web_session_consumes_the_same_fresh_login_budget(self):
        for first in (Replay.account_choice(), login_start()):
            with self.subTest(first=first):
                replay = Replay(first=first)
                replay.web_session_expired = True
                if first == login_start():
                    with self.assertRaisesRegex(worker.LoginError, "^interaction_required$"):
                        replay.run()
                else:
                    self.assertTrue(replay.run()["ok"])
                self.assertEqual(replay.web_logins, 1)
                self.assertEqual(len(replay.authorizations), 1)

    def test_recovery_preserves_default_action_ipv6_and_device_identity(self):
        replay = Replay()
        replay.instance.request.pop("action")
        replay.instance.request["source_ip"] = "2001:db8::21"
        replay.instance.proxy = None
        did, sid = replay.instance.did, replay.instance.sid
        self.assertTrue(replay.run()["ok"])
        self.assertEqual((replay.instance.did, replay.instance.sid), (did, sid))
        self.assertEqual(replay.web_logins, 1)
        for _, _, options in replay.calls:
            self.assertIsNone(options["proxy"])
            self.assertEqual(options["interface"], "2001:db8::21")
            self.assertEqual(options["headers"]["oai-device-id"], did)

    def test_recovery_rejects_a_callback_from_the_previous_authorization(self):
        replay = Replay()
        replay.stale_callback = True
        with self.assertRaisesRegex(worker.LoginError, "^callback_mismatch$"):
            replay.run()
        self.assertEqual(replay.web_logins, 1)
        self.assertEqual(len(replay.authorizations), 2)
        self.assertFalse(replay.exchanges)

    def test_recovery_cannot_extend_an_expired_worker_deadline(self):
        replay = Replay()
        deadline = replay.instance.deadline
        with patch.object(worker.time, "monotonic", return_value=deadline - 1) as clock:
            def fetch(method, url, **options):
                result = replay.fetch(method, url, **options)
                if urlparse(url).path == "/oauth/authorize":
                    clock.return_value = deadline + 1
                return result
            replay.instance.session.request = fetch
            with self.assertRaisesRegex(worker.LoginError, "^timeout$"):
                replay.run()
        self.assertEqual(replay.web_logins, 0)
        self.assertEqual(len(replay.authorizations), 1)
        self.assertIsNone(replay.instance.web_snapshot())

    def test_unrecoverable_login_start_keeps_public_error_contract(self):
        replay = Replay(action="force_login")
        replay.instance.session.close = Mock()
        output = io.StringIO()
        with patch.object(worker, "Login", return_value=replay.instance), \
                patch.object(worker.sys, "stdin", io.TextIOWrapper(io.BytesIO(b"{}"))), \
                patch.object(worker.sys, "stdout", output), \
                patch.object(worker.time, "time", return_value=60):
            worker.main()
        result = json.loads(output.getvalue())
        self.assertFalse(result["ok"])
        self.assertEqual(result["code"], "interaction_required")
        self.assertEqual(result["stage"], "oauth_authorize")
        self.assertFalse(result["uncertain"])
        self.assertEqual(result["web_session"]["email"], "test@example.invalid")
        self.assertNotIn("document", result)
        self.assertEqual(replay.web_logins, 1)
        replay.instance.session.close.assert_called_once()
