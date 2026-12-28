"""Offline email continuation: no external requests or real login material."""
import io
import json
import queue
import select
import subprocess
import sys
import threading
import time
import types
import unittest
from unittest.mock import patch
from relogin_worker_test import worker, login, response


class EmailInputTests(unittest.TestCase):
    def test_interactive_email_returns_to_original_web_and_oauth_flows(self):
        for oauth in (False, True):
            instance = self.instance()
            session, deadline = instance.session, instance.deadline
            calls, events = [], []
            def fetch(method, url, **kwargs):
                calls.append((method, url, kwargs))
                if url.endswith('/oauth/authorize'):
                    return response(url, {'page': {'type': 'email_otp_send'}})
                if url.endswith('/email-otp/send'):
                    return response(url, {'page': {'type': 'email_otp_verification'}})
                if url.endswith('/log-in/password'):
                    return response(url, {'page': {'type': 'login_password'}})
                if url.endswith('/password/verify'):
                    return response(url, {'page': {'type': 'email_otp_verification'}})
                if url.endswith('/email-otp/validate'):
                    self.assertEqual(kwargs['json'], {'code': '123456'})
                    target = 'http://localhost:1455/auth/callback?state=fixture-state&code=fixture-code' if oauth else worker.WEB + '/'
                    return response(url, location=target)
                self.assertEqual(url, worker.WEB + '/')
                return response(url)
            def publish(raw, **kwargs):
                event = json.loads(raw)
                events.append(event)
                if event.get('event') == 'email_verification' and event['view']['state'] == 'waiting':
                    instance.email_commands.queue.put({'challengeId': event['view']['challengeId'], 'action': 'email_otp', 'code': '123456'})
            instance.fetch = fetch
            with patch('builtins.print', side_effect=publish):
                result = instance.flow(worker.AUTH + '/oauth/authorize', oauth=oauth, state='fixture-state', mailbox_prepared=True)
            self.assertEqual(result, 'fixture-code' if oauth else None)
            self.assertIs(instance.session, session)
            self.assertEqual(instance.deadline, deadline)
            self.assertEqual(sum(url.endswith('/email-otp/send') for _, url, _ in calls), 1)
            self.assertEqual(sum(url.endswith('/email-otp/validate') for _, url, _ in calls), 1)
            self.assertEqual(events[-1]['event'], 'email_verification_end')

    def test_jsonl_process_continues_two_challenges_and_exits_cleanly(self):
        program = '''
import json, sys, types
from relogin_worker_test import worker, login, response
request = json.loads(sys.stdin.buffer.readline())
instance = login()
instance.request.update(request)
instance.login_mailbox = types.SimpleNamespace(config=None)
instance.mailbox_error = False
instance.fetch = lambda *args, **kwargs: response(worker.AUTH)
try:
    instance.verify_email()
    instance.verify_email()
finally:
    instance.email_commands.close()
print(json.dumps({"ok": True}), flush=True)
'''
        process = subprocess.Popen([sys.executable, '-B', '-c', program], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, bufsize=0)
        events, challenges = [], []
        try:
            process.stdin.write(b'{"interactive_email":true}\n')
            while True:
                self.assertTrue(select.select([process.stdout], [], [], 4)[0], 'worker event timeout')
                event = json.loads(process.stdout.readline())
                events.append(event)
                if event.get('ok'):
                    break
                if event.get('event') == 'email_verification' and event['view']['state'] == 'waiting':
                    challenge = event['view']['challengeId']
                    if challenges:
                        process.stdin.write((json.dumps({'challengeId': challenges[0], 'action': 'cancel'}) + '\n').encode())
                    challenges.append(challenge)
                    process.stdin.write((json.dumps({'challengeId': challenge, 'action': 'email_otp', 'code': '123456'}) + '\n').encode())
            self.assertEqual(process.wait(timeout=4), 0)
            self.assertEqual(len(challenges), 2)
            self.assertNotEqual(*challenges)
            self.assertEqual(process.stderr.read(), b'')
            self.assertNotIn('123456', json.dumps(events))
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
            process.stdin.close()
            process.stdout.close()
            process.stderr.close()

    def instance(self, mailbox=None):
        instance = login()
        instance.request['interactive_email'] = True
        instance.mailbox_error = False
        instance.login_mailbox = mailbox or types.SimpleNamespace(config=None)
        instance.email_commands = types.SimpleNamespace(queue=queue.Queue())
        return instance

    def run_input(self, instance, decide):
        events = []
        def publish(raw, **kwargs):
            event = json.loads(raw)
            events.append(event)
            if event.get('event') == 'email_verification' and event['view']['state'] == 'waiting':
                view = event['view']
                command = decide(view)
                if command:
                    instance.email_commands.queue.put({'challengeId': view['challengeId'], **command})
        with patch('builtins.print', side_effect=publish):
            result = instance.verify_email()
        return result, events

    def test_wrong_code_resend_and_success_keep_session_and_deadline(self):
        instance = self.instance()
        original_session, deadline = instance.session, instance.deadline
        calls, waiting = [], []
        def fetch(method, url, **kwargs):
            calls.append((method, url, kwargs))
            if len(calls) == 1:
                raise worker.LoginError('email_otp_rejected')
            return response(url)
        instance.fetch = fetch
        def decide(view):
            waiting.append(view.copy())
            return [dict(action='email_otp', code='123456'), dict(action='resend_email'), dict(action='email_otp', code='654321')][len(waiting) - 1]
        _, events = self.run_input(instance, decide)
        self.assertEqual([v['notice'] for v in waiting], ['required', 'incorrect', 'resent'])
        self.assertEqual(len({v['challengeId'] for v in waiting}), 3)
        self.assertEqual(len({v['expiresAt'] for v in waiting}), 1)
        self.assertEqual([url.rsplit('/', 1)[-1] for _, url, _ in calls], ['validate', 'resend', 'validate'])
        self.assertEqual(calls[1][2]['json'], {})
        self.assertEqual(instance.deadline, deadline)
        self.assertIs(instance.session, original_session)
        self.assertEqual(events[-1], {'event': 'email_verification_end'})
        self.assertNotIn('123456', json.dumps(events))
        self.assertNotIn('654321', json.dumps(events))

    def test_stale_challenge_and_invalid_code_never_reach_upstream(self):
        instance = self.instance()
        calls = []
        instance.fetch = lambda *args, **kwargs: calls.append(kwargs['json']['code']) or response(worker.AUTH)
        def decide(view):
            for command in ({'challengeId': 'old', 'action': 'email_otp', 'code': '000000'},
                            {'challengeId': view['challengeId'], 'action': 'email_otp', 'code': 'abcdef'}):
                instance.email_commands.queue.put(command)
            return dict(action='email_otp', code='123456')
        self.run_input(instance, decide)
        self.assertEqual(calls, ['123456'])

    def test_resend_429_keeps_waiting_without_claiming_success(self):
        instance = self.instance()
        notices = []
        def fetch(*args, **kwargs):
            raise worker.LoginError('rate_limited')
        instance.fetch = fetch
        def decide(view):
            notices.append(view['notice'])
            return dict(action='resend_email' if len(notices) == 1 else 'cancel')
        with self.assertRaisesRegex(worker.LoginError, 'email_verification_cancelled'):
            self.run_input(instance, decide)
        self.assertEqual(notices, ['required', 'resend_limited'])

    def test_transport_failure_does_not_replay_submission(self):
        instance = self.instance()
        calls = []
        def fetch(*args, **kwargs):
            calls.append(kwargs)
            raise OSError('offline')
        instance.fetch = fetch
        with self.assertRaises(OSError):
            self.run_input(instance, lambda _: dict(action='email_otp', code='123456'))
        self.assertEqual(len(calls), 1)

    def test_deadline_expiry_clears_waiting(self):
        instance = self.instance()
        instance.deadline = time.monotonic() + 5.15
        with self.assertRaisesRegex(worker.LoginError, 'email_verification_timeout'):
            self.run_input(instance, lambda _: None)

    def test_unavailable_mailbox_can_be_completed_manually(self):
        instance = self.instance()
        instance.mailbox_error, instance.login_mailbox = True, None
        instance.fetch = lambda *args, **kwargs: response(worker.AUTH)
        _, events = self.run_input(instance, lambda view: dict(action='email_otp', code='123456'))
        self.assertEqual(events[0]['view']['notice'], 'mailbox_unavailable')
        self.assertFalse(events[0]['view']['automatic'])

    def test_auto_pickup_success_and_timeout_fallback(self):
        for failure in (False, True):
            def wait(*args, **kwargs):
                if failure:
                    raise worker.LoginError('email_verification_timeout')
                return '123456'
            instance = self.instance(types.SimpleNamespace(config={}, wait=wait))
            codes = []
            instance.fetch = lambda *args, **kwargs: codes.append(kwargs['json']['code']) or response(worker.AUTH)
            _, events = self.run_input(instance, lambda view: dict(action='email_otp', code='654321') if view['notice'] == 'mailbox_timeout' else None)
            self.assertEqual(codes, ['654321' if failure else '123456'])
            self.assertEqual(events[-1]['event'], 'email_verification_end')

    def test_manual_input_does_not_wait_for_slow_inbox(self):
        release = threading.Event()
        def wait(*args, **kwargs):
            release.wait(2)
            return '654321'
        instance = self.instance(types.SimpleNamespace(config={}, wait=wait))
        codes = []
        instance.fetch = lambda *args, **kwargs: codes.append(kwargs['json']['code']) or response(worker.AUTH)
        started = time.monotonic()
        try:
            self.run_input(instance, lambda _: dict(action='email_otp', code='123456'))
            self.assertLess(time.monotonic() - started, 1)
            self.assertEqual(codes, ['123456'])
        finally:
            release.set()

    def test_only_explicit_invalid_email_code_is_retryable(self):
        for code, status, expected in [('wrong_email_otp_code', 400, 'email_otp_rejected'),
                                       ('account_banned', 403, 'account_banned'),
                                       ('invalid_email_otp', 429, 'rate_limited'),
                                       ('unknown', 400, 'upstream_rejected')]:
            instance = self.instance()
            reply = types.SimpleNamespace(content=b'{}', status_code=status, json=lambda: {'error': {'code': code}})
            instance.session.request = lambda *args, **kwargs: reply
            with self.assertRaisesRegex(worker.LoginError, f'^{expected}$'):
                instance.fetch('POST', worker.AUTH + '/api/accounts/email-otp/validate', json={'code': '123456'})


if __name__ == '__main__':
    unittest.main()
