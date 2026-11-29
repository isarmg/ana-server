"""Generate and validate the actual locked server/helper dependency inventories."""
import json
import os
from pathlib import Path
import re
import queue
import signal
import subprocess
import sys
import threading
import time
import tomllib
import package
from release_sbom import bounded
from sbom_normalization import normalize, selected_metadata
from cargo_selection import tree_command, selection_from_tree

TARGET='x86_64-unknown-linux-gnu'
ROOT=Path(__file__).resolve().parents[1]


def run(command,cwd,environment,maximum=32*1024*1024,timeout=1800):
    if type(maximum)is not int or maximum<0 or type(timeout)not in (int,float) or not 0<timeout<=1800:
        raise ValueError('dependency tool bounds are invalid')
    child=None
    stopped=threading.Event()
    chunks=queue.Queue(maxsize=8)
    reader=None
    result=bytearray();deadline=time.monotonic()+timeout

    def send(value):
        while not stopped.is_set():
            try:
                chunks.put(value,timeout=.05)
                return
            except queue.Full:
                continue

    def read_output():
        try:
            while not stopped.is_set():
                value=child.stdout.read(16384)
                if not value:break
                send(('data',value))
            send(('eof',None))
        except OSError:
            send(('error',None))

    try:
        child=subprocess.Popen(command,cwd=cwd,env=environment,stdin=subprocess.DEVNULL,
                               stdout=subprocess.PIPE,bufsize=0,start_new_session=True)
        reader=threading.Thread(target=read_output,name='ana-dependency-output',daemon=True)
        reader.start()
        while True:
            remaining=deadline-time.monotonic()
            if remaining<=0:raise TimeoutError('dependency tool exceeded its time bound')
            try:
                kind,value=chunks.get(timeout=min(.1,remaining))
            except queue.Empty:
                continue
            if kind=='eof':break
            if kind=='error':raise ValueError('dependency tool output could not be read')
            if len(result)+len(value)>maximum:raise ValueError('dependency tool output exceeds its bound')
            result.extend(value)
        try:
            status=child.wait(timeout=max(.001,deadline-time.monotonic()))
        except subprocess.TimeoutExpired:
            raise TimeoutError('dependency tool exceeded its time bound') from None
        if status:
            # Audit details arrive on stdout. Keep bounded output for callers, but
            # only print public advisory identifiers, never arbitrary tool output.
            advisories=sorted(set(re.findall(rb'\bRUSTSEC-[0-9]{4}-[0-9]{4}\b',result)))
            if advisories:
                identifiers=', '.join(value.decode('ascii') for value in advisories[:64])
                suffix=' (additional IDs omitted)' if len(advisories)>64 else ''
                print(f'dependency tool failed (status {status}); RustSec advisories: {identifiers}{suffix}',file=sys.stderr)
            raise subprocess.CalledProcessError(status,command,output=bytes(result))
        return bytes(result)
    finally:
        stopped.set()
        try:
            if child is not None:
                try:os.killpg(child.pid,signal.SIGKILL)
                except ProcessLookupError:pass
        finally:
            if child is not None:
                if child.poll() is None:child.kill()
                child.wait()
                if reader is not None:
                    reader.join(timeout=5)
                child.stdout.close()
                if reader is not None and reader.is_alive():
                    raise RuntimeError('dependency output reader did not stop after child-tree cleanup')


def tools(environment):
    for command,version in [('cyclonedx','0.5.9'),('audit','0.22.2')]:
        actual=run(['cargo',command,'--version'],ROOT,environment,4096).decode().strip().split()
        if not actual or actual[-1]!=version:raise ValueError('release dependency tool version differs from the pinned gate')


def vendor(source,environment):
    directory=source/'ana-vendor';directory.mkdir(mode=0o700)
    command=['cargo','vendor','--locked','--versioned-dirs','--manifest-path',str(source/'Cargo.toml'),str(directory)]
    configuration=run(command,source,environment)
    if not configuration.strip():raise ValueError('Cargo vendor did not produce a source replacement')
    controls=source/'.cargo';controls.mkdir(exist_ok=True)
    (controls/'config.toml').write_bytes(configuration)
    return directory


def inventory(source,manifest,root_name,environment,stage,label,revision):
    if not re.fullmatch(r'[a-zA-Z0-9_-]+',label) or not re.fullmatch(r'[0-9a-f]{40}',revision):
        raise ValueError('invalid inventory label or revision')
    lock=bounded(source/'Cargo.lock',8*1024*1024)
    metadata=package.loads(run(['cargo','metadata','--frozen','--format-version','1','--manifest-path',str(manifest),'--filter-platform',TARGET],source,environment))
    tree=run(tree_command(manifest,root_name,TARGET),source,environment).decode('utf-8')
    selection=selection_from_tree(metadata,tree,root_name)
    metadata=selected_metadata(metadata,selection)
    run(['cargo','cyclonedx','--manifest-path',str(manifest),'--format','json','--spec-version','1.5','--override-filename','ana-release.cdx','--all','--target',TARGET,'--quiet'],source,environment)
    if bounded(source/'Cargo.lock',8*1024*1024)!=lock:raise ValueError('SBOM tool changed the locked dependency graph')
    raw=package.loads(bounded(manifest.parent/'ana-release.cdx.json',8*1024*1024))
    revisions={}
    for item in metadata['packages']:
        if item['source'] is None:
            path=Path(item['manifest_path']).resolve()
            if not path.is_relative_to(source):raise ValueError('unbound local package in the resolved release graph')
            revisions[item['id']]=revision
    bom=normalize(raw,metadata,root_name,revisions,[str(source)])
    destination=stage/'share'/f'{label}-sbom.cdx.json'
    destination.write_text(json.dumps(bom,sort_keys=True,ensure_ascii=False,indent=2)+'\n',encoding='utf-8')
    metadata_path=source/'ana-cargo-metadata.json';metadata_path.write_text(json.dumps(metadata),encoding='utf-8')
    lock_packages=tomllib.loads(lock.decode('utf-8'))['package'];checksums=[]
    for item in metadata['packages']:
        if item['source'] is None:continue
        matches=[record for record in lock_packages if (record['name'],record['version'],record.get('source'))
                 ==(item['name'],item['version'],item['source'])]
        if len(matches)!=1:raise ValueError('selected dependency has no unique immutable Cargo lock source')
        checksums.append({key:item[key] for key in ('id','name','version','source')}|
                         {'checksum':matches[0].get('checksum')})
    (source/'ana-cargo-source-checksums.json').write_text(json.dumps({'format_version':1,'packages':checksums}),encoding='utf-8')
    from upstream_licenses import prepare
    prepare(source,metadata,set(selection['ids']),environment)
    # Keep reviewed declarations and standard/original source bytes separately
    # from the readable aggregate; the release file inventory binds their exact
    # hashes and labels without reconstructing publisher copyright notices.
    from frontend_receipt import retain
    reviewed=source/'ana-upstream-licenses'
    for path in sorted(reviewed.rglob('*')):
        if path.is_file():
            retain(stage,'share/licenses/'+label+'-upstream/'+path.relative_to(reviewed).as_posix(),
                   bounded(path,1024*1024))
    notices=stage/'share'/f'THIRD_PARTY_{label.upper()}_LICENSES.txt'
    run(['node',str(ROOT/'scripts/generate-third-party-notices.mjs'),str(metadata_path),str(source/'ana-vendor'),str(source),str(notices),root_name,str(destination)],source,environment)
    if not bounded(notices,16*1024*1024).strip():raise ValueError('release dependency notices are empty')
    destination.chmod(0o644);notices.chmod(0o644)
    return destination
