"""Synthetic messages only. No use of a network or account configuration."""
import io
import json
import runpy
import unittest
from pathlib import Path
from unittest.mock import patch

pickup = runpy.run_path(str(Path(__file__).resolve().parents[3] / "runtime/mail_pickup.py"))
reader = runpy.run_path(str(Path(__file__).resolve().parents[1] / "src/postgres/relogin/desk/mail_reader.py"), init_globals=pickup)


class Inbox:
    def __init__(self, total=30):
        self.total = total
        self.reads = []
        self.windows = []
        self.step = 1
        self.untagged_responses = {}

    def select(self, name, readonly):
        assert name == "INBOX" and readonly
        return "OK", [str(self.total)]

    def response(self, key):
        assert key == "UIDVALIDITY"
        return key, [b"8"]

    def fetch(self, interval, fields):
        assert fields == "(UID)"
        start, end = map(int, interval.split(":"))
        assert 1 <= start <= end <= self.total and end - start < 26
        self.windows.append((start, end))
        return "OK", [f"{n} (UID {n * self.step})".encode() for n in range(start, end + 1)]

    def uid(self, op, *args):
        assert op == "FETCH" and "PEEK" in args[1]
        self.reads.append(int(args[0]))
        return "OK", [(b'1 (INTERNALDATE "01-Jan-2026 10:00:00 +0800"', b"Subject: Team invitation\r\n\r\nBody")]


class MailTests(unittest.TestCase):
    def test_pickup_code_fields_create_only_redacted_arrival_notifications(self):
        request = json.dumps({'settings': {'pickup_url': 'https://mail.example.invalid/pickup'},
                              'alias': 'reader@example.invalid', 'mailbox': 'scope'})
        for field in ('code', 'otp', 'verificationCode', 'verification_code', 'email_code', 'emailCode', 'verify_code', 'verifyCode'):
            item = {field: '135790', 'subject': 'Invoice private-subject', 'from': 'private@example.invalid'}
            with patch('sys.stdin', io.StringIO(request)), patch.dict(reader['main'].__globals__, pickup_read=lambda *args: [item]):
                page = reader['main']()
            self.assertEqual(len(page['messages']), 1)
            self.assertEqual(page['messages'][0]['category'], 'security')
            for private in ('135790', 'private-subject', 'private@example.invalid'):
                self.assertNotIn(private, str(page))

    def test_login_verification_arrival_only_exposes_a_fixed_notice(self):
        raw = (b'From: Display-name-secret <private@example.invalid>\r\n'
               b'Subject: Your sign-in code: private-subject\r\n'
               b'Content-Type: text/html\r\n\r\n'
               b'<p>Use 123456 to log in</p><a href="https://example.invalid/private">private-body</a>')
        notice = reader['parse_message'](raw, 'scope', 8, 5,
                                         b'1 (INTERNALDATE "01-Jan-2026 10:00:00 +0800"')
        self.assertIsNotNone(notice)
        self.assertEqual(notice['category'], 'security')
        self.assertEqual(notice['received_at'], '2026-01-01T02:00:00+00:00')
        self.assertIn('登录验证', notice['subject'])
        for secret in ('123456', 'example.invalid', 'private', 'Display-name-secret'):
            self.assertNotIn(secret, str(notice))
        large = reader['parse_message'](raw + b'x' * 262144, 'scope', 8, 5)
        self.assertEqual(large['body'], notice['body'])
        self.assertIsNone(reader['parse_message'](
            b'Subject: Password reset\r\n\r\nYour login code is 123456', 'scope', 8, 6))

    def test_bill_with_numeric_reference_is_not_lost(self):
        raw = b"Subject: Invoice 123456\r\n\r\nPayment for invoice 123456 received"
        bill = reader["parse_message"](raw, "team@example.invalid", 1, 1)
        self.assertEqual(bill["category"], "billing")
        self.assertIn("Payment", bill["body"])
        self.assertNotIn("123456", str(bill))
        for raw in [b"Subject: Invoice\r\n\r\nVerification code: 123456",
                    b"Subject: Reset your password\r\n\r\nPrivate message"]:
            self.assertIsNone(reader["parse_message"](raw, "team@example.invalid", 1, 2))

    def test_bounded_windows_for_empty_and_sparse_large_mailboxes(self):
        inbox = Inbox(0)
        request = {"mailbox": "reader@example.invalid", "older": False}
        self.assertEqual(reader["collect"](inbox, request)["messages"], [])
        inbox.total = 500000
        inbox.step = 3
        page = reader["collect"](inbox, request)
        self.assertEqual((page["oldest"], page["newest"]), (1499928, 1500000))
        self.assertEqual(len(inbox.windows), 1)
        request.update(validity=8, oldest=304, newest=1470001, more=True)
        self.assertEqual(reader["collect"](inbox, request)["newest"], 1470075)
        request.update(older=True)
        self.assertEqual(reader["collect"](inbox, request)["oldest"], 231)
        self.assertLess(len(inbox.windows), 45)
        inbox.untagged_responses["EXPUNGE"] = [b"1"]
        with self.assertRaises(ValueError):
            reader["collect"](inbox, request)

    def test_backward_and_forward_cursors_are_independent(self):
        inbox = Inbox()
        request = {"mailbox": "reader@example.invalid", "older": False}
        page = reader["collect"](inbox, request)
        self.assertEqual((page["oldest"], page["newest"], page["more"]), (6, 30, True))
        self.assertEqual(inbox.reads, list(range(6, 31)))
        self.assertEqual(page["messages"][0]["received_at"], "2026-01-01T02:00:00+00:00")
        self.assertEqual(reader["collect"](inbox, request)["messages"], page["messages"])
        inbox.total = 60
        newer = reader["collect"](inbox, dict(request, **page))
        self.assertEqual((newer["oldest"], newer["newest"], newer["pending"]), (6, 55, True))
        prior = reader["collect"](inbox, dict(request, **newer, older=True))
        self.assertEqual((prior["oldest"], prior["newest"], prior["more"]), (1, 55, False))
        updated = reader["collect"](inbox, dict(request, **prior))
        self.assertEqual(len(updated["messages"]), 5)
        self.assertEqual(updated["newest"], 60)
        self.assertFalse(updated["more"])
        self.assertFalse(reader["collect"](inbox, dict(request, **updated))["messages"])
        request.update(validity=9, older=True, oldest=6)
        self.assertEqual(reader["collect"](inbox, request)["state"], "changed")

    def test_text_only_and_message_scope(self):
        raw = (b"Subject: Workspace notice\r\nContent-Type: text/html; charset=utf-8\r\n\r\n"
               b"<html><script>bad()</script><a href='https://example.invalid'>team</a></html>")
        item = reader["parse_message"](raw, "team@example.invalid", 1, 1)
        self.assertEqual((item["category"], item["body"]), ("team", "team"))
        for args in [("other@example.invalid", 1, 1), ("team@example.invalid", 2, 1),
                     ("team@example.invalid", 1, 2)]:
            self.assertNotEqual(item["id"], reader["parse_message"](raw, *args)["id"])
        private = b"Subject: Verification code\r\n\r\nNot stored"
        self.assertIsNone(reader["parse_message"](private, "team@example.invalid", 1, 1))
        large = b"Subject: Team HTTPS://example.invalid\r\n\r\n" + b"X" * 25000
        result = reader["parse_message"](large, "team@example.invalid", 1, 1)
        self.assertNotIn("example.invalid", result["subject"])
        self.assertIn("截断", result["body"])
