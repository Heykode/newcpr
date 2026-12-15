"""Offline team protocols: no upstream traffic or real account material."""
import types
import unittest
from pathlib import Path
from urllib.parse import parse_qs, urlparse
from relogin_worker_test import worker

exec((Path(__file__).resolve().parents[1] / 'src/credential/team_worker.py').read_text(), worker.__dict__)

class Response:
    status_code = 200
    def __init__(self, value): self.value = value
    def json(self): return self.value

class Fixture:
    def __init__(self, operation, members=None, invitations=None):
        self.request = {'email': 'mother@example.invalid', 'team': {
            'operation': operation, 'workspaceId': 'team-id', 'email': 'child@example.invalid',
            'seatType': 'default', 'memberId': 'member-id'}}
        self.members = members or []
        self.invitations = invitations or []
        self.calls = []
        self.effect_started = False
        self.web_token, self.did, self.sid = 'fixture-web', 'fixture-device', 'fixture-session'
        self.stage = ''
        self.override = None
    def establish_web(self, **kwargs): pass
    def web_snapshot(self): return None
    def memberships(self): return [{'id': 'team-id', 'plan_type': 'business', 'name': 'Real team name'}]
    def body(self, response): return response.json()
    def fetch(self, method, url, **kwargs):
        self.calls.append((method, url, kwargs))
        if self.override:
            value = self.override(method, url, kwargs)
            if value is not None: return value
        if method != 'GET': return Response({'success': True})
        path = urlparse(url).path
        if path.endswith('/users'): return Response({'items': self.members, 'total': len(self.members)})
        if path.endswith('/invites'): return Response({'items': self.invitations, 'total': len(self.invitations)})
        if path.endswith('/subscriptions'): return Response({'seat_capacity': [{'type': 'default', 'paid': 4, 'held': 1, 'available': 2}], 'assigned': {'default': 1}})
        raise AssertionError(path)

def member(email='child@example.invalid', role='standard-user'):
    return {'id': 'member-id', 'email': email, 'name': 'Child', 'role': role, 'seat_type': 'default'}

class TeamTests(unittest.TestCase):
    def test_login_preparation_does_not_call_team_or_mutation_routes(self):
        f = Fixture('prepare_login')
        established = []
        f.establish_web = lambda **kw: established.append(kw)
        self.assertEqual(worker.run_team(f), {'ok': True, 'web_session': None})
        self.assertEqual(established, [{'allow_login': True}])
        self.assertEqual(f.calls, [])
        self.assertFalse(f.effect_started)

    def recovery_fixture(self, operation='recovery_snapshot'):
        f = Fixture(operation, [dict(member(), seat_type='prolite')])
        f.request['team']['mutation'] = ['00000000-0000-4000-8000-000000000001',
                                         '00000000-0000-4000-8000-000000000002']
        def reply(method, url, kw):
            if 'active_vacancy_hold' in url:
                return Response({'items': []})
            if '/subscriptions?' in url:
                return Response({'seat_capacity': [dict(type=k, paid=3, held=0, available=2)
                                                   for k in ('default', 'prolite')]})
        f.override = reply
        return f

    def test_recovery_snapshot_never_uses_legacy_capacity_fallback(self):
        f = self.recovery_fixture()
        self.assertIsNone(worker.run_team(f)['snapshot']['seatsError'])
        valid_reply = f.override
        f.override = lambda method, url, kw: Response({}) if '/subscriptions?' in url else valid_reply(method, url, kw)
        with self.assertRaisesRegex(worker.LoginError, '^team_capacity_unknown$'):
            worker.run_team(f)
        self.assertFalse(any('seat_type_counts' in url for _, url, _ in f.calls))
        self.assertFalse(f.effect_started)

    def test_switch_preserves_mutation_ids_and_never_purchases_seats(self):
        f = self.recovery_fixture('switch_seat')
        worker.run_team(f)
        writes = [c for c in f.calls if c[0] != 'GET']
        self.assertEqual(len(writes), 1)
        method, url, kw = writes[0]
        self.assertEqual(method, 'POST')
        self.assertTrue(url.endswith('/users/member-id/seat/update'))
        self.assertEqual(kw['json'], {'operation': 'switch', 'seat_type': 'default',
                         'flow_id': f.request['team']['mutation'][0],
                         'mutation_attempt_id': f.request['team']['mutation'][1]})
        worker.run_team(f)
        self.assertEqual([c[2]['json'] for c in f.calls if c[0] == 'POST'], [kw['json'], kw['json']])

    def test_switch_blocks_exhausted_capacity_and_invalid_mutation(self):
        for bad in ('capacity', 'missing', 'invalid', 'owner', 'inactive', 'wrong-id'):
            with self.subTest(bad=bad):
                f = self.recovery_fixture('switch_seat')
                if bad == 'capacity':
                    f.override = lambda method, url, kw: Response({'seat_capacity': [dict(type=k, paid=3, held=0, available=0) for k in ('default', 'prolite')]}) if '/subscriptions?' in url else None
                elif bad == 'missing': f.request['team'].pop('mutation')
                elif bad == 'invalid': f.request['team']['mutation'] = ['not-uuid', 'not-uuid']
                elif bad == 'owner': f.members[0]['role'] = 'account-owner'
                elif bad == 'inactive': f.members[0]['deactivated_time'] = '2026-01-01T00:00:00Z'
                else: f.request['team']['memberId'] = 'different'
                with self.assertRaises(worker.LoginError): worker.run_team(f)
                self.assertFalse(f.effect_started)
                self.assertTrue(all(c[0] == 'GET' for c in f.calls))

    def test_automatic_remove_requires_default_but_manual_remove_preserves_choice(self):
        for operation in ('recovery_remove', 'recovery_leave'):
            f = self.recovery_fixture(operation)
            if operation.endswith('leave'): f.request['email'] = 'child@example.invalid'
            with self.assertRaisesRegex(worker.LoginError, '^team_protected_member$'):
                worker.run_team(f)
            self.assertFalse(f.effect_started)
            f.members[0]['seat_type'] = 'default'
            worker.run_team(f)
            self.assertEqual(sum(c[0] == 'DELETE' for c in f.calls), 1)
            f.request['team']['operation'] = operation.removeprefix('recovery_')
            f.members[0]['seat_type'] = 'prolite'
            worker.run_team(f)
            self.assertEqual(sum(c[0] == 'DELETE' for c in f.calls), 2)

    def test_seat_review_requires_valid_deactivation_and_subscription_capacity(self):
        counters = [{'type': k, 'paid': 3, 'held': 1, 'available': 2}
                    for k in ('default', 'prolite')]
        hold = dict(member(), reclaimable_seat_type='prolite', deactivated_time='2026-01-01T00:00:00Z')
        f = Fixture('scan_seats')
        def reply(method, url, kw):
            if 'active_vacancy_hold' in url:
                return Response({'items': [hold]})
            if '/subscriptions?' in url:
                return Response({'seat_capacity': counters})
        f.override = reply
        self.assertIsNone(worker.run_team(f)['snapshot']['seatsError'])
        for bad_date in ('invalid', '2026-01-01T00:00:00', False):
            with self.subTest(bad_date=bad_date):
                hold['deactivated_time'] = bad_date
                with self.assertRaisesRegex(worker.LoginError, '^team_response_invalid$'):
                    worker.run_team(f)
        hold['deactivated_time'] = '2026-01-01T00:00:00Z'
        complete = list(counters)
        for partial in ([complete[0]], [*complete, complete[1]],
                        [complete[0], dict(complete[1], held=None)]):
            with self.subTest(partial=partial):
                counters = partial
                snapshot = worker.run_team(f)['snapshot']
                self.assertTrue(snapshot['seatsError'])
                self.assertEqual(snapshot['heldMembers'][0]['id'], 'member-id')
        f.request['team']['operation'] = 'snapshot'
        self.assertIsNone(worker.run_team(f)['snapshot']['seatsError'])
        f.request['team']['operation'] = 'scan_seats'
        counters = [dict(complete[1], available=None, held=0)]
        self.assertIsNone(worker.run_team(f)['snapshot']['seatsError'])
        self.assertTrue(all(method == 'GET' for method, _, _ in f.calls))

    def test_seat_scan_is_explicit_and_separate_from_members(self):
        f = Fixture("scan_seats", [member()])
        hold = dict(member("former@example.invalid"), id="former", reclaimable_seat_type="prolite",
                    deactivated_time="2026-01-01T00:00:00Z")
        f.override = lambda method, url, kw: Response({"items": [hold], "total": 1}) if "active_vacancy_hold" in url else None
        data = worker.run_team(f)["snapshot"]
        self.assertEqual([m["id"] for m in data["heldMembers"]], ["former"])
        self.assertEqual(data["heldMembers"][0]["deactivatedAt"], "2026-01-01T00:00:00+00:00")
        self.assertEqual([m["id"] for m in data["members"]], ["member-id"])
        self.assertTrue(all(call[0] == "GET" for call in f.calls))
        hold["deactivated_time"] = None
        with self.assertRaises(worker.LoginError):
            worker.run_team(f)
        regular = Fixture("snapshot", [member()])
        self.assertIsNone(worker.run_team(regular)["snapshot"]["heldMembers"])
        self.assertFalse(any("active_vacancy_hold" in call[1] for call in regular.calls))

    def test_dates_are_scoped_and_never_guess_local_time(self):
        f = Fixture('snapshot', [dict(member(), created_time='2026-02-01T10:00:00+08:00')])
        target = dict(f.memberships()[0], entitlement={'expires_at': '2026-03-01T00:00:00Z'})
        f.memberships = lambda: [target, {'id': 'other', 'entitlement': {'expires_at': '2026-04-01T00:00:00Z'}}]
        data = worker.run_team(f)['snapshot']
        self.assertEqual(data['expiresAt'], '2026-03-01T00:00:00+00:00')
        self.assertEqual(data['members'][0]['joinedAt'], '2026-02-01T02:00:00+00:00')
        self.assertIsNone(worker.team_timestamp('2026-12-01T10:00:00'))
        self.assertIsNone(worker.team_timestamp('not-a-date'))
        duplicate = dict(target, entitlement={'expires_at': '2026-04-01T00:00:00Z'})
        self.assertIsNone(worker.team_expiry([target, duplicate], 'team-id'))

    def test_snapshot_uses_real_name_and_preserves_seat_unknown(self):
        f = Fixture('snapshot', [member()])
        data = worker.run_team(f)['snapshot']
        self.assertEqual(data['name'], 'Real team name')
        self.assertEqual(data['seats'][0]['available'], 2)
        self.assertIsNone(worker.team_seats({'seat_capacity': [{'type': 'default'}]})[0]['paid'])
        self.assertEqual(data['members'][0]['email'], 'child@example.invalid')

    def test_snapshot_capacity_failure_does_not_erase_members(self):
        f = Fixture('snapshot', [member()])
        f.override = lambda method, url, kw: Response({}) if '/subscriptions?' in url else None
        result = worker.run_team(f)['snapshot']
        self.assertEqual(len(result['members']), 1)
        self.assertEqual(result['seats'][0]['used'], 1)
        self.assertIsNone(result['seats'][0]['paid'])
        self.assertIsNone(result['seats'][0]['available'])
        self.assertTrue(result['seatsError'])

    def test_subscription_temporarily_unavailable_keeps_the_member_breakdown(self):
        f = Fixture('snapshot', [member()])
        def reply(method, url, kw):
            if '/subscriptions?' in url: raise worker.LoginError('team_transport')
        f.override = reply
        result = worker.run_team(f)['snapshot']
        self.assertEqual(len(result['members']), 1)
        self.assertEqual(result['seats'][0]['used'], 1)
        self.assertIsNone(result['seats'][0]['available'])

    def test_legacy_seats_include_pending_but_not_requests_or_admins(self):
        f = Fixture('snapshot', [member(), dict(member('owner@example.invalid', 'owner'), id='owner')],
                    [{'id': 'i', 'seat_type': 'standard'}, {'id': 'r', 'seat_type': 'default'}])
        def reply(method, url, kw):
            if '/subscriptions?' in url: return Response({})
            if '/users?' in url:
                return Response({'items': f.members, 'seat_limits': {'standard': {'total_seats': 5}}})
            if 'include_pending=false' in url: return Response({'items': [f.invitations[1]]})
        f.override = reply
        data = worker.run_team(f)['snapshot']
        self.assertEqual(data['seats'][0]['used'], 2)
        self.assertEqual(data['seats'][0]['available'], 3)
        self.assertFalse(any('seat_type_counts' in c[1] for c in f.calls))

    def test_seat_counts_never_invent_capacity_or_double_count(self):
        f = Fixture('snapshot', [dict(member(), seat_type='')])
        def reply(method, url, kw):
            if '/subscriptions?' in url: return Response({'seat_capacity': []})
            if '/seat_type_counts' in url: return Response({'seat_type_counts': {'default': 3, 'prolite': 1}})
        f.override = reply
        seats = worker.run_team(f)['snapshot']['seats']
        self.assertEqual({s['seatType']: s['used'] for s in seats}, {'default': 3, 'prolite': 1})
        self.assertTrue(all(s['paid'] is None and s['available'] is None for s in seats))

    def test_restricted_member_list_preserves_counts_without_adding_invites_twice(self):
        f = Fixture('snapshot', invitations=[{'id': 'i', 'seat_type': 'default'}])
        def reply(method, url, kw):
            if '/subscriptions?' in url or '/users?' in url: raise worker.LoginError('upstream_rejected')
            if 'include_pending=false' in url: return Response({'items': []})
            if '/seat_type_counts' in url: return Response({'seat_type_counts': {'default': 3}})
        f.override = reply
        data = worker.run_team(f)['snapshot']
        self.assertTrue(data['membersUnavailable'])
        self.assertEqual(data['seats'][0]['used'], 3)
        self.assertIsNone(data['seats'][0]['available'])

    def test_partial_subscription_and_rate_limit_do_not_create_fake_counts(self):
        f = Fixture('snapshot', [member()])
        f.override = lambda method, url, kw: Response({'assigned': {'prolite': 2}}) if '/subscriptions?' in url else None
        seats = worker.run_team(f)['snapshot']['seats']
        self.assertEqual({s['seatType']: s['used'] for s in seats}, {'default': 1, 'prolite': 2})
        def limited(method, url, kw):
            if '/subscriptions?' in url: raise worker.LoginError('rate_limited')
        f.override = limited
        with self.assertRaisesRegex(worker.LoginError, 'rate_limited'): worker.run_team(f)

    def test_fuzzy_email_is_not_membership(self):
        f = Fixture('inspect', [member('other-child@example.invalid')])
        self.assertIsNone(worker.run_team(f)['member'])

    def test_invite_skips_existing_and_pending(self):
        for members, invites in [([member()], []), ([], [{'id': 'invite-id', 'email_address': 'child@example.invalid'}])]:
            f = Fixture('invite', members, invites)
            worker.run_team(f)
            self.assertTrue(all(method == 'GET' for method, _, _ in f.calls))

    def test_invite_body_role_and_no_resend(self):
        f = Fixture('invite')
        worker.run_team(f)
        sent = next(kw['json'] for method, _, kw in f.calls if method == 'POST')
        self.assertEqual(sent['role'], 'standard-user')
        self.assertEqual(sent['email_addresses'], ['child@example.invalid'])
        self.assertFalse(sent['resend_emails'])

    def test_approval_requires_exact_request_id(self):
        f = Fixture('approve', invitations=[{'id': 'request-id', 'email_address': 'child@example.invalid'}])
        worker.run_team(f)
        method, url, kw = next(c for c in f.calls if c[0] == 'PATCH')
        self.assertTrue(url.endswith('/invites/request-id'))
        self.assertTrue(kw['json']['accept_request'])
        f = Fixture('approve', invitations=[{'id': 'wrong-id', 'email_address': 'other@example.invalid'}])
        with self.assertRaises(worker.LoginError): worker.run_team(f)
        self.assertFalse(f.effect_started)

    def test_protected_roles_and_mother_are_never_removed(self):
        for row in [member(role='owner'), member(role='account-owner'), member(role=''), member('mother@example.invalid')]:
            f = Fixture('remove', [row])
            f.request['team']['email'] = row['email']
            with self.assertRaises(worker.LoginError): worker.run_team(f)
            self.assertFalse(f.effect_started)
            self.assertFalse(any(c[0] == 'DELETE' for c in f.calls))

    def test_stale_member_id_is_not_removed(self):
        f = Fixture('remove', [member()]); f.request['team']['memberId'] = 'stale-id'
        with self.assertRaises(worker.LoginError): worker.run_team(f)
        self.assertFalse(f.effect_started)

    def test_leave_uses_child_identity(self):
        f = Fixture('leave', [member()])
        with self.assertRaises(worker.LoginError): worker.run_team(f)
        f.request['email'] = 'child@example.invalid'
        worker.run_team(f)
        self.assertEqual(sum(c[0] == 'DELETE' for c in f.calls), 1)
        sent = next(c[2]['headers'] for c in f.calls if c[0] == 'DELETE')
        self.assertEqual(sent['x-openai-target-route'], '/backend-api/accounts/{account_id}/users/{user_id}')

    def test_mutation_failure_is_ambiguous_not_success(self):
        f = Fixture('invite')
        f.override = lambda method, url, kw: Response({'success': False}) if method == 'POST' else None
        with self.assertRaises(worker.LoginError): worker.run_team(f)
        self.assertTrue(f.effect_started)

    def test_identifiers_cannot_change_path_or_origin(self):
        for value in ['../users', 'https://example.invalid', 'team?id=x', 'a/b', '']:
            f = Fixture('invite'); f.request['team']['workspaceId'] = value
            with self.assertRaises(worker.LoginError): worker.run_team(f)
            self.assertEqual(f.calls, [])

    def test_all_pages_are_checked_and_duplicate_page_rejected(self):
        f = Fixture('inspect')
        def pages(method, url, kwargs):
            if '/users?' not in url: return None
            offset = int(parse_qs(urlparse(url).query)['offset'][0])
            if offset == 0:
                return Response({'items': [{'id': f'other-{i}', 'email': f'other-{i}@example.invalid'} for i in range(25)], 'total': 26})
            return Response({'items': [member()], 'total': 26})
        f.override = pages
        self.assertEqual(worker.run_team(f)['member']['id'], 'member-id')
        f = Fixture('inspect')
        f.override = lambda method, url, kw: Response({'items': [member()], 'total': 100}) if '/users?' in url else None
        with self.assertRaises(worker.LoginError): worker.run_team(f)

    def test_empty_page_with_remaining_total_is_not_membership_absence(self):
        f = Fixture('remove')
        f.override = lambda method, url, kw: Response({'items': [], 'total': 2}) if '/users?' in url else None
        with self.assertRaises(worker.LoginError): worker.run_team(f)
        self.assertFalse(f.effect_started)

    def test_short_pages_advance_by_received_members_without_skipping(self):
        f = Fixture('inspect')
        offsets = []
        def pages(method, url, kwargs):
            if '/users?' not in url: return None
            offset = int(parse_qs(urlparse(url).query)['offset'][0])
            offsets.append(offset)
            page = [dict(member('other@example.invalid'), id='other-id')] if offset == 0 else [member()] if offset == 1 else []
            return Response({'items': page, 'total': 2})
        f.override = pages
        self.assertEqual(worker.run_team(f)['member']['id'], 'member-id')
        self.assertEqual(offsets, [0, 1])

    def test_contradictory_total_is_not_a_complete_member_list(self):
        f = Fixture('remove', [member()])
        f.override = lambda method, url, kw: Response({'items': [member()], 'total': 0}) if '/users?' in url else None
        with self.assertRaises(worker.LoginError): worker.run_team(f)
        self.assertFalse(f.effect_started)

    def test_missing_member_collection_is_not_empty(self):
        f = Fixture('remove')
        f.override = lambda method, url, kw: Response({}) if '/users?' in url else None
        with self.assertRaises(worker.LoginError): worker.run_team(f)
        self.assertFalse(f.effect_started)

    def test_workspace_headers_remain_explicit(self):
        f = Fixture('inspect', [member()]); worker.run_team(f)
        for _, url, kw in f.calls:
            self.assertTrue(url.startswith(worker.WEB + '/backend-api/'))
            self.assertEqual(kw['headers']['chatgpt-account-id'], 'team-id')
            self.assertEqual(kw['headers']['oai-device-id'], f.did)

    def test_unknown_personal_source_cannot_merge(self):
        f = Fixture('merge_personal')
        f.request['team']['sourceWorkspaceId'] = 'unconfirmed-source'
        with self.assertRaises(worker.LoginError): worker.run_team(f)
        self.assertFalse(f.effect_started)

class TeamReconciliationTests(unittest.TestCase):
    def test_snapshot_does_not_filter_invites_by_mother_email(self):
        f = Fixture('snapshot')
        worker.run_team(f)
        invite_urls = [url for method, url, _ in f.calls if '/invites?' in url]
        self.assertTrue(invite_urls)
        self.assertTrue(all(parse_qs(urlparse(url).query).get('query', [''])[0] == '' for url in invite_urls))

    def test_request_and_pending_invitation_are_distinct(self):
        f = Fixture('inspect')
        def response(method, url, kwargs):
            if '/invites?' in url:
                request_only = parse_qs(urlparse(url).query)['include_pending'] == ['false']
                return Response({'items': [] if request_only else [{'id': 'invite', 'email_address': 'child@example.invalid'}]})
        f.override = response
        result = worker.run_team(f)
        self.assertTrue(result['invited'])
        self.assertFalse(result['requested'])

    def test_uncertain_transfer_only_reads_memberships(self):
        f = Fixture('verify_merge_personal')
        f.request['team']['sourceWorkspaceId'] = 'personal-id'
        worker.run_team(f)
        self.assertFalse(f.effect_started)
        self.assertFalse(f.calls)
        f.memberships = lambda: [{'id': 'team-id', 'plan_type': 'business'}, {'id': 'personal-id', 'plan_type': 'free'}]
        with self.assertRaises(worker.LoginError): worker.run_team(f)
        self.assertFalse(f.effect_started)

    def test_transfer_requires_unique_source_and_accessible_team_afterwards(self):
        team = {'id': 'team-id', 'plan_type': 'business'}
        personal = {'id': 'personal-id', 'plan_type': 'free'}
        for before, after, expected_posts in [
                ([team, personal, dict(personal, id='other')], [team], 0),
                ([dict(team, plan_type='plus'), personal], [team], 0),
                ([team, personal], [dict(team, can_access=False)], 1),
                ([team, personal], [team, dict(personal, can_access=False)], 1),
                ([team, personal], [], 1)]:
            with self.subTest(before=before, after=after):
                f = Fixture('merge_personal')
                f.request['team']['sourceWorkspaceId'] = 'personal-id'
                f.memberships = lambda: after if f.effect_started else before
                with self.assertRaises(worker.LoginError): worker.run_team(f)
                self.assertEqual(len(f.calls), expected_posts)
        f = Fixture('merge_personal')
        f.request['team']['sourceWorkspaceId'] = 'personal-id'
        f.memberships = lambda: [team] if f.effect_started else [team, personal]
        self.assertTrue(worker.run_team(f)['ok'])
        self.assertEqual(len(f.calls), 1)

    def test_no_migration_credit_for_inaccessible_source_or_personal_destination(self):
        for directory in [[{'id': 'team-id', 'plan_type': 'free'}],
                          [{'id': 'team-id', 'plan_type': 'business'},
                           {'id': 'personal-id', 'plan_type': 'free', 'is_deactivated': True}]]:
            f = Fixture('verify_merge_personal')
            f.request['team']['sourceWorkspaceId'] = 'personal-id'
            f.memberships = lambda: directory
            with self.assertRaises(worker.LoginError): worker.run_team(f)
            self.assertFalse(f.calls)

if __name__ == '__main__': unittest.main()
