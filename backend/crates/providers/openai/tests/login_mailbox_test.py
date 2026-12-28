"""Offline login OTP boundaries using private synthetic mailboxes."""
import json
import os
import tempfile
import time
import unittest
from contextlib import contextmanager
from email.message import EmailMessage
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from urllib.parse import parse_qs, urlparse
from unittest.mock import patch
from relogin_worker_test import worker, login, response


@contextmanager
def pickup_server(respond):
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            status, headers, body = respond(self.path)
            self.send_response(status)
            for key, value in headers.items():
                self.send_header(key, value)
            self.end_headers()
            self.wfile.write(body.encode())

        def log_message(self, *args):
            pass

    server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    thread = Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f'http://127.0.0.1:{server.server_port}'
    finally:
        server.shutdown()
        server.server_close()
        thread.join()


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

    def test_resend_cursor_excludes_mail_present_before_the_new_send(self):
        imap = Imap()
        mailbox = self.mailbox(imap)
        imap.upper, imap.messages = 11, {10: message('111111')}
        with patch.object(worker.LoginMailbox, 'settings', return_value=self.config), patch.object(worker.LoginMailbox, 'connect', return_value=imap):
            fresh = mailbox.renew()
            self.assertIsNot(fresh, mailbox)
            self.assertEqual(mailbox.next_uid, 10)
            self.assertEqual(fresh.next_uid, 11)
            imap.upper, imap.messages = 12, {10: message('111111'), 11: message('123456')}
            self.assertEqual(fresh.wait(time.monotonic() + 1), '123456')

    def test_html_styles_and_scripts_do_not_create_extra_codes(self):
        mail = EmailMessage()
        mail['From'], mail['To'], mail['Subject'] = 'noreply@auth.openai.com', 'test@example.invalid', 'Your login code'
        mail.set_content('<head><style>body { color: #000000; }</style><script>123456</script></head><body>Verification code: <b>135790</b></body>', subtype='html')
        self.assertEqual(worker.LoginMailbox.extract(mail.as_bytes(), 'test@example.invalid'), '135790')

    def test_sparse_uids_do_not_count_as_mailbox_backlog(self):
        imap = Imap()
        mailbox = self.mailbox(imap)
        imap.upper, imap.messages = 1011, {1010: message()}
        with patch.object(worker.LoginMailbox, 'settings', return_value=self.config), patch.object(mailbox, 'connect', return_value=imap):
            self.assertEqual(mailbox.wait(time.monotonic() + 1), '135790')

    def test_configuration_revocation_validity_and_overflow_fail_closed(self):
        for fault in ('config', 'validity', 'overflow'):
            imap = Imap()
            mailbox = self.mailbox(imap)
            if fault == 'validity': imap.validity += 1
            if fault == 'overflow':
                imap.upper += 501
                imap.messages = dict.fromkeys(range(10, 511), message())
            with patch.object(worker.LoginMailbox, 'settings', return_value=None if fault == 'config' else self.config), patch.object(mailbox, 'connect', return_value=imap):
                with self.assertRaisesRegex(worker.LoginError, 'mailbox_overflow' if fault == 'overflow' else 'mailbox_changed'):
                    mailbox.wait(time.monotonic() + 1)
            self.assertFalse([c for c in imap.calls if c[0] == 'FETCH'])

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

    def test_managed_mailbox_removal_does_not_fall_back_to_private_file(self):
        instance = login()
        instance.request.update(mailbox_managed=True, mailbox=None)
        with patch.object(worker.LoginMailbox, 'settings', side_effect=AssertionError('must not read fallback')):
            instance.prepare_login_mailbox()
        self.assertIsNone(instance.login_mailbox.config)
        self.assertFalse(instance.mailbox_error)

    def test_pickup_cursor_ignores_old_codes_wrong_recipient_and_css(self):
        old = {'id': 'old', 'code': '111111'}
        fresh = {'id': 'new', 'to': 'test@example.invalid', 'body': '<style>#000000</style>Verification code: 135790', 'receivedAt': time.time()}
        with patch.dict(worker.PickupCursor.__init__.__globals__, pickup_read=lambda *args: [old]):
            cursor = worker.PickupCursor('https://mail.example.invalid/messages/test-fixture', 'test@example.invalid')
        with patch.dict(worker.PickupCursor.poll.__globals__, pickup_read=lambda *args: [old, fresh]):
            self.assertEqual(cursor.poll(), '135790')
            self.assertIsNone(cursor.poll())
        self.assertIsNone(worker.pickup_code({**fresh, 'to': 'other@example.invalid'}, 'test@example.invalid'))
        self.assertIsNone(worker.pickup_code({**fresh, 'receivedAt': time.time() - 100}, 'test@example.invalid', time.time()))
        self.assertIsNone(worker.pickup_code({'code': '135790 and 246802'}, 'test@example.invalid'))

    def test_pickup_json_wrappers_and_configured_login_use_current_flow(self):
        values = worker.pickup_messages({'data': {'messages': [{'verificationCode': '135790'}]}})
        self.assertEqual(worker.pickup_code(values[0], 'test@example.invalid'), '135790')
        with patch.object(worker, 'PickupCursor') as pickup:
            pickup.return_value.poll.return_value = '135790'
            mailbox = worker.LoginMailbox.configured('test@example.invalid', {'pickup_url': 'https://mail.example.invalid/messages/test-fixture'})
            self.assertEqual(mailbox.wait(time.monotonic() + 1), '135790')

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


class PickupHttpTests(unittest.TestCase):
    def test_json_api_and_html_fallback_read_real_responses(self):
        for mode in ('json', 'api', 'html'):
            paths = []
            def respond(path):
                paths.append(path)
                parsed = urlparse(path)
                query = parse_qs(parsed.query)
                if mode == 'json' and query.get('json') == ['1']:
                    return 200, {}, json.dumps({'data': {'messages': [
                        {'id': 'login', 'emailCode': '135790', 'to': 'test@example.invalid'},
                        {'id': 'other', 'body': 'Private mail', 'to': 'other@example.invalid'},
                    ]}})
                if mode == 'api' and parsed.path == '/api/messages':
                    self.assertEqual(query, {'email': ['test@example.invalid'], 'token': ['fixture'], 'limit': ['20']})
                    return 200, {}, json.dumps({'items': [{'verify_code': '135790'}]})
                if mode == 'html' and query.get('_otp_html') == ['1']:
                    return 200, {}, '<style>#000000</style><p>Login code: 135790</p>'
                return 404, {}, ''
            with pickup_server(respond) as base:
                values = worker.pickup_read(base + '/messages/fixture?extra=retained', 'test@example.invalid')
            self.assertEqual(len(values), 1)
            self.assertEqual(worker.pickup_code(values[0], 'test@example.invalid'), '135790')
            self.assertTrue(any('extra=retained' in path for path in paths))

    def test_cross_origin_redirect_and_oversized_body_are_rejected(self):
        calls = []
        def destination(path):
            calls.append(path)
            return 200, {}, '{"code":"135790"}'
        with pickup_server(destination) as other:
            for mode in ('redirect', 'size'):
                def respond(path):
                    if mode == 'redirect':
                        return 302, {'Location': other + '/private'}, ''
                    return 200, {}, 'x' * 262145
                with pickup_server(respond) as base:
                    with self.assertRaisesRegex(ValueError, 'pickup unavailable'):
                        worker.pickup_read(base + '/pickup', 'test@example.invalid')
        self.assertEqual(calls, [])

    def test_same_origin_redirect_remains_supported(self):
        def respond(path):
            return (200, {}, '{"otp":"135790"}') if path == '/result' else (302, {'Location': '/result'}, '')
        with pickup_server(respond) as base:
            values = worker.pickup_read(base + '/pickup', 'test@example.invalid')
        self.assertEqual(values, [{'otp': '135790'}])


if __name__ == '__main__': unittest.main()
