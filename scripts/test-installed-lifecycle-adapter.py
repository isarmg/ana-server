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
        overview = {'users': [account]}
        password = None
        event = {'sequence': 1, 'action': 'account.create', 'entity_id': 'id-1', 'occurred_at': '2026-10-14T00:00:00Z'}
        logs = {'date': '2026-10-14', 'logs': [event]}
        session = {'csrf_token': 'csrf', 'authenticated': True, 'user_id': 'admin-id'}
        calls = []

        def request(path, method, body, headers):
            calls.append((path, method))
            nonlocal password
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
        self.assertEqual(sensitive, [password, 'device-token'])
        self.assertIn(('/api/v1/admin/logs?date=2026-10-14', 'GET'), calls)
        session['authenticated'] = False
        with self.assertRaisesRegex(RuntimeError, 'session did not survive'):
            adapter.persisted(request, session, state, require)
        session['authenticated'] = True
        overview['users'] = []
        with self.assertRaisesRegex(RuntimeError, 'Account state did not survive'):
            adapter.persisted(request, session, state, require)
        overview['users'] = [account]
        logs['logs'] = []
        with self.assertRaisesRegex(RuntimeError, 'audit event did not survive'):
            adapter.persisted(request, session, state, require)


if __name__ == '__main__':
    unittest.main()
