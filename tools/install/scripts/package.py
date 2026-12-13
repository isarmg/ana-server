#!/usr/bin/env python3
"""Seal and verify the single-executable Ana Server v2 release tree."""
import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import stat
import re
import sys

sys.dont_write_bytecode=True
sys.path.insert(0,str(Path(__file__).resolve().parent))

PRODUCT = 'ana-server'
TARGET = 'x86_64-unknown-linux-gnu'
SERVICES = [{'name': 'ana-server.service', 'path': 'share/systemd/ana-server.service', 'role': 'server'}]
MANIFEST = 'share/package.json'
CHECKSUM = 'share/package.sha256'
MAX_FILES = 4096
MAX_FILE_BYTES = 512 * 1024 * 1024
MAX_TOTAL_BYTES = 2 * 1024 * 1024 * 1024
VERSION_PATTERN = r'(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)'


def loads(value):
    def unique(pairs):
        result={}
        for key,item in pairs:
            if key in result:raise ValueError('duplicate JSON object field')
            result[key]=item
        return result
    return json.loads(value,object_pairs_hook=unique)

def relative(value):
    if not isinstance(value, str): raise ValueError('payload path must be a string')
    p = PurePosixPath(value)
    if p.is_absolute() or str(p) != value or any(part in ('', '.', '..') for part in p.parts):
        raise ValueError('payload path must be canonical and relative')
    if len(value.encode('utf-8'))>4096 or any(ord(character)<32 or ord(character)==127 for character in value):
        raise ValueError('payload path exceeds its bound or contains control characters')
    if value != 'bin/ana-server' and (len(p.parts)<2 or p.parts[0] != 'share'):
        raise ValueError('Ana packages contain only bin/ana-server and share/ resources')
    if value in (MANIFEST, CHECKSUM): raise ValueError('manifest cannot hash itself')
    return value

def private_chain(path):
    path = Path(path)
    if not path.is_absolute() or '..' in path.parts: raise ValueError('physical absolute path required')
    current = Path('/')
    for part in path.parts[1:]:
        current /= part
        info = current.lstat()
        if not stat.S_ISDIR(info.st_mode) or stat.S_ISLNK(info.st_mode):
            raise ValueError('package directory path must not use symbolic links')
    return path

def _read_regular(path, maximum, expected, consume):
    path = Path(path)
    before = path.lstat()
    descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        opened = os.fstat(descriptor)
        def identity(info):
            return (info.st_dev, info.st_ino, info.st_uid, info.st_gid, info.st_mode,
                    info.st_nlink, info.st_size, info.st_mtime_ns, info.st_ctime_ns)
        if identity(opened) != identity(before) or not stat.S_ISREG(opened.st_mode) or opened.st_nlink != 1:
            raise ValueError('single-link regular file required')
        if opened.st_size > maximum: raise ValueError('file exceeds its byte bound')
        if expected is not None:
            mode, owner = expected
            if stat.S_IMODE(opened.st_mode) != mode or opened.st_uid != owner:
                raise ValueError('payload ownership or exact mode mismatch')
        total = 0
        while True:
            chunk = os.read(descriptor, min(1024 * 1024, maximum + 1 - total))
            if not chunk: break
            total += len(chunk)
            if total > maximum: raise ValueError('file exceeds its byte bound')
            consume(chunk)
        if total != opened.st_size or identity(os.fstat(descriptor)) != identity(opened) or identity(path.lstat()) != identity(opened):
            raise ValueError('file changed while inspecting verified payload')
        return total
    finally: os.close(descriptor)

def bytes_regular(path, maximum=1024 * 1024, expected=None):
    chunks = []
    _read_regular(path, maximum, expected, chunks.append)
    return b''.join(chunks)

def fingerprint(path, expected=None):
    checksum = hashlib.sha256()
    size = _read_regular(path, MAX_FILE_BYTES, expected, checksum.update)
    return size, checksum.hexdigest()

def verify_checksum(package):
    owner = package.lstat().st_uid
    manifest = bytes_regular(package / MANIFEST, expected=(0o644, owner))
    checksum = bytes_regular(package / CHECKSUM, 65, (0o644, owner))
    if checksum != (hashlib.sha256(manifest).hexdigest()+'\n').encode('ascii'):
        raise ValueError('package manifest SHA256 differs')
    if (bytes_regular(package / MANIFEST, expected=(0o644, owner)) != manifest
            or bytes_regular(package / CHECKSUM, 65, (0o644, owner)) != checksum):
        raise ValueError('package authority changed during verification')
    return manifest

def verify(package):
    package = private_chain(Path(package).absolute())
    raw = verify_checksum(package)
    manifest = loads(raw)
    required = {'manifest_version', 'identity', 'schema_identity', 'server', 'services', 'files'}
    if set(manifest) != required or type(manifest['manifest_version']) is not int or manifest['manifest_version'] != 2:
        raise ValueError('unsupported package manifest contract')
    identity = manifest['identity']
    if set(identity) != {'product', 'version', 'source_revision', 'target', 'state_contract_sha256'}:
        raise ValueError('invalid release identity fields')
    product = identity['product']
    if product != PRODUCT or identity['target'] != TARGET:
        raise ValueError('unsupported product or target')
    if not re.fullmatch(VERSION_PATTERN,identity['version']) or not re.fullmatch(r'[0-9a-f]{40}',identity['source_revision']) or not re.fullmatch(r'[0-9a-f]{64}',identity['state_contract_sha256']):
        raise ValueError('release identity is not canonical')
    schema=manifest['schema_identity']
    if set(schema)!={'application','application_version','schema_revision','schema_sha256'} or schema['application']!=product or type(schema['schema_revision']) is not int or not 1<=schema['schema_revision']<=2**53-1 or not re.fullmatch(r'[0-9a-f]{64}',schema['schema_sha256']):
        raise ValueError('schema identity is not canonical')
    if not isinstance(schema['application_version'],str) or not re.fullmatch(r'[A-Za-z0-9_.:-]{1,128}',schema['application_version']):
        raise ValueError('schema format name is not canonical')
    if manifest['server'] != 'bin/'+product:
        raise ValueError('package entry points differ from the controlled layout')
    owner = package.lstat().st_uid
    files = manifest['files']
    if not isinstance(files, list) or not 1 <= len(files) <= MAX_FILES:
        raise ValueError('invalid payload count')
    declared = {}
    total = 0
    for entry in files:
        if set(entry) != {'path', 'mode', 'size', 'sha256'}: raise ValueError('invalid payload record')
        name = relative(entry['path'])
        if name in declared: raise ValueError('duplicate payload path')
        if entry['mode'] != ('0755' if name == manifest['server'] else '0644'):
            raise ValueError('only bin/ana-server may be executable')
        if type(entry['size']) is not int or not 0 <= entry['size'] <= MAX_FILE_BYTES:
            raise ValueError('invalid payload size')
        total += entry['size']
        if total > MAX_TOTAL_BYTES: raise ValueError('package exceeds its total byte bound')
        parent = package / name
        private_chain(parent.parent)
        if fingerprint(parent, (int(entry['mode'], 8), owner)) != (entry['size'], entry['sha256']):
            raise ValueError('verified payload bytes differ')
        declared[name] = entry
    actual = set()
    parents = {parent for name in declared for parent in Path(name).parents}
    inspected=0
    for current, directories, filenames in os.walk(package,followlinks=False):
        if Path(current)==package and set(directories)!={'bin','share'}:
            raise ValueError('unexpected Ana package directories')
        for name in directories+filenames:
            inspected+=1
            if inspected>MAX_FILES+256:raise ValueError('payload tree exceeds its entry bound')
            path=Path(current)/name;relative_path=path.relative_to(package)
            info = path.lstat()
            if stat.S_ISDIR(info.st_mode):
                if relative_path not in parents:
                    raise ValueError('package contains an undeclared directory')
                if info.st_uid != owner or stat.S_IMODE(info.st_mode) != 0o755:
                    raise ValueError('payload directory ownership or mode mismatch')
            elif stat.S_ISREG(info.st_mode): actual.add(relative_path.as_posix())
            else: raise ValueError('unsupported package entry type')
    if actual != set(declared) | {MANIFEST, CHECKSUM}:
        raise ValueError('package contains undeclared or missing files')
    if manifest['services'] != SERVICES:
        raise ValueError('invalid service writer coverage')
    required = {manifest['server'], SERVICES[0]['path'], 'share/config/config.json.example',
                'share/contracts/install.json', 'share/contracts/current-schema.sql', 'share/state-contract.json'}
    if not required <= declared.keys():
        raise ValueError('required Ana release material is missing')
    if declared['share/state-contract.json']['sha256'] != identity['state_contract_sha256']:
        raise ValueError('state contract differs from the compiled identity')
    definitions = loads(bytes_regular(package / 'share/contracts/install.json'))
    if (definitions.get('contract_version') != 2 or definitions.get('identity') != identity
            or definitions.get('schema_identity') != schema):
        raise ValueError('offline definitions differ from the compiled release')
    databases = definitions.get('databases')
    sql = 'share/contracts/current-schema.sql'
    if (not isinstance(databases, list) or len(databases) != 1 or not isinstance(databases[0], dict)
            or databases[0].get('name') != PRODUCT
            or databases[0].get('ddl') != {'path': sql, 'sha256': declared[sql]['sha256']}):
        raise ValueError('Ana database SQL differs from the compiled contract')
    return manifest

def finalize(stage, identity_path, schema_path):
    stage = private_chain(Path(stage).absolute())
    identity = loads(bytes_regular(identity_path))
    schema = loads(bytes_regular(schema_path))
    product = identity['product']
    if product != PRODUCT or identity['target'] != TARGET:
        raise ValueError('unsupported product or target')
    if (stage / MANIFEST).exists() or (stage / CHECKSUM).exists():
        raise ValueError('refusing to replace existing immutable release metadata')
    files = []
    for path in sorted(stage.rglob('*')):
        info = path.lstat()
        if stat.S_ISDIR(info.st_mode): path.chmod(0o755); continue
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
            raise ValueError('payload must contain only single-link regular files')
        name = relative(path.relative_to(stage).as_posix())
        mode = 0o755 if name == 'bin/ana-server' else 0o644
        path.chmod(mode)
        size, checksum = fingerprint(path)
        files.append({'path': name, 'mode': f'{mode:04o}', 'size': size, 'sha256': checksum})
    manifest = {'manifest_version':2, 'identity':identity, 'schema_identity':schema,
                'server':f'bin/{product}', 'services':SERVICES, 'files':files}
    manifest_bytes = (json.dumps(manifest,sort_keys=True,separators=(',', ':'))+'\n').encode()
    (stage / 'share').mkdir(exist_ok=True)
    with (stage / MANIFEST).open('xb') as stream:
        stream.write(manifest_bytes)
    with (stage / CHECKSUM).open('xb') as stream:
        stream.write((hashlib.sha256(manifest_bytes).hexdigest()+'\n').encode('ascii'))
    (stage / MANIFEST).chmod(0o644)
    (stage / CHECKSUM).chmod(0o644)

def main():
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest='command', required=True)
    create = sub.add_parser('finalize')
    create.add_argument('stage', type=Path)
    create.add_argument('--identity', type=Path, required=True)
    create.add_argument('--schema', type=Path, required=True)
    check = sub.add_parser('verify')
    check.add_argument('package', type=Path)
    args = parser.parse_args()
    if args.command == 'finalize': finalize(args.stage,args.identity,args.schema)
    else: print(json.dumps(verify(args.package),separators=(',', ':')))

if __name__ == '__main__': main()
