"""Ana Server assertions for the installed lifecycle test."""
import json
import secrets

PRODUCT = 'ana-server'
SERVICES = ('ana-server.service',)
ACCOUNT = 'isarmg-ana-server'
RETAINED_FILES = ('state/ana-server.sqlite3',)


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
        'username': 'lifecycle-user', 'display_name': 'Installed lifecycle account',
        'password': password,
    }, session['csrf_token'])
    require(account['username'] == 'lifecycle-user', 'Account creation differs')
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


def verify_shutdown(root, require):
    log = root / 'logs' / f'{PRODUCT}.jsonl'
    with log.open() as stream:
        stopped = sum(json.loads(line).get('event') == 'common.runtime.stopped' for line in stream)
    require(stopped == 2, 'Restart and stop must each complete graceful shutdown')
