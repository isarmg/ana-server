"""Host-side operations shared by installation, upgrade and maintenance."""
from contextlib import contextmanager
import fcntl
import getpass
import grp
import hashlib
import os
from pathlib import Path
import pwd
import selectors
import signal
import stat
import subprocess
import sys
import time
import uuid

import package

MAX_OUTPUT = 1024 * 1024


def require_root():
    if os.geteuid()!=0:raise ValueError('operating-system maintenance requires root')

def credential_input():
    value=(getpass.getpass('Administrator password: ').encode('utf-8')+b'\n'
           if sys.stdin.isatty() else sys.stdin.buffer.read(4097))
    if len(value)>4096:raise ValueError('credential input exceeds its bound')
    return value

def safe_path(path):
    value=str(path)
    if len(os.fsencode(value))>4096 or any(ord(character)<32 or ord(character)==127 for character in value):
        raise ValueError('installation and writable paths cannot contain control characters')
    return path

@contextmanager
def atomic_writer(path, mode=0o600, owner=None):
    path = Path(path)
    temporary = path.with_name('.state-atomic-' + str(uuid.uuid4()))
    descriptor = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, mode)
    try:
        with os.fdopen(descriptor, 'wb') as stream:
            os.fchmod(descriptor, mode)
            if owner is not None:
                os.fchown(descriptor, *owner)
            yield stream
            stream.flush()
            os.fsync(descriptor)
        os.replace(temporary, path)
    except BaseException:
        temporary.unlink(missing_ok=True)
        raise
    descriptor = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        os.fsync(descriptor)
    finally:
        os.close(descriptor)

def atomic(path, value, mode=0o600, owner=None):
    with atomic_writer(path, mode, owner) as stream:
        stream.write(value)

def directory(path, mode, owner=None):
    path = safe_path(Path(path))
    if path.is_symlink(): raise ValueError('directory must not be a symlink')
    path.mkdir(parents=True, exist_ok=True)
    package.private_chain(path.absolute())
    if not path.is_dir(): raise ValueError('directory path has another file type')
    information=path.lstat()
    allowed={os.geteuid()} if owner is None else {os.geteuid(),owner[0]}
    if information.st_uid not in allowed:raise ValueError('directory ownership differs from the installation authority')
    path.chmod(mode)
    if owner: os.chown(path, *owner)

def process(command, *, input=None, identity=None, pass_fds=(), timeout=120):
    pending = memoryview(b'' if input is None else input)
    arguments = {
        'stdin': subprocess.PIPE if input is not None else subprocess.DEVNULL,
        'stdout': subprocess.PIPE,
        'stderr': subprocess.PIPE,
        'env': {'PATH': '/usr/sbin:/usr/bin:/sbin:/bin', 'LANG': 'C.UTF-8', 'TZ': 'UTC'},
        'pass_fds': pass_fds,
        'start_new_session': True,
    }
    if identity and os.geteuid() == 0 and identity != (os.geteuid(), os.getegid()):
        arguments.update(user=identity[0], group=identity[1], extra_groups=[])
    child = subprocess.Popen(command, **arguments)
    stdout, stderr = bytearray(), bytearray()
    deadline = time.monotonic() + timeout
    try:
        with selectors.DefaultSelector() as poll:
            for stream, output in ((child.stdout, stdout), (child.stderr, stderr)):
                os.set_blocking(stream.fileno(), False)
                poll.register(stream, selectors.EVENT_READ, output)
            if child.stdin is not None:
                if pending:
                    os.set_blocking(child.stdin.fileno(), False)
                    poll.register(child.stdin, selectors.EVENT_WRITE)
                else:
                    child.stdin.close()
            # A helper may produce output before reading all of its input.
            # Pump every pipe under the same deadline.
            while poll.get_map():
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise TimeoutError('maintenance subprocess exceeded its time bound')
                for key, event in poll.select(remaining):
                    try:
                        if event == selectors.EVENT_WRITE:
                            sent = os.write(key.fd, pending[:16384])
                            pending = pending[sent:]
                            if not pending:
                                poll.unregister(key.fileobj)
                                key.fileobj.close()
                        else:
                            chunk = os.read(key.fd, 16384)
                            if not chunk:
                                poll.unregister(key.fileobj)
                            else:
                                key.data.extend(chunk)
                                if len(key.data) > MAX_OUTPUT:
                                    raise ValueError('maintenance output exceeds its byte bound')
                    except BlockingIOError:
                        continue
        if child.wait(timeout=max(.001, deadline - time.monotonic())) != 0:
            raise ValueError('maintenance subprocess failed')
        return bytes(stdout)
    except BaseException:
        try:
            os.killpg(child.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        raise
    finally:
        if child.poll() is None:
            child.kill()
        child.wait()
        for stream in (child.stdin, child.stdout, child.stderr):
            if stream is not None:
                stream.close()

def sealed_setup(path, expected, arguments, identity, input=None, timeout=120, tool_lock_fd=None):
    descriptor=os.open(path,os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK)
    try:
        current=os.fstat(descriptor)
        if current.st_nlink!=1 or not stat.S_ISREG(current.st_mode) or stat.S_IMODE(current.st_mode)!=0o755:
            raise ValueError('setup is not one regular executable with exact declared mode')
        hash=hashlib.sha256();total=0
        while True:
            chunk=os.read(descriptor,1024*1024)
            if not chunk:break
            total+=len(chunk)
            if total>package.MAX_FILE_BYTES:raise ValueError('setup exceeds its byte bound')
            hash.update(chunk)
        after=os.fstat(descriptor)
        named=Path(path).lstat()
        fields=('st_dev','st_ino','st_uid','st_gid','st_mode','st_nlink','st_size','st_mtime_ns','st_ctime_ns')
        if not all(getattr(current, f) == getattr(after, f) == getattr(named, f) for f in fields):
            raise ValueError('setup identity changed')
        if hash.hexdigest()!=expected: raise ValueError('sealed setup digest mismatch')
        # The installed/staged executable is root-owned and its parents are not writable by the service identity.
        fds=(descriptor,) if tool_lock_fd is None else (descriptor,tool_lock_fd)
        if tool_lock_fd is not None:
            arguments=[*arguments,'--tool-lock-fd',str(tool_lock_fd)]
        return process([f'/proc/self/fd/{descriptor}',*arguments],identity=identity,pass_fds=fds,input=input,
                       timeout=timeout)
    finally: os.close(descriptor)

class ServiceIdentityError(ValueError):
    pass


def service_identity(product, *, create=True):
    account='isarmg-'+product
    message=(f'Service account {account} must use its matching non-root primary group and no supplementary groups. '
             'Grant shared-directory access using the service UID ACL or primary group; correct existing memberships manually.')
    try: entry=pwd.getpwnam(account)
    except KeyError:
        if not create:raise ServiceIdentityError(message) from None
        process(['/usr/sbin/useradd','--system','--user-group','--home-dir','/nonexistent','--no-create-home','--shell','/usr/sbin/nologin',account])
        entry=pwd.getpwnam(account)
    try:
        group=grp.getgrnam(account)
        groups=os.getgrouplist(account,entry.pw_gid)
    except (KeyError,OSError):raise ServiceIdentityError(message) from None
    if entry.pw_uid==0 or entry.pw_gid==0 or group.gr_gid!=entry.pw_gid or set(groups)!={entry.pw_gid}:
        raise ServiceIdentityError(message)
    return (entry.pw_uid,entry.pw_gid)

def kernel_exfat(device):
    # Match the actual device number, not a mount path, label or extension.
    number=f'{os.major(device)}:{os.minor(device)}'.encode()
    with open('/proc/self/mountinfo','rb') as mounts:
        return any(line.split()[2]==number and line.partition(b' - ')[2].startswith(b'exfat ')
                   for line in mounts)

def verify_external_media(report,identity,*,require_lock=False):
    """Require a pre-created exFAT root; never grant it staging authority."""
    business=report['business_paths']
    if len(business)!=1:return None
    root=Path(business[0])
    media=package.private_chain(root).lstat() if root.exists() else None
    if media and media.st_dev!=root.parent.lstat().st_dev and kernel_exfat(media.st_dev):
        raise ServiceIdentityError('Use a dedicated storage_dir below the exFAT mount point so its sibling lock is on the same device.')
    if root.is_relative_to(Path(report['data_dir'])):return None
    parent=package.private_chain(root.parent).lstat()
    if not kernel_exfat(parent.st_dev):return None
    lock=root.with_name(f'.{root.name}.ana-server.lock')
    if {'path':str(lock),'kind':'file'} not in report['runtime_locks']:
        raise ValueError('exFAT storage requires its declared sibling lock')
    if media is None:
        raise ServiceIdentityError('Pre-create a dedicated storage_dir on the exFAT media volume before installation.')
    if media.st_dev!=parent.st_dev or any((item.st_uid,item.st_gid)!=identity
            or stat.S_IMODE(item.st_mode) not in (0o700,0o770) for item in (parent,media)):
        raise ServiceIdentityError('exFAT storage_dir and parent must share the service UID, private GID and directory mode 0700 or 0770.')
    if require_lock or os.path.lexists(lock):
        info=lock.lstat()
        if (not stat.S_ISREG(info.st_mode) or info.st_nlink!=1 or info.st_dev!=media.st_dev
                or (info.st_uid,info.st_gid)!=identity or stat.S_IMODE(info.st_mode) not in (0o600,0o660)):
            raise ServiceIdentityError('The exFAT media lock requires service UID, private GID and mode 0600 or 0660.')
    uid,gid=identity
    account='isarmg-'+report['product']
    message='exFAT media requires a private service account and primary group with no other members.'
    try:
        group=grp.getgrgid(gid)
        if (group.gr_name!=account or set(group.gr_mem)-{account}
                or any(entry.gr_gid==gid and (entry.gr_name!=account or set(entry.gr_mem)-{account})
                       for entry in grp.getgrall())
                or any(entry.pw_name!=account and (entry.pw_uid==uid or entry.pw_gid==gid)
                       for entry in pwd.getpwall())):
            raise ServiceIdentityError(message)
    except (KeyError,OSError):raise ServiceIdentityError(message) from None
    return root

def controlled_chain(path):
    for parent in (Path(path),*Path(path).parents):
        if not parent.exists():continue
        metadata=parent.lstat()
        if not stat.S_ISDIR(metadata.st_mode) or stat.S_ISLNK(metadata.st_mode) or metadata.st_uid!=0 or metadata.st_mode&0o022:
            raise ValueError('installation directories must have a root-controlled parent chain')

def coordinator_lock(root, *, create=False):
    maintenance=package.private_chain(Path(root)/'maintenance')
    information=maintenance.lstat()
    if information.st_uid!=os.geteuid() or stat.S_IMODE(information.st_mode)!=0o700:
        raise ValueError('tool maintenance must be private to the administrator')
    path=maintenance/'tool.lock'
    descriptor=os.open(path,os.O_RDWR|os.O_NOFOLLOW|os.O_NONBLOCK|(os.O_CREAT if create else 0),0o600)
    try:
        def verify():
            opened=os.fstat(descriptor);named=path.lstat()
            fields=('st_dev','st_ino','st_uid','st_gid','st_mode','st_nlink')
            if not stat.S_ISREG(opened.st_mode) or opened.st_nlink!=1 or opened.st_uid!=os.geteuid() or stat.S_IMODE(opened.st_mode)!=0o600 or any(getattr(opened,name)!=getattr(named,name) for name in fields):
                raise ValueError('tool lock is not the exact private administrator-owned inode')
        verify()
        fcntl.flock(descriptor,fcntl.LOCK_EX|fcntl.LOCK_NB)
        verify()
        return descriptor
    except BaseException:
        os.close(descriptor)
        raise
