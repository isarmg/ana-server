#!/usr/bin/env python3
"""Bind resolved runtime graphs and third-party receipts to final release files."""
import hashlib
import json
import os
from pathlib import Path, PurePosixPath, PureWindowsPath
import re
import shutil
import stat
import tempfile

MAX_FILES = 16384
MAX_BYTES = 2 * 1024 * 1024 * 1024
MAX_JSON = 32 * 1024 * 1024
OUTPUT = 'share/release-sbom.cdx.json'
# Checksum manifests must hash the SBOM. A SBOM cannot recursively hash itself
# or that manifest; their own checksum/inventory provides this last edge.
CONTROL_FILES = {OUTPUT, 'share/package.json', 'share/package.sha256'}
FONT_SUFFIXES = {'.ttf', '.otf', '.woff', '.woff2'}
NESTED_PACKAGES = {'.apk', '.aab', '.ipa', '.zip', '.deb', '.rpm', '.pkg', '.msi'}


def load(path):
    def unique(pairs):
        result = {}
        for key, value in pairs:
            if key in result:
                raise ValueError('duplicate inventory field')
            result[key] = value
        return result
    return json.loads(bounded(path, MAX_JSON), object_pairs_hook=unique)


def fields(value, required, optional=()):
    if not isinstance(value, dict) or not set(required) <= value.keys() or value.keys() - set(required) - set(optional):
        raise ValueError('inventory fields do not match their current contract')


def text(value, maximum=4096):
    if not isinstance(value, str) or not value or len(value.encode()) > maximum or any(ord(c) < 32 or ord(c) == 127 for c in value):
        raise ValueError('inventory text is invalid')
    return value


def relative(value):
    text(value)
    path = PurePosixPath(value)
    if path.is_absolute() or PureWindowsPath(value).drive or str(path) != value or any(part in ('', '.', '..') for part in path.parts) or '\\' in value or ':' in value:
        raise ValueError('inventory path must be canonical and relative')
    return value


def sha(value):
    if not isinstance(value, str) or not re.fullmatch('[0-9a-f]{64}', value):
        raise ValueError('inventory SHA-256 is invalid')
    return value


def identity(info):
    return (info.st_dev, info.st_ino, info.st_mode, info.st_nlink, info.st_uid,
            info.st_gid, info.st_size, info.st_mtime_ns, info.st_ctime_ns)


def bounded(path, maximum):
    path = Path(path)
    physical_directory(path.absolute().parent)
    named = path.lstat()
    if not stat.S_ISREG(named.st_mode):
        raise ValueError('inventory authority requires a physical file')
    descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        before = os.fstat(descriptor)
        if identity(before) != identity(named) or not stat.S_ISREG(before.st_mode) or before.st_nlink != 1 or before.st_size > maximum:
            raise ValueError('inventory authority requires a bounded single-link regular file')
        chunks = []
        size = 0
        while chunk := os.read(descriptor, min(65536, maximum + 1 - size)):
            chunks.append(chunk)
            size += len(chunk)
            if size > maximum:
                raise ValueError('inventory authority exceeds its bound')
        after_named = path.lstat()
        if size != before.st_size or identity(before) != identity(os.fstat(descriptor)) or identity(before) != identity(after_named):
            raise ValueError('inventory authority changed during verification')
        physical_directory(path.absolute().parent)
        return b''.join(chunks)
    finally:
        os.close(descriptor)


def digest(path):
    named=Path(path).lstat()
    if not stat.S_ISREG(named.st_mode):
        raise ValueError('inventory requires a physical file')
    descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        before = os.fstat(descriptor)
        if identity(before) != identity(named) or not stat.S_ISREG(before.st_mode) or before.st_nlink != 1 or before.st_size > MAX_BYTES:
            raise ValueError('inventory requires a bounded single-link regular file')
        result = hashlib.sha256()
        total = 0
        while chunk := os.read(descriptor, 1024 * 1024):
            total += len(chunk)
            if total > MAX_BYTES:
                raise ValueError('inventory file exceeds its bound')
            result.update(chunk)
        after_named = Path(path).lstat()
        if total != before.st_size or identity(before) != identity(os.fstat(descriptor)) or identity(before) != identity(after_named):
            raise ValueError('release file changed while computing its inventory')
        physical_directory(Path(path).absolute().parent)
        return result.hexdigest()
    finally:
        os.close(descriptor)


def physical_directory(path):
    path=Path(path).absolute()
    current=Path(path.anchor)
    for part in path.parts[1:]:
        current/=part
        info=current.lstat()
        if not stat.S_ISDIR(info.st_mode):
            raise ValueError('inventory root must use physical directories')
    return path


def files(stage):
    stage=physical_directory(stage)
    result = {}
    total = 0
    def walk_error(error):raise error
    for directory, subdirectories, names in os.walk(stage, followlinks=False,onerror=walk_error):
        for name in subdirectories:
            info=(Path(directory)/name).lstat()
            if not stat.S_ISDIR(info.st_mode):
                raise ValueError('release tree requires physical directories')
        for name in sorted(names):
            path = Path(directory) / name
            name = relative(path.relative_to(stage).as_posix())
            info = path.lstat()
            if not stat.S_ISREG(info.st_mode):
                raise ValueError('release tree requires physical files')
            if name in CONTROL_FILES:
                continue
            total += info.st_size
            if len(result) >= MAX_FILES or total > MAX_BYTES:
                raise ValueError('release inventory exceeds its bound')
            result[name] = digest(path)
    return dict(sorted(result.items()))


def verify_file(item, inventory):
    fields(item, ['path', 'sha256', 'archive_entry'])
    path = relative(item['path'])
    expected = sha(item['sha256'])
    if path not in inventory:
        raise ValueError('component file is absent from the final release')
    if item['archive_entry'] is not None:
        raise ValueError('component binding must identify a delivered regular file')
    if inventory[path] != expected:
        raise ValueError('component digest differs from the final release file')
    return path


def source(value, platform=False):
    from urllib.parse import urlsplit
    fields(value, ['url', 'sha256'])
    url = text(value['url'])
    parsed = urlsplit(url)
    if parsed.scheme != 'https' or not parsed.hostname or parsed.username or parsed.password or parsed.query or parsed.fragment:
        raise ValueError('third-party source must be a public HTTPS origin')
    if value['sha256'] is None and platform:
        return url
    sha(value['sha256'])
    return url


def dependencies(boms):
    components = {}
    edges = {}
    roots = set()
    for path in boms:
        bom = load(path)
        if bom.get('bomFormat') != 'CycloneDX' or bom.get('specVersion') not in ('1.5', '1.6'):
            raise ValueError('runtime graph is not a supported CycloneDX document')
        root = bom['metadata']['component']
        roots.add(text(root['bom-ref']))
        queue = [root, *bom.get('components', [])]
        local = set()
        while queue:
            item = dict(queue.pop())
            queue.extend(item.pop('components', []))
            ref = text(item['bom-ref'])
            if ref in local:
                raise ValueError('runtime graph repeats a component')
            local.add(ref)
            if item.get('scope') == 'excluded':
                raise ValueError('runtime graph contains excluded build or development material')
            if ref in components:
                for key in ('type', 'name', 'version', 'purl'):
                    if components[ref].get(key) != item.get(key):
                        raise ValueError('runtime graphs disagree about a shared dependency')
            else:
                components[ref] = item
        graph = {}
        for node in bom.get('dependencies', []):
            ref = text(node['ref'])
            children = node.get('dependsOn', [])
            if ref in graph or ref not in local or len(children) != len(set(children)) or not set(children) <= local:
                raise ValueError('runtime graph is not closed and unique')
            graph[ref] = set(children)
            edges.setdefault(ref, set()).update(children)
        if root['bom-ref'] not in graph:
            raise ValueError('runtime graph has no dependency root')
        seen = {root['bom-ref']}
        pending = list(seen)
        while pending:
            for child in graph.get(pending.pop(), set()):
                if child not in seen:
                    seen.add(child)
                    pending.append(child)
        # Cargo's per-target identity children are descriptive, never dependencies.
        if any(ref not in seen and not ref.startswith(root['bom-ref'] + ' ') for ref in local):
            raise ValueError('runtime graph includes disconnected material')
    return components, edges, roots


def import_requirements(path):
    with path.open('rb') as stream:
        magic = stream.read(4)
    if magic[:2] == b'MZ' or magic in (
        b'\xcf\xfa\xed\xfe', b'\xfe\xed\xfa\xcf', b'\xca\xfe\xba\xbe', b'\xbe\xba\xfe\xca',
    ):
        raise ValueError('release contains a non-Linux executable')
    if magic != b'\x7fELF':
        return None
    inspector = shutil.which('readelf')
    if inspector is None:
        raise ValueError('native import inspector is unavailable for the actual release format')
    command = [inspector, '--dynamic', '--program-headers', '--version-info', str(path)]
    # Native inspection is a build operation. Use the same live output bound
    # and complete process-tree ownership as every other build producer.
    from sbom import run
    environment = {'PATH': '/usr/bin:/bin:/usr/local/bin', 'LANG': 'C', 'TZ': 'UTC'}
    output = run(command,path.parent,environment,maximum=MAX_JSON,timeout=30).decode('utf-8',errors='strict')
    names = sorted(set(re.findall(r'\(NEEDED\).*?\[([^\]]+)\]', output)))
    interpreters = re.findall(r'Requesting program interpreter: ([^\]]+)\]', output)
    versions = sorted(set(re.findall(r'Name: ([A-Za-z0-9_.+-]+)', output)))
    return {'format': 'ELF', 'imports': names, 'interpreters': interpreters, 'symbol_versions': versions}


def finalize(stage, dependency_boms, receipt, product, version, revision, target, *, build_input_root):
    stage = physical_directory(stage)
    if not re.fullmatch('[0-9a-f]{40}', revision):
        raise ValueError('release source is not bound to an immutable Git revision')
    text(product, 128); text(version, 128); text(target, 128)
    data = load(receipt)
    fields(data, ['format_version', 'runtime_roots', 'components'])
    if type(data['format_version']) is not int or data['format_version'] != 1:
        raise ValueError('unsupported external inventory contract')
    inventory = files(stage)
    components, edges, roots = dependencies(dependency_boms)
    covered = set()
    bindings = set()
    for binding in data['runtime_roots']:
        fields(binding, ['ref', 'files'])
        ref = binding['ref']
        if ref not in roots or ref in bindings or not binding['files']:
            raise ValueError('runtime graph must have one actual release-file binding')
        bindings.add(ref)
        for item in binding['files']:
            covered.add(verify_file(item, inventory))
        components[ref]['properties'] = [*components[ref].get('properties', []),
            {'name': 'release-file-bindings', 'value': json.dumps(binding['files'], sort_keys=True)}]
    if bindings != roots:
        raise ValueError('a resolved runtime graph is not bound to the final release')
    platform = []
    external_refs = set()
    for item in data['components']:
        fields(item, ['ref', 'type', 'name', 'version', 'source', 'licenses', 'delivery', 'files', 'dependencies'], ['embedding'])
        ref = text(item['ref'])
        delivery = item['delivery']
        if ref in components or ref in external_refs or delivery not in ('file', 'embedded', 'platform'):
            raise ValueError('third-party component identity or delivery is invalid')
        external_refs.add(ref)
        url = source(item['source'], delivery == 'platform')
        if delivery == 'platform':
            if item['files'] or 'embedding' in item:
                raise ValueError('platform prerequisite cannot claim a shipped file')
            platform.append(item)
            continue
        text(item['name']); text(item['version'])
        if item['type'] not in ('application', 'library', 'data') or not item['licenses'] or not item['files']:
            raise ValueError('shipped component is missing its identity, license or actual files')
        licenses = []
        for license_ in item['licenses']:
            fields(license_, ['name', 'path', 'sha256'])
            name = text(license_['name'])
            license_path = relative(license_['path'])
            if inventory.get(license_path) != sha(license_['sha256']) or (stage / license_path).stat().st_size == 0:
                raise ValueError('upstream license text is missing or differs from its receipt')
            licenses.append({'license': {'name': name, 'properties': [
                {'name': 'license-file', 'value': license_path},
                {'name': 'license-sha256', 'value': license_['sha256']}]}})
        for file in item['files']:
            covered.add(verify_file(file, inventory))
        if 'embedding' in item and delivery != 'embedded':
            raise ValueError('build-input evidence requires an embedded component')
        if delivery == 'embedded':
            embed = item.get('embedding')
            fields(embed, ['kind', 'source_files', 'target_files'], ['input_root'])
            if embed['kind'] not in ('static-link', 'compiled-resource') or not embed['source_files']:
                raise ValueError('embedded component has no actual build-input evidence')
            location=embed.get('input_root','build' if build_input_root else 'stage')
            if location not in ('stage','build') or (location=='build' and build_input_root is None):
                raise ValueError('embedding has no declared actual build-input root')
            inputs = Path(stage if location=='stage' else build_input_root).resolve(strict=True)
            for file in embed['source_files']:
                fields(file, ['path', 'sha256'])
                path = inputs / relative(file['path'])
                if not path.resolve(strict=True).is_relative_to(inputs) or digest(path) != sha(file['sha256']):
                    raise ValueError('embedded source differs from its actual build input')
            if embed['target_files'] != item['files']:
                raise ValueError('embedding receipt does not identify its final target files')
        children = item['dependencies']
        if not isinstance(children, list) or len(children) != len(set(children)):
            raise ValueError('external component dependency graph is ambiguous')
        components[ref] = {'type': item['type'], 'bom-ref': ref, 'name': item['name'],
            'version': item['version'], 'licenses': licenses,
            'externalReferences': [{'type': 'distribution', 'url': url,
                                    'hashes': [{'alg': 'SHA-256', 'content': item['source']['sha256']}]}],
            'properties': [{'name': 'delivery', 'value': delivery},
                {'name': 'release-file-bindings', 'value': json.dumps(item['files'], sort_keys=True)}]}
        if 'embedding' in item:
            components[ref]['properties'].append({'name': 'actual-build-inputs', 'value': json.dumps(item['embedding'], sort_keys=True)})
        edges[ref] = set(children)
    for children in edges.values():
        if not children <= components.keys():
            raise ValueError('third-party dependency graph refers to an absent component')
    prerequisites = []
    for path in inventory:
        suffix = PurePosixPath(path).suffix.lower()
        if suffix in FONT_SUFFIXES and path not in covered:
            raise ValueError('shipped font has no upstream component and license receipt')
        if suffix in NESTED_PACKAGES:
            raise ValueError('release cannot contain nested packages')
        native = import_requirements(stage / path)
        if native is not None:
            if path not in covered:
                raise ValueError('native executable or library has no resolved component binding')
            prerequisites.append({'path': path, **native})
    release_ref = f'urn:release:{product}:{version}:{revision}:{target}'
    file_refs = {}
    for path, checksum in inventory.items():
        ref = f'urn:release-file:{path}'
        file_refs[path] = ref
        if ref in components:
            raise ValueError('file component collides with a dependency identity')
        components[ref] = {'type': 'file', 'bom-ref': ref, 'name': path,
                           'hashes': [{'alg': 'SHA-256', 'content': checksum}],
                           'properties': [
                               {'name':'file-size','value':str((stage/path).lstat().st_size)},
                               {'name':'file-mode','value':str(stat.S_IMODE((stage/path).lstat().st_mode))},
                               {'name':'file-mode-scope','value':'installed-posix'}]}
        edges[ref] = set()
    edges[release_ref] = roots | external_refs.difference(item['ref'] for item in platform) | set(file_refs.values())
    document = {'bomFormat': 'CycloneDX', 'specVersion': '1.5', 'version': 1,
        'metadata': {'component': {'type': 'application', 'bom-ref': release_ref, 'name': product, 'version': version},
            'properties': [{'name': 'source_revision', 'value': revision}, {'name': 'target', 'value': target},
                {'name': 'runtime-prerequisites', 'value': json.dumps(prerequisites, sort_keys=True)},
                {'name': 'platform-provided-components', 'value': json.dumps(platform, sort_keys=True)},
                {'name': 'inventory-self-exclusion', 'value': json.dumps(sorted(CONTROL_FILES))}]},
        'components': [components[key] for key in sorted(components)],
        'dependencies': [{'ref': key, 'dependsOn': sorted(value)} for key, value in sorted(edges.items())]}
    if files(stage) != inventory:
        raise ValueError('release content changed before final inventory publication')
    encoded=(json.dumps(document, ensure_ascii=False, sort_keys=True, indent=2)+'\n').encode('utf-8')
    if len(encoded)>MAX_JSON:
        raise ValueError('final inventory document exceeds its byte bound')
    destination = stage / OUTPUT
    destination.parent.mkdir(parents=True, exist_ok=True)
    descriptor, temporary = tempfile.mkstemp(prefix='.release-sbom-', dir=destination.parent)
    try:
        with os.fdopen(descriptor, 'wb') as stream:
            stream.write(encoded); stream.flush(); os.fsync(stream.fileno())
        os.chmod(temporary, 0o644)
        os.replace(temporary, destination)
    finally:
        if os.path.exists(temporary):
            os.unlink(temporary)
    return destination
