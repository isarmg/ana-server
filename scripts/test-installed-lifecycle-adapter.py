#!/usr/bin/env python3
"""Adapter contract regressions, not substitutes for the real installed CI gate."""
import importlib.util
import json
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location('adapter', Path(__file__).with_name('installed-lifecycle-adapter.py'))
adapter = importlib.util.module_from_spec(spec)
spec.loader.exec_module(adapter)


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


class AdapterContract(unittest.TestCase):
    def test_business_and_persisted_session_contract(self):
        account = {'id': 'id-1', 'username': 'lifecycle.user@example.test'}
        overview = {'users': [dict(account, pending_bytes=0)], 'pending_bytes': 0}
        password = None
        operation = None
        final_asset = b'abc'
        event = {'sequence': 1, 'action': 'account.create', 'entity_id': 'id-1', 'occurred_at': '2026-10-14T00:00:00Z'}
        logs = {'date': '2026-10-14', 'logs': [event]}
        session = {'csrf_token': 'csrf', 'authenticated': True, 'user_id': 'admin-id'}
        calls = []

        def request(path, method, body, headers):
            calls.append((path, method))
            nonlocal password, operation
            if path == '/api/v1/admin/users':
                self.assertEqual(method, 'POST')
                fields = json.loads(body)
                self.assertEqual(fields['username'], account['username'])
                password = fields['password']
                self.assertGreaterEqual(len(password), 12)
                self.assertEqual(headers['X-CSRF-Token'], session['csrf_token'])
                result = account
            elif path == '/v1/auth/login':
                self.assertEqual(method, 'POST')
                self.assertEqual(json.loads(body)['password'], password)
                result = {'account_id': account['id'], 'bearer_token': 'device-token'}
            elif path == '/v1/devices':
                self.assertEqual(headers['Authorization'], 'Bearer device-token')
                result = []
            elif path == '/v1/uploads':
                self.assertEqual(method, 'POST')
                self.assertEqual(headers['Authorization'], 'Bearer device-token')
                operation = headers['X-Upload-Operation']
                # Creating an upload reserves its bytes before any chunk is sent.
                overview['pending_bytes'] = len(adapter.MEDIA_BYTES)
                overview['users'][0]['pending_bytes'] = len(adapter.MEDIA_BYTES)
                self.assertEqual(json.loads(body)['content_blake3'], adapter.MEDIA_BLAKE3)
                result = {'upload_id': operation}
            elif path == f'/v1/uploads/{operation}/parts/0':
                self.assertEqual((method, body), ('PUT', b'abc'))
                self.assertEqual(headers['Content-Type'], 'application/octet-stream')
                return 204, b''
            elif path == f'/v1/uploads/{operation}/complete':
                self.assertEqual(method, 'POST')
                self.assertEqual(headers['Authorization'], 'Bearer device-token')
                result = {'resource_id': 'resource-1'}
            elif path == '/v1/resources/resource-1/content':
                self.assertEqual(headers['Authorization'], 'Bearer device-token')
                return 200, final_asset
            elif path == '/api/v1/auth/session':
                result = session
            elif path == '/api/v1/admin/overview':
                result = overview
            else:
                self.assertTrue(path.startswith('/api/v1/admin/logs'))
                result = logs
            return (201 if method == 'POST' else 200), json.dumps(result).encode()

        sensitive = []
        state = adapter.exercise(request, session, sensitive, require)
        adapter.persisted(request, session, state, require)
        self.assertEqual(state['overview']['pending_bytes'], len(adapter.MEDIA_BYTES))
        before_restart = [path for path, _ in calls[:calls.index(('/api/v1/auth/session', 'GET'))]]
        self.assertLess(before_restart.index('/v1/uploads'), before_restart.index('/api/v1/admin/overview'))
        self.assertEqual(sensitive, [password, 'device-token'])
        self.assertIn(('/api/v1/admin/logs?date=2026-10-14', 'GET'), calls)
        self.assertEqual(calls.count((f'/v1/uploads/{operation}/complete', 'POST')), 2)
        final_asset = b'bad'
        with self.assertRaisesRegex(RuntimeError, 'backup bytes differ'):
            adapter.persisted(request, session, state, require)
        final_asset = b'abc'
        session['authenticated'] = False
        with self.assertRaisesRegex(RuntimeError, 'session did not survive'):
            adapter.persisted(request, session, state, require)
        session['authenticated'] = True
        overview['users'] = []
        with self.assertRaisesRegex(RuntimeError, 'Account state did not survive'):
            adapter.persisted(request, session, state, require)
        overview['users'] = [dict(account, pending_bytes=len(adapter.MEDIA_BYTES))]
        logs['logs'] = []
        with self.assertRaisesRegex(RuntimeError, 'audit event did not survive'):
            adapter.persisted(request, session, state, require)


if __name__ == '__main__':
    unittest.main()
