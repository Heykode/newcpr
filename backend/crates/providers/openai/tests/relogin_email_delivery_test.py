"""Email delivery acknowledgements and same-session continuation, fully offline."""
import json
import unittest
from unittest.mock import patch
import relogin_email_input_test as email_tests
from relogin_worker_test import worker, response


class EmailDeliveryTests(unittest.TestCase):
    instance = email_tests.EmailInputTests.instance
    run_input = email_tests.EmailInputTests.run_input

    def test_resend_rejects_redirect_html_and_negative_acknowledgements(self):
        replies = [
            response(worker.AUTH, location=worker.AUTH + '/log-in'),
            response(worker.AUTH, location=worker.AUTH + '/email-verification'),
            response(worker.AUTH, {'error': {'code': 'rejected'}}),
            response(worker.AUTH, {'success': False}),
            response(worker.AUTH, {'ok': False}),
            response(worker.AUTH, {'page': {'type': 'login_password'}}),
            response(worker.AUTH, {'continue_url': worker.AUTH + '/log-in'}),
        ]
        html = response(worker.AUTH)
        html.headers = {'content-type': 'text/html'}
        html.content = b'<html><title>Just a moment</title></html>'
        html.text = html.content.decode()
        html.json = lambda: (_ for _ in ()).throw(ValueError('HTML'))
        replies.append(html)
        for reply in replies:
            with self.subTest(status=reply.status_code, body=reply.__dict__):
                instance = self.instance()
                calls, notices = [], []
                reply.content = getattr(reply, 'content', b'{}')
                def request(method, url, **kwargs):
                    calls.append((method, url))
                    return reply
                instance.session.request = request
                def decide(view):
                    notices.append(view['notice'])
                    return {'action': 'resend_email' if len(notices) == 1 else 'cancel'}
                with self.assertRaisesRegex(worker.LoginError, '^email_(send_unconfirmed|session_expired)$'):
                    self.run_input(instance, decide)
                self.assertNotIn('resent', notices)
                self.assertEqual(calls, [('POST', worker.AUTH + '/api/accounts/email-otp/resend')])

    def test_post_mfa_email_alias_navigation_and_referer_preserve_query(self):
        for kind in ('email_otp_verification', 'email_verification'):
            for oauth in (False, True):
                with self.subTest(kind=kind, oauth=oauth):
                    instance = self.instance()
                    calls, events = [], []
                    context = worker.AUTH + '/email-verification?auth_page=after-mfa'
                    def request(method, url, **kwargs):
                        calls.append((method, url, kwargs))
                        if url.endswith('/oauth/authorize'):
                            body = {'page': {'type': 'mfa_challenge', 'payload': {'factor_id': 'fixture-factor'}}}
                        elif url.endswith('/mfa/verify'):
                            body = {'page': {'type': kind}, 'continue_url': context}
                        elif url == context:
                            self.assertIn('text/html', kwargs['headers']['Accept'])
                            body = {'page': {'type': kind}}
                        elif url.endswith('/email-otp/resend'):
                            self.assertEqual(kwargs['headers']['Referer'], context)
                            self.assertEqual(kwargs['json'], {})
                            body = {'success': True}
                        elif url.endswith('/email-otp/validate'):
                            self.assertEqual(kwargs['headers']['Referer'], context)
                            target = 'http://localhost:1455/auth/callback?state=fixture&code=accepted' if oauth else worker.WEB + '/'
                            reply = response(url, location=target)
                            reply.content = b''
                            return reply
                        else:
                            self.assertEqual(url, worker.WEB + '/')
                            body = {}
                        reply = response(url, body)
                        reply.content = json.dumps(body).encode()
                        return reply
                    instance.session.request = request
                    def publish(raw, **kwargs):
                        event = json.loads(raw)
                        events.append(event)
                        if event.get('event') == 'email_verification' and event['view']['state'] == 'waiting':
                            action = {'action': 'resend_email'} if event['view']['notice'] == 'required' else {'action': 'email_otp', 'code': '123456'}
                            instance.email_commands.queue.put({'challengeId': event['view']['challengeId'], **action})
                    session, deadline = instance.session, instance.deadline
                    with patch('builtins.print', side_effect=publish), patch.object(worker.time, 'time', return_value=60):
                        result = instance.flow(worker.AUTH + '/oauth/authorize', oauth=oauth, state='fixture', mailbox_prepared=True)
                    self.assertEqual(result, 'accepted' if oauth else None)
                    self.assertEqual(sum(url == context for _, url, _ in calls), 1)
                    self.assertFalse(any(url.endswith('/email-otp/send') for _, url, _ in calls))
                    self.assertIs(instance.session, session)
                    self.assertEqual(instance.deadline, deadline)
                    self.assertNotIn('123456', json.dumps(events))

    def test_explicit_send_is_not_replayed_when_upstream_repeats_stage(self):
        instance = self.instance()
        calls = []
        def fetch(method, url, **kwargs):
            calls.append((method, url))
            return response(url, {'page': {'type': 'email_otp_send'}})
        instance.fetch = fetch
        with self.assertRaises(worker.LoginError):
            instance.flow(worker.AUTH + '/oauth/authorize', oauth=True, mailbox_prepared=True)
        self.assertEqual(sum(url.endswith('/email-otp/send') for _, url in calls), 1)

    def test_explicit_send_rejects_login_redirect_before_reentering_login(self):
        instance = self.instance()
        calls = []
        def fetch(method, url, **kwargs):
            calls.append((method, url))
            if url.endswith('/oauth/authorize'):
                return response(url, {'page': {'type': 'email_otp_send'}})
            if url.endswith('/email-otp/send'):
                return response(url, location=worker.AUTH + '/log-in')
            self.fail('must not restart expired login')
        instance.fetch = fetch
        with self.assertRaisesRegex(worker.LoginError, '^email_session_expired$'):
            instance.flow(worker.AUTH + '/oauth/authorize', oauth=True, mailbox_prepared=True)
        self.assertEqual(len(calls), 2)

    def test_direct_verification_never_invents_an_automatic_send(self):
        instance = self.instance()
        calls = []
        instance.fetch = lambda method, url, **kwargs: calls.append((method, url)) or response(url, {'page': {'type': 'email_otp_verification'}})
        def publish(raw, **kwargs):
            event = json.loads(raw)
            if event.get('event') == 'email_verification':
                instance.email_commands.queue.put({'challengeId': event['view']['challengeId'], 'action': 'cancel'})
        with patch('builtins.print', side_effect=publish):
            with self.assertRaisesRegex(worker.LoginError, '^email_verification_cancelled$'):
                instance.flow(worker.AUTH + '/oauth/authorize', oauth=True, mailbox_prepared=True)
        self.assertEqual(calls, [('GET', worker.AUTH + '/oauth/authorize')])

    def test_send_acknowledgement_or_verification_redirect_waits_once(self):
        context = worker.AUTH + '/email-verification?auth_page=sent'
        for status in (200, 204, 302, 303):
            with self.subTest(status=status):
                instance = self.instance()
                calls, notices = [], []
                def fetch(method, url, **kwargs):
                    calls.append((method, url))
                    if url.endswith('/oauth/authorize'):
                        return response(url, {'page': {'type': 'email_otp_send'}})
                    if url.endswith('/email-otp/send'):
                        reply = response(url, location=context if status >= 300 else None)
                        reply.status_code = status
                        return reply
                    self.assertEqual(url, context)
                    return response(url, {'page': {'type': 'email_otp_verification'}})
                instance.fetch = fetch
                def publish(raw, **kwargs):
                    event = json.loads(raw)
                    if event.get('event') == 'email_verification':
                        notices.append(event['view']['notice'])
                        instance.email_commands.queue.put({'challengeId': event['view']['challengeId'], 'action': 'cancel'})
                with patch('builtins.print', side_effect=publish):
                    with self.assertRaisesRegex(worker.LoginError, '^email_verification_cancelled$'):
                        instance.flow(worker.AUTH + '/oauth/authorize', oauth=True, mailbox_prepared=True)
                self.assertEqual(notices, ['required'])
                self.assertEqual(sum(url.endswith('/email-otp/send') for _, url in calls), 1)
                self.assertEqual(sum(url == context for _, url in calls), int(status >= 300))

    def test_password_fallback_preserves_email_page_query(self):
        instance = self.instance()
        context = worker.AUTH + '/email-verification?auth_page=login'
        password = worker.AUTH + '/log-in/password?auth_page=login'
        calls = []
        def fetch(method, url, **kwargs):
            calls.append((method, url))
            if url.endswith('/oauth/authorize'):
                return response(context, {'page': {'type': 'email_otp_verification'}})
            if url == password:
                self.assertEqual(kwargs['headers']['Referer'], context)
                return response(url, {'page': {'type': 'login_password'}})
            self.assertEqual(url, worker.AUTH + '/api/accounts/password/verify')
            raise worker.LoginError('password_rejected')
        instance.fetch = fetch
        with self.assertRaisesRegex(worker.LoginError, '^password_rejected$'):
            instance.flow(worker.AUTH + '/oauth/authorize', mailbox_prepared=True)
        self.assertEqual(calls[1], ('GET', password))

    def test_send_accepts_successful_receipts_without_requiring_json_objects(self):
        for resend in (False, True):
            for status, content in ((200, ''), (200, 'OK'), (200, 'null'), (200, '[]'),
                                    (200, '{}'), (202, ''), (204, '')):
                with self.subTest(resend=resend, status=status, content=content):
                    instance = self.instance()
                    reply = response(worker.AUTH + '/api/accounts/email-otp/' + ('resend' if resend else 'send'))
                    reply.status_code = status
                    reply.content = content.encode()
                    reply.json = lambda: json.loads(content)
                    instance.session.request = lambda *args, **kwargs: reply
                    self.assertIs(instance.send_email(worker.AUTH + '/email-verification', resend=resend), reply)

    def test_password_submission_uses_final_password_page_referer(self):
        instance = self.instance()
        context = worker.AUTH + '/email-verification?auth_page=login'
        entry = worker.AUTH + '/log-in/password?auth_page=login'
        final = worker.AUTH + '/log-in/password?auth_page=continued'
        calls = []
        def fetch(method, url, **kwargs):
            calls.append((method, url))
            if url.endswith('/oauth/authorize'):
                return response(context, {'page': {'type': 'email_otp_verification'}})
            if url == entry:
                return response(url, location=final)
            if url == final:
                return response(url, {'page': {'type': 'login_password'}})
            self.assertEqual(url, worker.AUTH + '/api/accounts/password/verify')
            self.assertEqual(kwargs['headers']['Referer'], final)
            raise worker.LoginError('password_rejected')
        instance.fetch = fetch
        with self.assertRaisesRegex(worker.LoginError, '^password_rejected$'):
            instance.flow(worker.AUTH + '/oauth/authorize', mailbox_prepared=True)
        self.assertEqual(len(calls), 4)

    def test_direct_password_page_keeps_query_for_submission(self):
        instance = self.instance()
        context = worker.AUTH + '/log-in/password?auth_page=direct'
        def fetch(method, url, **kwargs):
            if method == 'GET':
                return response(context, {'page': {'type': 'login_password'}})
            self.assertEqual(url, worker.AUTH + '/api/accounts/password/verify')
            self.assertEqual(kwargs['headers']['Referer'], context)
            raise worker.LoginError('password_rejected')
        instance.fetch = fetch
        with self.assertRaisesRegex(worker.LoginError, '^password_rejected$'):
            instance.flow(worker.AUTH + '/oauth/authorize', mailbox_prepared=True)

    def test_resend_text_receipt_keeps_input_and_session(self):
        instance = self.instance()
        session, deadline = instance.session, instance.deadline
        calls, notices = [], []
        def request(method, url, **kwargs):
            calls.append((method, url))
            reply = response(url)
            reply.content = b'OK'
            reply.json = lambda: json.loads('OK')
            return reply
        instance.session.request = request
        def decide(view):
            notices.append(view['notice'])
            return {'action': 'resend_email'} if len(notices) == 1 else {'action': 'email_otp', 'code': '123456'}
        self.run_input(instance, decide)
        self.assertEqual(notices, ['required', 'resent'])
        self.assertEqual([url.rsplit('/', 1)[-1] for _, url in calls], ['resend', 'validate'])
        self.assertIs(instance.session, session)
        self.assertEqual(instance.deadline, deadline)

    def test_verification_page_does_not_reject_unrelated_password_elements(self):
        for body in ({}, {'page': {'type': 'email_verification'}}):
            with self.subTest(body=body):
                instance = self.instance()
                context = worker.AUTH + '/email-verification?auth_page=after-mfa'
                calls = []
                def fetch(method, url, **kwargs):
                    calls.append((method, url))
                    if url.endswith('/oauth/authorize'):
                        return response(url, {'page': {'type': 'email_verification'}, 'continue_url': context})
                    self.assertEqual(url, context)
                    reply = response(url, body)
                    reply.text = '<input name="code"><div hidden><input type="password"></div>'
                    return reply
                instance.fetch = fetch
                def publish(raw, **kwargs):
                    event = json.loads(raw)
                    if event.get('event') == 'email_verification':
                        instance.email_commands.queue.put({'challengeId': event['view']['challengeId'], 'action': 'cancel'})
                with patch('builtins.print', side_effect=publish):
                    with self.assertRaisesRegex(worker.LoginError, '^email_verification_cancelled$'):
                        instance.flow(worker.AUTH + '/oauth/authorize', oauth=True, mailbox_prepared=True)
                self.assertEqual(len(calls), 2)

    def test_email_context_rejects_foreign_origins_without_contacting_them(self):
        for target in ('https://example.invalid/email-verification', worker.WEB + '/email-verification'):
            instance = self.instance()
            instance.deadline = worker.time.monotonic() + 5.3
            calls = []
            def fetch(method, url, **kwargs):
                calls.append((method, url))
                return response(url, {'page': {'type': 'email_otp_verification'}, 'continue_url': target})
            instance.fetch = fetch
            with self.assertRaisesRegex(worker.LoginError, '^unexpected_redirect$'):
                instance.flow(worker.AUTH + '/oauth/authorize', oauth=True, mailbox_prepared=True)
            self.assertEqual(len(calls), 1)

    def test_verification_fragment_does_not_invalidate_page_or_referer(self):
        instance = self.instance()
        context = worker.AUTH + '/email-verification?auth_page=fragment-context'
        calls = []
        def fetch(method, url, **kwargs):
            calls.append((method, url))
            if url.endswith('/oauth/authorize'):
                return response(url, {'page': {'type': 'email_verification'}, 'continue_url': context + '#code'})
            if method == 'GET':
                self.assertEqual(url, context)
                return response(url, {'page': {'type': 'email_verification'}})
            self.assertEqual(url, worker.AUTH + '/api/accounts/email-otp/validate')
            self.assertEqual(kwargs['headers']['Referer'], context)
            return response(url, location='http://localhost:1455/auth/callback?state=fixture&code=accepted')
        instance.fetch = fetch
        def publish(raw, **kwargs):
            event = json.loads(raw)
            if event.get('event') == 'email_verification':
                instance.email_commands.queue.put({'challengeId': event['view']['challengeId'], 'action': 'email_otp', 'code': '123456'})
        with patch('builtins.print', side_effect=publish):
            self.assertEqual(instance.flow(worker.AUTH + '/oauth/authorize', oauth=True, state='fixture', mailbox_prepared=True), 'accepted')
        self.assertEqual(len(calls), 3)

    def test_failed_email_page_navigation_never_claims_to_wait(self):
        context = worker.AUTH + '/email-verification?auth_page=after-mfa'
        for scenario in ('login_redirect', 'login_page', 'challenge', 'negative_json'):
            with self.subTest(scenario=scenario):
                instance = self.instance()
                instance.deadline = worker.time.monotonic() + 5.3
                calls, events = [], []
                def fetch(method, url, **kwargs):
                    calls.append((method, url))
                    if url.endswith('/oauth/authorize'):
                        return response(url, {'page': {'type': 'email_otp_verification'}, 'continue_url': context})
                    self.assertEqual(url, context)
                    if scenario == 'login_redirect':
                        return response(url, location=worker.AUTH + '/log-in')
                    reply = response(url, {'error': {'code': 'rejected'}} if scenario == 'negative_json' else {})
                    if scenario == 'login_page':
                        reply.json = lambda: {'page': {'type': 'login_password'}}
                    if scenario == 'challenge':
                        reply.headers['cf-mitigated'] = 'challenge'
                    return reply
                instance.fetch = fetch
                with patch('builtins.print', side_effect=lambda raw, **_: events.append(json.loads(raw))):
                    with self.assertRaisesRegex(worker.LoginError, '^email_(session_expired|send_unconfirmed)$'):
                        instance.flow(worker.AUTH + '/oauth/authorize', oauth=True, mailbox_prepared=True)
                self.assertFalse(any(event.get('event') == 'email_verification' for event in events))
                self.assertEqual(len(calls), 2)

    def test_resend_rate_limit_keeps_original_session_and_input_available(self):
        instance = self.instance()
        session, deadline = instance.session, instance.deadline
        calls, notices = [], []
        def request(method, url, **kwargs):
            calls.append((method, url))
            reply = response(url)
            reply.content = b'{}'
            if url.endswith('/resend'):
                reply.status_code = 429
            return reply
        instance.session.request = request
        def decide(view):
            notices.append(view['notice'])
            return {'action': 'resend_email'} if len(notices) == 1 else {'action': 'email_otp', 'code': '123456'}
        self.run_input(instance, decide)
        self.assertEqual(notices, ['required', 'resend_limited'])
        self.assertEqual([url.rsplit('/', 1)[-1] for _, url in calls], ['resend', 'validate'])
        self.assertIs(instance.session, session)
        self.assertEqual(instance.deadline, deadline)

    def test_password_fallback_then_mfa_email_navigation_is_not_a_login_loop(self):
        instance = self.instance()
        context = worker.AUTH + '/email-verification?auth_page=after-mfa'
        replies = iter([
            response(worker.AUTH + '/oauth/authorize', {'page': {'type': 'email_otp_verification'}}),
            response(worker.AUTH + '/log-in/password', {'page': {'type': 'login_password'}}),
            response(worker.AUTH + '/api/accounts/password/verify', {'page': {'type': 'mfa_challenge', 'payload': {'factor_id': 'fixture'}}}),
            response(worker.AUTH + '/api/accounts/mfa/verify', {'page': {'type': 'email_otp_verification'}, 'continue_url': context}),
            response(context, {'page': {'type': 'email_otp_verification'}}),
            response(worker.AUTH + '/api/accounts/email-otp/validate', location=worker.WEB + '/'),
            response(worker.WEB + '/'),
        ])
        calls = []
        def fetch(method, url, **kwargs):
            calls.append((method, url))
            if url.endswith('/email-otp/validate'):
                self.assertEqual(kwargs['headers']['Referer'], context)
            return next(replies)
        instance.fetch = fetch
        def publish(raw, **kwargs):
            event = json.loads(raw)
            if event.get('event') == 'email_verification' and event['view']['state'] == 'waiting':
                instance.email_commands.queue.put({'challengeId': event['view']['challengeId'], 'action': 'email_otp', 'code': '123456'})
        with patch('builtins.print', side_effect=publish), patch.object(worker.time, 'time', return_value=60):
            self.assertIsNone(instance.flow(worker.AUTH + '/oauth/authorize', mailbox_prepared=True))
        self.assertEqual(len(calls), 7)
        self.assertFalse(any(url.endswith(('/email-otp/send', '/email-otp/resend')) for _, url in calls))

    def test_send_response_without_context_keeps_original_verification_referer(self):
        instance = self.instance()
        context = worker.AUTH + '/email-verification?auth_page=send-context'
        replies = iter([
            response(worker.AUTH + '/oauth/authorize', {'page': {'type': 'email_otp_send'}, 'continue_url': context}),
            response(worker.AUTH + '/api/accounts/email-otp/send', {'page': {'type': 'email_otp_verification'}}),
            response(worker.AUTH + '/api/accounts/email-otp/validate', location='http://localhost:1455/auth/callback?state=fixture&code=accepted'),
        ])
        def fetch(method, url, **kwargs):
            if '/email-otp/' in url:
                self.assertEqual(kwargs['headers']['Referer'], context)
            return next(replies)
        instance.fetch = fetch
        def publish(raw, **kwargs):
            event = json.loads(raw)
            if event.get('event') == 'email_verification' and event['view']['state'] == 'waiting':
                instance.email_commands.queue.put({'challengeId': event['view']['challengeId'], 'action': 'email_otp', 'code': '123456'})
        with patch('builtins.print', side_effect=publish):
            self.assertEqual(instance.flow(worker.AUTH + '/oauth/authorize', oauth=True, state='fixture', mailbox_prepared=True), 'accepted')

    def test_resend_preserves_a_new_explicit_verification_context(self):
        instance = self.instance()
        context = worker.AUTH + '/email-verification?auth_page=resent'
        notices = []
        def fetch(method, url, **kwargs):
            if url.endswith('/resend'):
                return response(url, {'success': True, 'continue_url': context})
            self.assertEqual(url, worker.AUTH + '/api/accounts/email-otp/validate')
            self.assertEqual(kwargs['headers']['Referer'], context)
            return response(url)
        instance.fetch = fetch
        def decide(view):
            notices.append(view['notice'])
            return {'action': 'resend_email'} if len(notices) == 1 else {'action': 'email_otp', 'code': '123456'}
        self.run_input(instance, decide)
        self.assertEqual(notices, ['required', 'resent'])
