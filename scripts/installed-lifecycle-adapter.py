"""Ana Server assertions for the installed lifecycle test."""
from contextlib import closing
import hashlib
import json
from pathlib import Path
import secrets
import shutil
import sqlite3
import tempfile
import uuid

PRODUCT = 'ana-server'
SERVICES = ('ana-server.service',)
ACCOUNT = 'isarmg-ana-server'
DATABASE = 'state/ana-server.sqlite3'
RETAINED_FILES = (DATABASE,)
MEDIA_BYTES = b'abc'
MEDIA_BLAKE3 = '6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85'


def configure(config, root, shared, port):
    config.update(bind=f'127.0.0.1:{port}', development=False)


def api(request, path, method='GET', body=None, csrf=None, bearer=None, extra_headers=None):
    headers = {'Content-Type': 'application/json', **(extra_headers or {})}
    if csrf:
        headers['X-CSRF-Token'] = csrf
    if bearer:
        headers['Authorization'] = 'Bearer ' + bearer
    status, response = request(path, method, None if body is None else json.dumps(body).encode(), headers)
    if status not in (200, 201):
        raise RuntimeError('Unexpected business API status')
    return json.loads(response)


def stage_media(request, token, require):
    manifest = {
        'source_asset_id': 'installed-lifecycle-asset',
        'source_resource_id': 'installed-lifecycle-primary',
        'media_kind': 'photo',
        'role': 'primary',
        'filename': 'lifecycle.jpg',
        'mime_type': 'image/jpeg',
        'source_created_at_ms': 1_700_000_000_000,
        'storage_encoding': 'plain-v1',
        'content_size': len(MEDIA_BYTES),
        'content_blake3': MEDIA_BLAKE3,
        'metadata': None,
        'parts': [{'index': 0, 'size': len(MEDIA_BYTES), 'blake3': MEDIA_BLAKE3}],
    }
    operation = str(uuid.uuid4())
    upload = api(request, '/v1/uploads', 'POST', manifest, bearer=token,
                 extra_headers={'X-Upload-Operation': operation})
    require(upload.get('upload_id') == operation, 'Backup upload operation identity differs')
    status, body = request('/v1/uploads/' + operation + '/parts/0', 'PUT', MEDIA_BYTES,
                           {'Authorization': 'Bearer ' + token, 'Content-Type': 'application/octet-stream'})
    require(status == 204 and body == b'', 'Backup chunk was not accepted')
    return operation


def verify_media_after_restart(request, token, operation, require):
    complete_path = '/v1/uploads/' + operation + '/complete'
    completed = api(request, complete_path, 'POST', {}, bearer=token)
    resource_id = completed.get('resource_id')
    require(isinstance(resource_id, str) and bool(resource_id), 'Backup upload could not resume after restart')
    reread = api(request, complete_path, 'POST', {}, bearer=token)
    require(reread.get('resource_id') == resource_id, 'Backup upload completion is not idempotent')
    status, content = request('/v1/resources/' + resource_id + '/content', 'GET', None,
                              {'Authorization': 'Bearer ' + token})
    require(status == 200 and content == MEDIA_BYTES, 'Restored backup bytes differ')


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
    upload = stage_media(request, token, require)
    # Staging changes the account's pending-byte total. Capture the exact
    # state we are about to restart, not the state before staging.
    overview = api(request, '/api/v1/admin/overview')
    matching = [user for user in overview['users'] if user['id'] == account['id']]
    require(len(matching) == 1, 'Created account missing from administrator overview')
    require(matching[0].get('pending_bytes') == len(MEDIA_BYTES)
            and overview.get('pending_bytes') == len(MEDIA_BYTES),
            'Staged upload missing from pre-restart account state')
    logs = api(request, '/api/v1/admin/logs')
    events = [event for event in logs['logs']
              if event['action'] == 'account.create' and event['entity_id'] == account['id']]
    require(len(events) == 1, 'Account creation audit event missing')
    # Pin the UTC date so a restart across midnight checks the same audit window.
    return {'overview': overview, 'events': events, 'upload': upload, 'device_token': token,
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
    verify_media_after_restart(request, state['device_token'], state['upload'], require)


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
