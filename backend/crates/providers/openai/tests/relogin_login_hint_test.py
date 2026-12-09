"""Synthetic replay of account-directed Codex authorization; no network access."""
import unittest
from urllib.parse import parse_qs, urlparse

from relogin_oauth_recovery_test import Replay, login_start
from relogin_worker_test import login, response, worker


class AccountDirectedReplay(Replay):
    def fetch(self, method, url, **kwargs):
        path = urlparse(url).path
        if path == "/api/auth/csrf":
            self.oauth_phase = False
        elif path == "/oauth/authorize":
            self.oauth_phase = True
        result = super().fetch(method, url, **kwargs)
        if path == "/oauth/authorize":
            query = parse_qs(urlparse(url).query)
            body = ({"page": {"type": "login_password"},
                     "continue_url": worker.AUTH + "/log-in/password"}
                    if query.get("login_hint") == [self.instance.request["email"]]
                    else login_start())
            result = response(url, body)
        elif path == "/api/accounts/mfa/verify" and self.oauth_phase:
            result = response(url, {"page": {"type": "sign_in_with_chatgpt_codex_consent"},
                                    "continue_url": worker.AUTH + "/sign-in-with-chatgpt/codex/consent"})
        result.content = b"{}"
        return result


class LoginHintTests(unittest.TestCase):
    def test_account_directed_authorization_completes_password_totp_and_token_verification(self):
        for saved, action, web_logins in ((True, "authorize", 0),
                                         (False, "authorize", 1),
                                         (True, "force_login", 1),
                                         (True, "switch_workspace", 0)):
            with self.subTest(saved=saved, action=action):
                replay = AccountDirectedReplay(saved=saved, action=action)
                result = replay.run()
                self.assertTrue(result["ok"])
                self.assertEqual(result["document"]["email"], replay.instance.request["email"])
                self.assertEqual(result["document"]["account_id"], "team-id")
                self.assertEqual(replay.web_logins, web_logins)
                self.assertEqual(len(replay.authorizations), 1)
                self.assertEqual(len(replay.exchanges), 1)
                paths = [urlparse(url).path for _, url, _ in replay.calls]
                self.assertEqual(paths.count("/api/accounts/password/verify"), web_logins + 1)
                self.assertEqual(paths.count("/api/accounts/mfa/verify"), web_logins + 1)
                self.assertEqual(paths[-1], "/backend-api/wham/usage")
                self.assertNotIn("/log-in", paths)
                for _, _, options in replay.calls:
                    self.assertEqual(options["proxy"], replay.instance.proxy)
                    self.assertTrue(options["verify"])

    def test_email_alias_is_url_encoded_without_changing_oauth_parameters(self):
        instance = login()
        instance.request["email"] = "test+pool@example.invalid"
        authorizations = []

        def flow(url, **options):
            query = parse_qs(urlparse(url).query)
            authorizations.append(query)
            self.assertTrue(options["oauth"])
            self.assertEqual(query["state"], [options["state"]])
            self.assertEqual(query["redirect_uri"], [worker.CALLBACK])
            self.assertEqual(query["client_id"], [worker.CLIENT])
            self.assertEqual(query["scope"], ["openid email profile offline_access"])
            self.assertEqual(query["code_challenge_method"], ["S256"])
            return "fixture-code"

        instance.flow = flow
        self.assertEqual(instance.authorization_code()[0], "fixture-code")
        self.assertEqual(authorizations[0].get("login_hint"), [instance.request["email"]])

    def test_saved_session_recovery_keeps_the_hint_on_each_authorization(self):
        replay = Replay()
        self.assertTrue(replay.run()["ok"])
        self.assertEqual(len(replay.authorizations), 2)
        self.assertEqual(replay.web_logins, 1)
        for query in replay.authorizations:
            self.assertEqual(query.get("login_hint"), [replay.instance.request["email"]])


if __name__ == "__main__":
    unittest.main()
