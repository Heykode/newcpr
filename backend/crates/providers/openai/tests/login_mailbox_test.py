"""Offline login OTP boundaries using private synthetic mailboxes."""
import json
import os
import tempfile
import time
import unittest
from email.message import EmailMessage
from pathlib import Path
from unittest.mock import patch
from relogin_worker_test import worker, login, response


def message(code='135790', recipient='test@example.invalid', sender='noreply@auth.openai.com', html=False):
    mail = EmailMessage()
    mail['From'], mail['To'], mail['Subject'] = sender, recipient, 'Your login code'
    mail.set_content(f'<p>Verification code <b>{code}</b></p>' if html else f'Verification code: {code}', subtype='html' if html else 'plain')
    return mail.as_bytes()


class Imap:
    def __init__(self):
        self.validity, self.upper = 7, 10
        self.messages, self.calls = {}, []
    def __enter__(self): return self
    def __exit__(self, *args): pass
    def response(self, key): return key, [str(self.validity if key == 'UIDVALIDITY' else self.upper).encode()]
    def uid(self, command, *args):
        self.calls.append((command, args))
        if command == 'SEARCH': return 'OK', [b' '.join(str(i).encode() for i in self.messages)]
        return 'OK', [(b'metadata', self.messages[int(args[0])])]


class MailboxTests(unittest.TestCase):
    config = {'host': 'imap.example.invalid', 'user': 'test@example.invalid', 'password': 'test-only-password'}

    def mailbox(self, imap):
        with patch.object(worker.LoginMailbox, 'settings', return_value=self.config), patch.object(worker.LoginMailbox, 'connect', return_value=imap):
            return worker.LoginMailbox('test@example.invalid')

    def test_extract_requires_exact_recipient_sender_and_single_login_code(self):
        for html in (False, True):
            self.assertEqual(worker.LoginMailbox.extract(message(html=html), 'test@example.invalid'), '135790')
        for raw in (message(recipient='other@example.invalid'), message(sender='noreply@other.invalid'), message('135790 and 246802'), message('password reset 135790')):
            self.assertIsNone(worker.LoginMailbox.extract(raw, 'test@example.invalid'))

    def test_cursor_ignores_old_mail_and_uses_peek(self):
        imap = Imap()
        mailbox = self.mailbox(imap)
        imap.upper, imap.messages = 11, {9: message('111111'), 10: message()}
        with patch.object(worker.LoginMailbox, 'settings', return_value=self.config), patch.object(mailbox, 'connect', return_value=imap):
            self.assertEqual(mailbox.wait(time.monotonic() + 1), '135790')
        self.assertEqual([args for command, args in imap.calls if command == 'FETCH'], [('10', '(BODY.PEEK[]<0.262144>)')])
        self.assertEqual(mailbox.next_uid, 11)

    def test_configuration_revocation_validity_and_overflow_fail_closed(self):
        for fault in ('config', 'validity', 'overflow'):
            imap = Imap()
            mailbox = self.mailbox(imap)
            if fault == 'validity': imap.validity += 1
            if fault == 'overflow': imap.upper += 501
            with patch.object(worker.LoginMailbox, 'settings', return_value=None if fault == 'config' else self.config), patch.object(mailbox, 'connect', return_value=imap):
                with self.assertRaisesRegex(worker.LoginError, 'mailbox_overflow' if fault == 'overflow' else 'mailbox_changed'):
                    mailbox.wait(time.monotonic() + 1)
            self.assertFalse(imap.calls)

    def test_duplicate_code_is_not_submitted_twice(self):
        imap = Imap()
        mailbox = self.mailbox(imap)
        mailbox.used.add('135790')
        imap.upper, imap.messages = 11, {10: message()}
        with patch.object(worker.LoginMailbox, 'settings', return_value=self.config), patch.object(mailbox, 'connect', return_value=imap), patch.object(worker.time, 'sleep', side_effect=worker.LoginError('test_poll_stopped')):
            with self.assertRaisesRegex(worker.LoginError, 'test_poll_stopped'):
                mailbox.wait(time.monotonic() + 1)
        self.assertEqual(mailbox.next_uid, 11)

    def test_private_configuration_permissions_and_identity(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'mailboxes.json'
            path.write_text(json.dumps({'test@example.invalid': self.config}))
            path.chmod(0o600)
            with patch.dict(os.environ, {'CPR_TEAM_MAILBOX_FILE': str(path)}):
                self.assertEqual(worker.LoginMailbox.settings('test@example.invalid'), self.config)
                self.assertIsNone(worker.LoginMailbox.settings('other@example.invalid'))
                path.chmod(0o644)
                with self.assertRaises(ValueError): worker.LoginMailbox.settings('test@example.invalid')

    def test_login_flow_submits_code_to_matching_validation_endpoint(self):
        instance = login()
        calls = []
        def fetch(method, url, **kwargs):
            calls.append((method, url, kwargs))
            if method == 'GET': return response(worker.AUTH + '/email-verification', {'page': {'type': 'email_otp_verification'}})
            return response(worker.WEB + '/')
        instance.fetch = fetch
        with patch.object(worker.LoginMailbox, '__init__', return_value=None), patch.object(worker.LoginMailbox, 'config', self.config, create=True), patch.object(worker.LoginMailbox, 'wait', return_value='135790'):
            instance.flow(worker.AUTH + '/oauth/authorize')
        self.assertEqual(calls[1][1], worker.AUTH + '/api/accounts/email-otp/validate')
        self.assertEqual(calls[1][2]['json'], {'code': '135790'})

    def test_each_flow_prepares_new_cursor_and_prepared_flow_reuses_it(self):
        instance = login()
        instance.fetch = lambda *args, **kwargs: response(worker.WEB + '/')
        with patch.object(instance, 'prepare_login_mailbox') as prepare:
            instance.flow(worker.AUTH + '/log-in')
            instance.fetch = lambda *args, **kwargs: response(worker.AUTH + '/oauth/authorize', location='http://localhost:1455/auth/callback?code=test-code&state=test-state')
            instance.flow(worker.AUTH + '/oauth/authorize', oauth=True, state='test-state')
            instance.fetch = lambda *args, **kwargs: response(worker.WEB + '/')
            instance.flow(worker.AUTH + '/log-in', mailbox_prepared=True)
        self.assertEqual(prepare.call_count, 2)


if __name__ == '__main__': unittest.main()
