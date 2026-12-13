"""Retain the actual bundled SQLite amalgamation and its upstream notice."""
import json
from pathlib import Path
import re
import shutil
import tomllib
import package
import release_sbom as sbom
from release_sbom import bounded


def sha(path):
    return sbom.digest(path)


def record(source, stage):
    source = Path(source).resolve(strict=True)
    stage = Path(stage).resolve(strict=True)
    files = [{'path': 'bin/ana-server', 'sha256': sha(stage / 'bin/ana-server'), 'archive_entry': None}]
    metadata=package.loads(bounded(source/'ana-cargo-metadata.json',32*1024*1024))
    selected=[item for item in metadata['packages'] if item['name']=='libsqlite3-sys']
    if len(selected)!=1:raise ValueError('bundled SQLite must resolve to exactly one source')
    selected=selected[0]
    nodes=[node for node in metadata['resolve']['nodes'] if node['id']==selected['id']]
    if len(nodes)!=1 or 'bundled' not in nodes[0]['features'] or any('sqlcipher' in value for value in nodes[0]['features']):
        raise ValueError('native SQLite receipt requires the actual bundled amalgamation build')
    lock=tomllib.loads(bounded(source/'Cargo.lock',8*1024*1024).decode())
    packages=[item for item in lock['package'] if item['name']=='libsqlite3-sys' and item['version']==selected['version'] and item.get('source')==selected['source']]
    if len(packages)!=1 or not re.fullmatch('[0-9a-f]{64}',packages[0].get('checksum','')):
        raise ValueError('SQLite wrapper archive is not checksum-bound')
    origin=Path(selected['manifest_path']).parent
    if not origin.is_relative_to(source/'ana-vendor'):
        raise ValueError('SQLite receipt requires the actual private vendored build source')
    checksums=package.loads(bounded(origin/'.cargo-checksum.json',1024*1024))
    if checksums['package']!=packages[0]['checksum']:
        raise ValueError('SQLite vendor source archive checksum differs')
    c=origin/'sqlite3/sqlite3.c';header=origin/'sqlite3/sqlite3.h'
    for path in (c,header):
        if checksums['files'].get(path.relative_to(origin).as_posix())!=sha(path):
            raise ValueError('SQLite build input differs from its verified vendor source')
    header_text=bounded(header,2*1024*1024).decode()
    versions=re.findall(r'^#define SQLITE_VERSION\s+"([^"\n]+)"$',header_text,re.M)
    if len(versions)!=1 or not re.fullmatch(r'\d+\.\d+\.\d+',versions[0]):
        raise ValueError('SQLite upstream version is missing from its actual header')
    first=header_text.split('*************************************************************************',1)[0]
    if not first.startswith('/*\n') or 'The author disclaims copyright to this source code.' not in first:
        raise ValueError('SQLite upstream public-domain notice is missing')
    notice=first+'*/\n'
    vcs=package.loads(bounded(origin/'.cargo_vcs_info.json',1024*1024))
    revision=vcs['git']['sha1'];prefix=vcs['path_in_vcs']
    if not re.fullmatch('[0-9a-f]{40}',revision) or prefix!='libsqlite3-sys':
        raise ValueError('SQLite upstream source revision is not bound')
    directory=stage/'share/build-inputs/server-sqlite';directory.mkdir(parents=True)
    inputs=[]
    for path in (c,header):
        destination=directory/path.name;shutil.copyfile(path,destination);destination.chmod(0o644)
        if sha(destination)!=sha(path):raise ValueError('retained SQLite input changed')
        inputs.append({'path':destination.relative_to(stage).as_posix(),'sha256':sha(destination)})
    evidence={'crate':{'name':'libsqlite3-sys','version':selected['version'],'archive_sha256':packages[0]['checksum']},
              'upstream_revision':revision,'sqlite_version':versions[0],'inputs':inputs}
    evidence_path=directory/'source.json';evidence_path.write_text(json.dumps(evidence,sort_keys=True,indent=2)+'\n');evidence_path.chmod(0o644)
    inputs.append({'path':evidence_path.relative_to(stage).as_posix(),'sha256':sha(evidence_path)})
    license_path=stage/'share/licenses'/f'SQLite-{versions[0]}-COPYRIGHT.txt';license_path.parent.mkdir(parents=True,exist_ok=True)
    if license_path.exists() and bounded(license_path,1024*1024).decode()!=notice:
        raise ValueError('SQLite upstream notice conflicts with an existing component')
    license_path.write_text(notice);license_path.chmod(0o644)
    return {'ref':f'urn:sarmg:third-party:sqlite:{versions[0]}:{sha(c)}','type':'library','name':'SQLite','version':versions[0],
            'source':{'url':f'https://raw.githubusercontent.com/rusqlite/rusqlite/{revision}/libsqlite3-sys/sqlite3/sqlite3.c','sha256':sha(c)},
            'licenses':[{'name':'SQLite public-domain dedication','path':license_path.relative_to(stage).as_posix(),'sha256':sha(license_path)}],
            'delivery':'embedded','files':files,'dependencies':[],
            'embedding':{'kind':'static-link','input_root':'stage','source_files':inputs,'target_files':files}}


def generate(source, stage, dependency_bom):
    """Start the sole native component receipt, bound to the actual server."""
    component = record(source, stage)
    root = sbom.load(dependency_bom)['metadata']['component']['bom-ref']
    receipt = {
        'format_version': 1,
        'runtime_roots': [{'ref': root, 'files': component['files']}],
        'components': [component],
    }
    path = stage / 'share/external-components.json'
    with path.open('x', encoding='utf-8') as output:
        json.dump(receipt, output, sort_keys=True, indent=2)
        output.write('\n')
    path.chmod(0o644)
    return path
