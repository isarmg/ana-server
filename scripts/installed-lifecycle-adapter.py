"""Ana Server assertions for the installed lifecycle test."""
from contextlib import closing
import hashlib
import json
from pathlib import Path
import secrets
import shutil
import sqlite3
import tempfile

PRODUCT = 'ana-server'
SERVICES = ('ana-server.service',)
ACCOUNT = 'isarmg-ana-server'
DATABASE = 'state/ana-server.sqlite3'
RETAINED_FILES = (DATABASE,)


def configure(config, root, shared, port):
    config.update(bind=f'127.0.0.1:{port}', development=False)


def api(request, path, method='GET', body=None, csrf=None, bearer=None):
    headers = {'Content-Type': 'application/json'}
    if csrf:
        headers['X-CSRF-Token'] = csrf
    if bearer:
        headers['Authorization'] = 'Bearer ' + bearer
    status, response = request(path, method, None if body is None else json.dumps(body).encode(), headers)
    if status not in (200, 201):
        raise RuntimeError('Unexpected business API status')
    return json.loads(response)


def exercise(request, session, sensitive, require):
    password = secrets.token_urlsafe(24)
    sensitive.append(password)
    account = api(request, '/api/v1/admin/users', 'POST', {
        'username': 'lifecycle.user@example.test', 'display_name': 'Installed lifecycle account',
        'password': password,
    }, session['csrf_token'])
    require(account['username'] == 'lifecycle.user@example.test', 'Account creation differs')
    login = api(request, '/v1/auth/login', 'POST', {
        'username': account['username'], 'password': password,
        'device_name': 'Lifecycle phone', 'platform': 'test',
    })
    require(login['account_id'] == account['id'], 'Device login account differs')
    token = login['bearer_token']
    require(isinstance(token, str) and bool(token), 'Device token is missing')
    sensitive.append(token)
    api(request, '/v1/devices', bearer=token)
    overview = api(request, '/api/v1/admin/overview')
    require(any(user['id'] == account['id'] for user in overview['users']),
            'Created account missing from administrator overview')
    logs = api(request, '/api/v1/admin/logs')
    events = [event for event in logs['logs']
              if event['action'] == 'account.create' and event['entity_id'] == account['id']]
    require(len(events) == 1, 'Account creation audit event missing')
    # Pin the UTC date so a restart across midnight checks the same audit window.
    return {'overview': overview, 'events': events,
            'logs_path': '/api/v1/admin/logs?date=' + logs['date']}


def persisted(request, session, state, require):
    current = api(request, '/api/v1/auth/session')
    require(current['authenticated'] is True and current['user_id'] == session['user_id'],
            'Administrator session did not survive restart')
    require(api(request, '/api/v1/admin/overview') == state['overview'],
            'Account state did not survive restart')
    logs = api(request, state['logs_path'])
    require(all(event in logs['logs'] for event in state['events']),
            'Account creation audit event did not survive restart')


def verify_shutdown(root, require, expected_stops=2):
    log = root / 'logs' / f'{PRODUCT}.jsonl'
    with log.open() as stream:
        stopped = sum(json.loads(line).get('event') == 'common.runtime.stopped' for line in stream)
    require(stopped == expected_stops, 'Every restart and stop must complete graceful shutdown')


def verify_reset_audit(root, require):
    database = root / DATABASE
    actions = ('administrator.password_changed', 'administrator.sessions_revoked')
    # Writers are stopped. Keep any SQLite side effects in a private copy of the fixture.
    with tempfile.TemporaryDirectory(prefix=f'{PRODUCT}-reset-audit-') as directory:
        snapshot = Path(directory) / database.name
        shutil.copyfile(database, snapshot)
        wal = database.with_suffix(database.suffix + '-wal')
        if wal.exists():
            shutil.copyfile(wal, snapshot.with_name(wal.name))
        with closing(sqlite3.connect(snapshot.as_uri() + '?mode=ro', uri=True)) as connection:
            events = connection.execute(
                'SELECT action, outcome, subject_digest, actor_administrator_id, request_id '
                'FROM _common_security_audit_events WHERE action IN (?, ?) ORDER BY action LIMIT 3',
                actions,
            ).fetchall()
    subject = hashlib.sha256(b'admin@example.test').digest()
    require(events == [(action, 'success', subject, None, None) for action in actions],
            'Offline reset did not record both administrator audit events')
