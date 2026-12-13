#!/usr/bin/env python3
"""Exercise the exact release archive on a disposable GitHub-hosted Linux VM.

No fixture switches, rebuilding, production hosts or persistent credentials.
Failed installation files are left for VM disposal rather than guessing cleanup authority.
"""
import argparse
import importlib.util
import hashlib
import grp
import http.client
import http.cookiejar
import http.server
import json
import os
from pathlib import Path
import pwd
import re
import secrets
import shutil
import socket
import ssl
import stat
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import urllib.error
import urllib.request

PRODUCT = None
SERVICES = ()
ACCOUNT = None
SECRETS = []
STAGE = 'preflight'
FIXTURE_IDENTITY = None


def diagnostic(event, **fields):
    destination = os.environ.get('LIFECYCLE_DIAGNOSTICS')
    if not destination:
        return
    directory = Path(destination)
    directory.mkdir(mode=0o755, parents=True, exist_ok=True)
    text = json.dumps({'event': event, 'stage': STAGE, **fields})
    for secret in SECRETS:
        if secret:
            text = text.replace(secret, '[REDACTED]')
    # Defense in depth for structured diagnostic fields and HTTP headers.
    text = re.sub(r'(?i)(bearer\s+)[a-z0-9._~+/-]+', r'\1[REDACTED]', text)
    with (directory / 'lifecycle.jsonl').open('a') as output:
        output.write(text[:262144] + '\n')


def phase(name):
    global STAGE
    STAGE = name
    diagnostic('phase')



def verify_install_parent(parent):
    """Match the real installer's root-controlled ancestor requirement."""
    for path in (parent, *parent.parents):
        info = path.lstat()
        diagnostic('installation_parent', path=str(path), uid=info.st_uid,
                   mode=oct(stat.S_IMODE(info.st_mode)))
        require(stat.S_ISDIR(info.st_mode) and info.st_uid == 0
                and not info.st_mode & 0o022,
                f'Installation parent must be a root-controlled directory: {path}')


def verify_config_permissions(root, service_gid):
    # The administrator owns configuration; the service's primary group receives read access.
    paths = [('config', stat.S_ISDIR, 0o750), ('config/config.json', stat.S_ISREG, 0o640)]
    for relative, kind, mode in paths:
        info = (root / relative).lstat()
        require(kind(info.st_mode) and info.st_uid == 0
                and info.st_gid == service_gid and stat.S_IMODE(info.st_mode) == mode,
                'Installed read-only configuration permissions differ')


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def require_auth_rejected(request, path, code, method='GET', body=None, headers=None):
    try:
        request(path, method, body, headers)
    except urllib.error.HTTPError as error:
        with error:
            require(error.code == 401, 'Unexpected administrator authentication status after reset')
            response = json.loads(error.read(16 * 1024))
        require(response.get('code') == code, 'Unexpected administrator authentication error after reset')
    else:
        raise RuntimeError('Old administrator authentication was accepted after reset')


def run(*command, input=None, expected_exit=0):
    # Capture all output: installation/authentication output can contain secrets.
    result = subprocess.run(command, input=input, stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE, timeout=180, check=False)
    if result.returncode != expected_exit:
        diagnostic('command_failed', command=list(command), exit_code=result.returncode,
                   stdout=result.stdout.decode(errors='replace'), stderr=result.stderr.decode(errors='replace'))
    require(result.returncode == expected_exit,
            f'{Path(command[0]).name} exited {result.returncode} at {STAGE}, expected {expected_exit}')
    return result.stdout


def property_value(name, service=None):
    return run('systemctl', 'show', service or SERVICES[0], f'--property={name}', '--value').decode().strip()


def archive_digest(archive):
    with archive.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def verify_archive(archive, revision):
    require(archive.is_file() and not archive.is_symlink(), 'Expected one regular release archive')
    expected = archive_digest(archive)
    lines = (archive.parent / 'SHA256SUMS').read_text().splitlines()
    matches = [line.split() for line in lines if len(line.split()) == 2
               and line.split()[1].lstrip('*') == archive.name]
    require(len(matches) == 1 and matches[0][0] == expected, 'Release archive checksum mismatch')
    require(len(revision) == 40 and all(c in '0123456789abcdef' for c in revision), 'Expected exact source SHA')
    with tarfile.open(archive) as bundle:
        members = bundle.getmembers()
        require(all(member.isfile() or member.isdir() for member in members), 'Only regular package entries allowed')
        require(all(not Path(member.name).is_absolute() and '..' not in Path(member.name).parts
                    for member in members), 'Unsafe package path')
        require(len({member.name for member in members}) == len(members), 'Duplicate package path')
        prefix = archive.name.removesuffix('.tar.gz')
        require(prefix.startswith(PRODUCT + '-') and prefix.endswith('-linux-x86_64'), 'Wrong archive name')
        require(all(Path(member.name).parts[0] == prefix for member in members), 'Wrong package envelope')
        require(all(len(Path(member.name).parts) == 1 or
                    Path(member.name).parts[1] in ('bin', 'share') for member in members),
                'New manual release must not ship legacy executable helpers or scripts')
        executables = [member.name for member in members if member.isfile() and member.mode & 0o111]
        require(executables == [prefix + '/bin/' + PRODUCT], 'New release must ship one executable')
        manifest = json.load(bundle.extractfile(prefix + '/share/package.json'))
        require(manifest['identity']['product'] == PRODUCT, 'Wrong product')
        require(manifest['identity']['source_revision'] == revision, 'Wrong candidate revision')
        require(tuple(entry['name'] for entry in manifest['services']) == SERVICES, 'Unexpected service set')
        identity = manifest['identity']
        require(identity.get('target') == 'x86_64-unknown-linux-gnu'
                and prefix == f"{PRODUCT}-{identity.get('version')}-linux-x86_64", 'Wrong package identity')
    return expected



def extract_package(archive, destination):
    def package_filter(member, target):
        filtered = tarfile.data_filter(member, target)
        if filtered is not None and filtered.isdir():
            # data_filter intentionally clears directory mode. Reapply only
            # the exact immutable package contract, never a permissive mode
            # from untrusted metadata or the caller's current umask.
            require(member.mode == 0o755, 'Package directory mode must be 0755')
            filtered = filtered.replace(mode=0o755)
        return filtered

    with tarfile.open(archive) as bundle:
        bundle.extractall(destination, filter=package_filter)
    return destination / archive.name.removesuffix('.tar.gz')


def tls_frontend(base, backend_port):
    """A loopback-only TLS terminator, matching the supported production topology."""
    certificate, key = base / 'cert.pem', base / 'key.pem'
    run('openssl', 'req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1',
        '-subj', '/CN=127.0.0.1', '-addext', 'subjectAltName=IP:127.0.0.1',
        '-keyout', str(key), '-out', str(certificate))
    key.chmod(0o600)

    class Proxy(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_args):
            pass

        def forward(self):
            length = int(self.headers.get('Content-Length', '0'))
            if not 0 <= length <= 65536:
                self.send_error(413)
                return
            connection = http.client.HTTPConnection('127.0.0.1', backend_port, timeout=5)
            try:
                connection.request(self.command, self.path, self.rfile.read(length), dict(self.headers))
                response = connection.getresponse()
                body = response.read(1024 * 1024)
                self.send_response(response.status)
                for name, value in response.getheaders():
                    if name.lower() not in ('connection', 'transfer-encoding', 'content-length'):
                        self.send_header(name, value)
                self.send_header('Content-Length', str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            except OSError:
                self.send_error(502)
            finally:
                connection.close()

        do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = forward

    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Proxy)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(certificate, key)
    server.socket = context.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, ssl.create_default_context(cafile=str(certificate))


def runner_preflight():
    require(os.geteuid() == 0 and os.environ.get('GITHUB_ACTIONS') == 'true'
            and os.environ.get('RUNNER_ENVIRONMENT') == 'github-hosted',
            'Requires root on a disposable GitHub-hosted runner; no fixture fallback')
    require(Path('/run/systemd/system').is_dir(), 'Real systemd is required')


def checkout_git(root, *arguments):
    # sudo changes ownership expectations on the disposable runner. Scope trust
    # to this exact checked-out path for this command; never change global Git config.
    return run('git', '-c', 'safe.directory=' + str(root), '-C', str(root), *arguments)


def load_adapter(path, revision):
    """Load test code only from a clean source checkout, never the archive."""
    path = path.resolve(strict=True)
    source = path.parent.parent
    require(path.parent.name == 'scripts' and path.is_file(), 'Expected source scripts adapter')
    require(re.fullmatch(r'[0-9a-f]{40}', revision) is not None,
            'Expected exact candidate source revision')
    require(checkout_git(source, 'rev-parse', 'HEAD').decode().strip() == revision
            and not checkout_git(source, 'status', '--porcelain=v1', '--untracked-files=all').strip(),
            'Adapter source must be the exact clean candidate revision')
    installer = source / 'tools/install'
    harness = Path(__file__).resolve(strict=True)
    require(harness == installer / 'tests/installed_lifecycle.py'
            and Path(checkout_git(source, '-C', 'tools/install', 'rev-parse', '--show-toplevel').decode().strip()) == source,
            'Harness must run from the installer bundled in the candidate source checkout')
    require(checkout_git(source, 'ls-files', '--error-unmatch', '--',
                         path.relative_to(source).as_posix(),
                         harness.relative_to(source).as_posix()).strip(),
            'Adapter and bundled harness must be tracked source')
    spec = importlib.util.spec_from_file_location('product_adapter', path)
    adapter = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(adapter)
    require(re.fullmatch(r'[a-z][a-z0-9]*(?:-[a-z0-9]+)*', adapter.PRODUCT) is not None,
            'Invalid adapter product')
    require(adapter.ACCOUNT == 'isarmg-' + adapter.PRODUCT, 'Invalid adapter account')
    require(isinstance(adapter.SERVICES, tuple) and adapter.SERVICES
            and len(set(adapter.SERVICES)) == len(adapter.SERVICES)
            and all(re.fullmatch(r'[a-z][a-z0-9-]*\.service', unit) for unit in adapter.SERVICES),
            'Invalid adapter service set')
    return adapter


def authority_preflight():
    for lookup in (pwd.getpwnam, grp.getgrnam):
        try:
            lookup(ACCOUNT)
        except KeyError:
            pass
        else:
            raise RuntimeError('Refusing to reuse an existing service account or group')
    for service in SERVICES:
        for parent in ('/etc/systemd/system', '/run/systemd/system', '/run/systemd/transient',
                       '/usr/local/lib/systemd/system', '/usr/lib/systemd/system', '/lib/systemd/system'):
            for suffix in ('', '.d'):
                require(not os.path.lexists(Path(parent) / (service + suffix)),
                        'Existing service authority must be preserved')
        require(property_value('LoadState', service) == 'not-found',
                'Existing systemd registration must be preserved')


def remove_fixture_identity(identity):
    def matching_group():
        try:
            group = grp.getgrnam(ACCOUNT)
        except KeyError:
            return False
        require(group.gr_gid == identity.pw_gid and not group.gr_mem,
                'Group identity changed; refusing cleanup')
        return True

    try:
        account = pwd.getpwnam(ACCOUNT)
    except KeyError:
        pass
    else:
        require(account == identity and matching_group(), 'Account identity changed; refusing cleanup')
        run('userdel', ACCOUNT)
    if matching_group():
        run('groupdel', ACCOUNT)


def verify_directory_unchanged(path, before):
    current = path.lstat()
    require(os.path.samestat(current, before)
            and (current.st_uid, current.st_gid, current.st_mode) == (before.st_uid, before.st_gid, before.st_mode),
            f'Existing directory identity, ownership or mode changed: {path.name}')


def register_admin_unit(root, shared):
    # This is an explicit operator action, never performed by ana-server init.
    unit = Path('/etc/systemd/system') / SERVICES[0]
    template = root / 'share/systemd' / SERVICES[0]
    text = template.read_text().replace('@ROOT@', str(root))
    writable = [shared]
    text = text.replace('[Service]\n', '[Service]\nReadWritePaths=' + ' '.join(map(str, writable)) + '\n', 1)
    require('@ROOT@' not in text and f'{root}/bin/{PRODUCT}' in text,
            'Unrendered administrator service definition')
    with unit.open('x') as output:
        output.write(text)
    unit.chmod(0o644)
    run('systemctl', 'daemon-reload')
    return unit, unit.lstat(), archive_digest(unit)


def remove_admin_unit(authority):
    unit, original, digest = authority
    verify_directory_unchanged(unit, original)
    require(stat.S_ISREG(unit.lstat().st_mode) and archive_digest(unit) == digest,
            'Administrator unit bytes changed; refusing cleanup')
    unit.unlink()


def main():
    global FIXTURE_IDENTITY, PRODUCT, SERVICES, ACCOUNT
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--adapter', type=Path, required=True)
    parser.add_argument('archive', type=Path)
    parser.add_argument('revision')
    args = parser.parse_args()
    runner_preflight()
    adapter = load_adapter(args.adapter, args.revision)
    PRODUCT, SERVICES, ACCOUNT = adapter.PRODUCT, adapter.SERVICES, adapter.ACCOUNT
    archive = args.archive.resolve(strict=True)
    digest = verify_archive(archive, args.revision)
    authority_preflight()
    # GitHub runner images make /opt world-writable; never change that
    # shared system directory or weaken the installer's ancestor check.
    parent = Path('/var/lib')
    verify_install_parent(parent)
    base = Path(tempfile.mkdtemp(prefix=PRODUCT + '-install-smoke-', dir=parent))
    base.chmod(0o755)
    storage_parent = base / 'external-media-parent'
    storage_parent.mkdir(mode=0o711)
    storage_parent.chmod(0o711)
    root, package, shared = base / 'installed', base / 'package', storage_parent / 'media'
    shared_parent = storage_parent.lstat()
    package.mkdir(mode=0o700)
    package = extract_package(archive, package)
    require(archive_digest(archive) == digest, 'Archive changed during extraction')
    verifier = Path(__file__).resolve().parent.parent / 'scripts/package.py'
    run(sys.executable, '-I', '-B', str(verifier), 'verify', str(package))
    with socket.socket() as reservation:
        reservation.bind(('127.0.0.1', 0))
        port = reservation.getsockname()[1]
    config = json.loads((package / 'share/config/config.json.example').read_text())
    adapter.configure(config, root, shared, port)
    # Exercise storage outside ROOT while leaving the database at its default location.
    config['storage_dir'] = str(shared)
    require(config.get('development') is False and config.get('bind') == f'127.0.0.1:{port}',
            'Adapter must use production mode on loopback')
    password = secrets.token_urlsafe(32)
    SECRETS.append(password)

    phase('administrator-prepares-instance')
    # The disposable runner's administrator prepares the account, immutable
    # files, configuration and writable paths as in a manual deployment.
    run('useradd', '--system', '--user-group', '--home-dir', '/nonexistent',
        '--no-create-home', '--shell', '/usr/sbin/nologin', ACCOUNT)
    identity = FIXTURE_IDENTITY = pwd.getpwnam(ACCOUNT)
    package.rename(root)
    config_dir = root / 'config'
    config_dir.mkdir(mode=0o750)
    os.chown(config_dir, 0, identity.pw_gid)
    config_dir.chmod(0o750)
    config_path = config_dir / 'config.json'
    config_path.write_text(json.dumps(config))
    os.chown(config_path, 0, identity.pw_gid)
    config_path.chmod(0o640)
    for path in (root / 'state', root / 'logs', root / 'run'):
        path.mkdir(mode=0o700)
        os.chown(path, identity.pw_uid, identity.pw_gid)
        path.chmod(0o700)
    shared.mkdir(mode=0o750)
    os.chown(shared, 0, identity.pw_gid)
    shared.chmod(0o750)
    unrelated = shared / 'other-app'
    unrelated.mkdir()
    marker = unrelated / 'other-app.txt'
    marker.write_bytes(b'not managed by Ana')

    def verify_external_storage(expected=None):
        verify_directory_unchanged(storage_parent, shared_parent)
        require(marker.read_bytes() == b'not managed by Ana'
                and set(storage_parent.iterdir()) == {shared}
                and not (shared / '.ana-server').exists(),
                'Ana modified unrelated storage or created an external lock file')
        actual = shared.lstat()
        require(stat.S_ISDIR(actual.st_mode) and (shared / 'uploads').is_dir()
                and (shared / 'blobs').is_dir(), 'Ana did not provision its media directories')
        inode = (actual.st_dev, actual.st_ino)
        require(expected is None or inode == expected, 'Ana media directory was replaced')
        return inode

    native = ('runuser', '-u', ACCOUNT, '--', str(root / 'bin' / PRODUCT), '--root', str(root))
    initialize = (*native, 'init', '--username', 'admin@example.test')
    install_password = (password + '\n').encode()
    database = root / adapter.DATABASE
    phase('reject-unwritable-media-parent')
    run(*initialize, input=install_password, expected_exit=1)
    require(not os.path.lexists(database) and not (shared / 'uploads').exists() and not (shared / 'blobs').exists(),
            'Failed initialization published state or media')
    shared.chmod(0o770)
    phase('initialize-shared-directory-with-unrelated-files')
    result = json.loads(run(*initialize, input=install_password))
    require(result.get('initialized') is True and result.get('root') == str(root),
            'Native init did not report initialized state')
    require(property_value('LoadState') == 'not-found' and property_value('MainPID') == '0',
            'Native init registered or started a service')
    standalone = base / 'ana-server'
    shutil.copy2(root / 'bin' / PRODUCT, standalone)
    checked = json.loads(run('runuser', '-u', ACCOUNT, '--', str(standalone), '--root', str(root), 'verify'))
    require(checked.get('initialized') is True and checked.get('data_dir') == str(root / 'state'),
            'Native verify did not verify the manually prepared state')
    external_media_inode = verify_external_storage()
    require(identity.pw_uid != 0 and pwd.getpwnam(ACCOUNT) == identity, 'Service identity is incorrect')
    verify_config_permissions(root, identity.pw_gid)
    phase('administrator-configures-systemd')
    unit_authority = register_admin_unit(root, shared)
    require(property_value('User') == ACCOUNT and property_value('ActiveState') == 'inactive',
            'Administrator unit did not register in the stopped state')
    print('PASS: native init accepted ordinary shared storage without touching unrelated files and did not configure systemd', flush=True)
    proxy, client_tls = tls_frontend(base, port)
    origin = f'https://127.0.0.1:{proxy.server_port}'
    # Disable proxy use explicitly; every HTTP request stays on loopback.
    cookies = http.cookiejar.CookieJar()
    class NoRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, *_args, **_kwargs):
            raise RuntimeError('Installed lifecycle HTTP redirects are forbidden')

    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect(),
                                        urllib.request.HTTPSHandler(context=client_tls),
                                        urllib.request.HTTPCookieProcessor(cookies))

    def request(path, method='GET', body=None, headers=None):
        selected = {'Origin': origin, 'Sec-Fetch-Site': 'same-origin'}
        selected.update(headers or {})
        with opener.open(urllib.request.Request(origin + path, data=body, method=method,
                                               headers=selected), timeout=5) as response:
            return response.status, response.read(1024 * 1024)

    def ready():
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline:
            try:
                if request('/readyz')[0] == 200:
                    require(all(property_value('ActiveState', unit) == 'active' for unit in SERVICES), 'Service is not active')
                    return
            except (urllib.error.URLError, TimeoutError, ConnectionError):
                pass
            time.sleep(.5)
        raise RuntimeError('Installed service did not become ready within 60 seconds')

    login_headers = {'Content-Type': 'application/json'}

    def credentials(password):
        return json.dumps({'username': 'admin@example.test', 'password': password}).encode()

    def login(password):
        status, body = request('/api/v1/auth/login', 'POST', credentials(password), login_headers)
        session = json.loads(body)
        SECRETS.append(session.get('csrf_token', ''))
        SECRETS.extend(cookie.value for cookie in cookies)
        require(status == 200 and session['authenticated'] is True and session['role'] == 'admin',
                'Administrator login failed')
        return session

    phase('start-and-ready')
    run('systemctl', 'enable', '--now', *SERVICES)
    ready()
    verify_external_storage(external_media_inode)
    first_pids = {unit: property_value('MainPID', unit) for unit in SERVICES}
    require(all(pid.isdecimal() and int(pid) > 0 for pid in first_pids.values()),
            'No real service process')
    phase('administrator-login-and-business')
    session = login(password)
    state = adapter.exercise(request, session, SECRETS, require)
    run(*native, 'verify', expected_exit=1)  # Live runtime locks exclude an offline check.
    phase('restart-and-persistence')
    run('systemctl', 'restart', *SERVICES)
    ready()
    verify_external_storage(external_media_inode)
    restarted_pids = {unit: property_value('MainPID', unit) for unit in SERVICES}
    require(all(pid.isdecimal() and int(pid) > 0 and pid != first_pids[unit]
                for unit, pid in restarted_pids.items()),
            'Restart did not replace every service process')
    adapter.persisted(request, session, state, require)
    print('PASS: real systemd start, administrator login, business mutations, restart and persisted session/data', flush=True)
    phase('stop-and-offline-check')
    run('systemctl', 'disable', '--now', *SERVICES)
    require(all(property_value('MainPID', unit) == '0' for unit in SERVICES), 'Writer still running after stop')
    adapter.verify_shutdown(root, require)
    shared.chmod(0o550)
    checked = json.loads(run(*native, 'verify'))
    shared.chmod(0o770)
    require(checked.get('initialized') is True and checked.get('data_dir') == str(root / 'state')
            and {'path': str(shared), 'kind': 'directory'} in checked['runtime_locks']
            and str(shared) in checked['writable_paths']
            and all(not storage_parent.is_relative_to(path) for path in checked['writable_paths']),
            'Offline check failed to confirm the exact external storage and lock paths')
    verify_external_storage(external_media_inode)

    phase('offline-administrator-reset')
    replacement = secrets.token_urlsafe(32)
    SECRETS.append(replacement)
    detached = []
    try:
        for path in (shared, root / 'logs', root / 'run'):
            parked = path.with_name(path.name + '-detached')
            path.rename(parked)
            detached.append((path, parked))
        reset = json.loads(run(*native, 'reset-password', '--username', 'admin@example.test',
                               input=(replacement + '\n').encode()))
        require(all(not path.exists() for path, _ in detached),
                'Offline reset unexpectedly recreated a detached directory')
    finally:
        for path, parked in reversed(detached):
            parked.rename(path)
    verify_external_storage(external_media_inode)
    require(reset.get('product') == PRODUCT and reset.get('root') == str(root)
            and reset.get('initialized') is True, 'Packaged password reset failed to verify installed state')
    require(all(property_value('ActiveState', unit) == 'inactive' and property_value('MainPID', unit) == '0'
                for unit in SERVICES), 'Offline reset unexpectedly started a writer')
    adapter.verify_reset_audit(root, require)

    phase('administrator-authentication-after-reset')
    run('systemctl', 'start', *SERVICES)
    ready()
    # Keep the same cookie jar whose session was verified after the earlier restart.
    require_auth_rejected(request, '/api/v1/auth/session', 'auth.session_required')
    require_auth_rejected(request, '/api/v1/auth/login', 'auth.invalid_credentials',
                          'POST', credentials(password), login_headers)
    renewed = login(replacement)
    require(renewed['user_id'] == session['user_id'], 'Password reset changed administrator identity')
    status, body = request('/api/v1/auth/session')
    require(status == 200 and json.loads(body)['user_id'] == renewed['user_id'],
            'Replacement administrator session is unusable')
    run('systemctl', 'stop', *SERVICES)
    require(all(property_value('MainPID', unit) == '0' for unit in SERVICES), 'Writer still running after reset verification')
    adapter.verify_shutdown(root, require, expected_stops=3)
    print('PASS: packaged offline administrator reset revoked the old session and password, preserved identity, and recorded audit events', flush=True)

    # Uninstall is deliberately operator-managed in this product. Only remove
    # files whose recorded inode and digest still match this installation.
    phase('operator-uninstall-retaining-data')
    retained = {}
    for relative in adapter.RETAINED_FILES:
        require(not Path(relative).is_absolute() and '..' not in Path(relative).parts,
                'Invalid retained state path')
        path = root / relative
        require(stat.S_ISREG(path.lstat().st_mode), 'Retained state must be a regular file')
        retained[path] = archive_digest(path)
    require(retained, 'Adapter must declare retained state files')
    remove_admin_unit(unit_authority)
    run('systemctl', 'daemon-reload')
    require(all(property_value('LoadState', unit) == 'not-found' for unit in SERVICES), 'Service registration still exists')
    for name in ('bin', 'share'):
        shutil.rmtree(root / name)
    require(all(stat.S_ISREG(path.lstat().st_mode) and archive_digest(path) == digest
                for path, digest in retained.items()), 'Operator uninstall changed retained state')
    remove_fixture_identity(identity)
    FIXTURE_IDENTITY = None
    proxy.shutdown()
    proxy.server_close()
    # This exact fresh /var/lib child is the only data tree disposed by the test.
    shutil.rmtree(base)
    phase('complete')
    print('PASS: offline state check; operator uninstall retained data; isolated test resources removed', flush=True)


if __name__ == '__main__':
    try:
        main()
    except Exception as error:
        # Do not print response bodies, subprocess output, passwords or tokens.
        diagnostic('failed', error_type=type(error).__name__, message=str(error))
        print(f'Installed lifecycle FAILED: {type(error).__name__}: {error}', file=sys.stderr)
        sys.exit(1)
    finally:
        if FIXTURE_IDENTITY is not None:
            try:
                require(all(property_value('MainPID', unit) == '0' and
                            property_value('ActiveState', unit) in ('inactive', 'failed') for unit in SERVICES),
                        'Refusing to remove a fixture identity with a live service')
                remove_fixture_identity(FIXTURE_IDENTITY)
            except Exception as error:
                diagnostic('fixture_identity_cleanup_failed', error_type=type(error).__name__, message=str(error))
