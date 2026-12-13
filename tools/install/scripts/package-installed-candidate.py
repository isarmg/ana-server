#!/usr/bin/env python3
"""Assemble the installed candidate or official release from the same build receipts."""
from __future__ import annotations

import argparse
import gzip
import hashlib
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import tarfile
import tempfile
import tomllib

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import package
import frontend_receipt
import release_sbom
import sbom
import sqlite_receipt

ROOT = Path(__file__).resolve().parents[1]
TARGET = 'x86_64-unknown-linux-gnu'
PRODUCT = 'ana-server'


def source_version(source):
    value = tomllib.loads((source / 'Cargo.toml').read_text())['workspace']['package']['version']
    if not isinstance(value, str):
        raise ValueError('package requires an explicit product version')
    return value


def environment():
    value = {key: item for key, item in os.environ.items()
             if not any(part in key.upper() for part in ('TOKEN', 'PASSWORD', 'SECRET', 'SIGNING', 'PRIVATE_KEY'))}
    value.update(GIT_NO_REPLACE_OBJECTS='1', PYTHONDONTWRITEBYTECODE='1', TZ='UTC')
    for key in ('ANA_SERVER_BUILD_METADATA_DIR', 'ANA_SERVER_BUILD_RECEIPT_DIR', 'ANA_SERVER_BUILD_SOURCE_REVISION',
                'ANA_SERVER_IDENTITY_FILE', 'ANA_SERVER_SCHEMA_FILE', 'ANA_SERVER_FRONTEND_METADATA_FILE', 'ANA_SERVER_MEDIA_ARCHIVE',
                'SQLITE3_LIB_DIR', 'SQLITE3_INCLUDE_DIR', 'LIBSQLITE3_SYS_USE_PKG_CONFIG', 'SQLCIPHER_LIB_DIR',
                'SQLCIPHER_INCLUDE_DIR'):
        value.pop(key, None)
    return value


def git(root, *args):
    return subprocess.check_output(['git', '-C', str(root), *args], env=environment(),
                                   stdin=subprocess.DEVNULL, text=True).strip()


def verify_checkout(source, revision):
    if (re.fullmatch(r'[0-9a-f]{40}', revision) is None
            or Path(git(source, 'rev-parse', '--show-toplevel')) != source
            or git(source, 'rev-parse', 'HEAD') != revision
            or git(source, 'status', '--porcelain=v1', '--untracked-files=all')):
        raise ValueError('candidate requires the exact clean source revision')


def verify_installer(source, installer, revision):
    if installer != source / 'tools/install' or installer.resolve(strict=True) != installer:
        raise ValueError('candidate installer must come from the product source checkout')
    verify_checkout(source, revision)


def read_metadata(metadata):
    package.private_chain(metadata)
    result = {}
    for path in sorted(metadata.rglob('*')):
        if path.is_dir() and not path.is_symlink():
            package.private_chain(path)
            continue
        package.private_chain(path.parent)
        result[path.relative_to(metadata).as_posix()] = package.bytes_regular(path, 16 * 1024 * 1024)
    return result


def binary_digest(binary):
    if not stat.S_ISREG(binary.lstat().st_mode):
        raise ValueError('candidate Server must be a regular file')
    with binary.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def validate_build(binary, materials, product, version, revision):
    for name in (f'{product}-identity.json', f'{product}-schema.json', f'{product}-state-contract.json',
                 f'{product}-web-assets.json', f'{product}-build-identity.json',
                 'contracts/install.json', 'frontend.json'):
        if name not in materials:
            raise ValueError('candidate is missing exact build metadata: ' + name)
    receipt = package.loads(package.bytes_regular(Path(str(binary) + '.web-build.json'), 16 * 1024 * 1024))
    identity = package.loads(materials[f'{product}-identity.json'])
    expected = {'product': product, 'version': version, 'source_revision': revision, 'target': TARGET}
    if (not isinstance(receipt, dict) or receipt.get('format') != 'ana-server-web-build-receipt-v1'
            or not isinstance(receipt.get('identity'), dict) or not isinstance(identity, dict)
            or any(receipt['identity'].get(key) != value or identity.get(key) != value for key, value in expected.items())):
        raise ValueError('candidate build and package identities differ from the source product/version/revision/target')
    if receipt.get('installation_sha256') != hashlib.sha256(materials['contracts/install.json']).hexdigest():
        raise ValueError('candidate installation contract differs from the compiled release')
    inventory = materials[f'{product}-web-assets.json']
    build_identity = materials[f'{product}-build-identity.json']
    if (receipt.get('inventory_sha256') != hashlib.sha256(inventory).hexdigest()
            or receipt.get('identity_sha256') != hashlib.sha256(build_identity).hexdigest()
            or receipt.get('frontend_sha256') != hashlib.sha256(materials['frontend.json']).hexdigest()
            or receipt.get('inventory') != package.loads(inventory)
            or receipt['identity'] != package.loads(build_identity)
            or receipt['identity'].get('web_assets_sha256') != receipt['inventory_sha256']):
        raise ValueError('candidate build receipt differs from its compiled Web metadata')
    digest = receipt.get('binary_sha256')
    if not isinstance(digest, str) or re.fullmatch('[0-9a-f]{64}', digest) is None:
        raise ValueError('candidate Server requires an exact build digest')
    return digest, identity


def write(path, value, mode=0o644):
    missing = []
    directory = path.parent
    while not directory.exists():
        missing.append(directory)
        directory = directory.parent
    for directory in reversed(missing):
        directory.mkdir(mode=0o755)
        directory.chmod(0o755)
    with path.open('xb') as stream:
        stream.write(value)
    path.chmod(mode)


def stage_server(binary, destination, expected_digest):
    # The Cargo output may have a second link in deps/. Refuse symbolic links
    # and bind the bytes copied into the package to the compiler receipt.
    descriptor = os.open(binary, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    digest = hashlib.sha256()
    created = False
    try:
        with os.fdopen(descriptor, 'rb') as source:
            info = os.fstat(source.fileno())
            if not stat.S_ISREG(info.st_mode):
                raise ValueError('candidate server must be a regular file')
            if info.st_size > package.MAX_FILE_BYTES:
                raise ValueError('candidate server exceeds the package file limit')
            with destination.open('xb') as output:
                created = True
                size = 0
                for chunk in iter(lambda: source.read(1024 * 1024), b''):
                    size += len(chunk)
                    if size > package.MAX_FILE_BYTES:
                        raise ValueError('candidate server exceeds the package file limit')
                    digest.update(chunk)
                    output.write(chunk)
                output.flush()
                os.fsync(output.fileno())
        if digest.hexdigest() != expected_digest:
            raise ValueError('staged Server differs from its exact build receipt')
        destination.chmod(0o755)
    except BaseException:
        if created:
            destination.unlink(missing_ok=True)
        raise


def stage_notices(source, destination):
    for relative, name in (
        ('LICENSE', 'LICENSE'),
        ('crates/server/src/platform/LICENSE', 'XCSS-LICENSE-APACHE'),
        ('tools/install/src/support/LICENSE', 'XCSC-LICENSE-APACHE'),
        ('tools/install/LICENSE-APACHE', 'XSSI-LICENSE-APACHE'),
        ('tools/install/ORIGIN.md', 'ANA-LIFECYCLE-ORIGIN.md'),
    ):
        write(destination / name, package.bytes_regular(source / relative))


def archive_source(source, revision, work):
    """Generate dependency evidence from the exact, unlinked source tree."""
    snapshot = work / 'source'
    snapshot.mkdir(mode=0o700)
    archive = work / 'source.tar'
    with archive.open('xb') as output:
        subprocess.run(['git', '-C', str(source), 'archive', '--format=tar', revision],
                       stdout=output, env=environment(), stdin=subprocess.DEVNULL, check=True)
    with tarfile.open(archive) as tar:
        total = 0
        for count, member in enumerate(tar, start=1):
            path = Path(member.name)
            total += member.size
            if count > 200_000 or total > package.MAX_TOTAL_BYTES:
                raise ValueError('source snapshot exceeds the release bounds')
            if path.is_absolute() or '..' in path.parts or not (member.isdir() or member.isfile()):
                raise ValueError('unsupported path or link in release sources')
        tar.extractall(snapshot, filter='data')
    return snapshot


def release_inventory(source, work, stage, inputs, identity):
    revision = identity['source_revision']
    snapshot = archive_source(source, revision, work)
    env = environment()
    locked = package.bytes_regular(snapshot / 'Cargo.lock', 8 * 1024 * 1024)
    sbom.tools(env)
    sbom.run(['cargo', 'audit', '--deny', 'yanked', '--file', str(snapshot / 'Cargo.lock')],
             snapshot, env)
    sbom.vendor(snapshot, env)
    home = work / 'cargo-home'
    home.mkdir(mode=0o700)
    frozen = {**env, 'CARGO_HOME': str(home), 'CARGO_NET_OFFLINE': 'true'}
    dependencies = sbom.inventory(snapshot, snapshot / 'crates/server/Cargo.toml',
                                  PRODUCT, frozen, stage, 'server', revision)
    if package.bytes_regular(snapshot / 'Cargo.lock', 8 * 1024 * 1024) != locked:
        raise ValueError('release dependency inventory changed the audited lock')
    write(stage / 'share/server-Cargo.lock', locked)
    receipt = sqlite_receipt.generate(snapshot, stage, dependencies)
    frontend_receipt.generate(source, stage, inputs / 'frontend.json', 'bin/ana-server')
    release_sbom.finalize(stage, [dependencies], receipt, PRODUCT, identity['version'],
                          revision, TARGET, build_input_root=source)


def build_candidate(source, binary, metadata, output, *, installer=ROOT):
    product = PRODUCT
    for directory in (source, installer, binary.parent, metadata, output.parent):
        package.private_chain(directory)
    if (output.exists() or output.is_symlink()
            or any(output == root or root in output.parents for root in (source, installer, metadata))):
        raise ValueError('candidate output must be a fresh absolute directory outside its inputs')
    revision = git(source, 'rev-parse', 'HEAD')
    verify_installer(source, installer, revision)
    version = source_version(source)
    materials = read_metadata(metadata)
    digest, identity = validate_build(binary, materials, product, version, revision)
    epoch = int(git(source, 'show', '-s', '--format=%ct', revision))
    name = f'{product}-{version}-linux-x86_64'
    output.mkdir(mode=0o700)
    with tempfile.TemporaryDirectory(prefix='.candidate-', dir=output) as temporary:
        work = Path(temporary)
        stage = work / name
        inputs = work / 'metadata'
        for relative, value in materials.items():
            write(inputs / relative, value)
        for directory in (stage, stage / 'bin', stage / 'share'):
            directory.mkdir(mode=0o755)
            directory.chmod(0o755)
        stage_server(binary, stage / 'bin' / product, digest)
        stage_notices(source, stage / 'share')
        for relative, value in materials.items():
            if relative.startswith('contracts/'):
                write(stage / 'share' / relative, value)
        for suffix in ('state-contract', 'web-assets'):
            write(stage / 'share' / f'{suffix}.json', materials[f'{product}-{suffix}.json'])
        write(stage / 'share/config/config.json.example', package.bytes_regular(source / 'config/ana-server.json.example'))
        write(stage / 'share/README.md', package.bytes_regular(source / 'docs/server-release-readme.md'))
        unit = package.bytes_regular(installer / 'templates/server.service.in').decode('utf-8')
        unit = unit.replace('@PRODUCT@', product).replace('@SERVER@', 'bin/' + product)
        write(stage / package.SERVICES[0]['path'], unit.encode('utf-8'))
        release_inventory(source, work, stage, inputs, identity)
        package.finalize(stage, inputs / f'{product}-identity.json', inputs / f'{product}-schema.json')
        verified = package.verify(stage)
        server_entry = next(entry for entry in verified['files'] if entry['path'] == verified['server'])
        if verified['identity'] != identity or server_entry['sha256'] != digest:
            raise ValueError('normal package producer changed the candidate Server or identity')
        verify_installer(source, installer, revision)
        archive = output / f'{name}.tar.gz'
        with archive.open('xb') as raw, gzip.GzipFile(filename='', fileobj=raw, mode='wb', mtime=epoch) as compressed:
            with tarfile.open(fileobj=compressed, mode='w', format=tarfile.PAX_FORMAT) as tar:
                for path in [stage, *sorted(stage.rglob('*'))]:
                    if path.is_symlink() or not (path.is_file() or path.is_dir()):
                        raise ValueError('package has an unsafe filesystem entry')
                    entry = tar.gettarinfo(str(path), arcname=str(path.relative_to(work)))
                    entry.uid = entry.gid = 0
                    entry.uname = entry.gname = ''
                    entry.mtime = epoch
                    if entry.isfile():
                        with path.open('rb') as stream:
                            tar.addfile(entry, stream)
                    else:
                        tar.addfile(entry)
        write(output / 'SHA256SUMS', f'{binary_digest(archive)}  {archive.name}\n'.encode('ascii'))
    return archive


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('source', 'binary', 'metadata', 'output'):
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    print(build_candidate(args.source, args.binary, args.metadata, args.output))


if __name__ == '__main__':
    main()
