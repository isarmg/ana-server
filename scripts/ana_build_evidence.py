"""Read and seal the inputs to exactly one Ana Server release build."""

from contextlib import contextmanager
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import secrets
import stat

MAX_PAYLOAD_BYTES = 512 * 1024 * 1024
MAX_METADATA_BYTES = 16 * 1024 * 1024
_DIRECTORY = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
_FILE = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC


@dataclass(frozen=True)
class _FileState:
    device: int
    inode: int
    mode: int
    links: int
    owner: int
    group: int
    size: int
    modified: int
    changed: int

    @classmethod
    def capture(cls, value):
        return cls(value.st_dev, value.st_ino, value.st_mode, value.st_nlink,
                   value.st_uid, value.st_gid, value.st_size,
                   value.st_mtime_ns, value.st_ctime_ns)


@contextmanager
def physical_directory(path):
    path = Path(path)
    if path.anchor != '/' or '..' in path.parts:
        raise ValueError('build inputs must use physical absolute paths')
    current = os.open('/', _DIRECTORY)
    try:
        for component in path.parts[1:]:
            following = os.open(component, _DIRECTORY, dir_fd=current)
            os.close(current)
            current = following
        yield current
    finally:
        os.close(current)


@contextmanager
def _artifact(path, maximum, *, single_link, executable=False):
    path = Path(path)
    with physical_directory(path.parent) as directory:
        with os.fdopen(os.open(path.name, _FILE, dir_fd=directory), 'rb') as stream:
            before = _FileState.capture(os.fstat(stream.fileno()))
            if (not stat.S_ISREG(before.mode) or before.size > maximum
                    or (single_link and before.links != 1)
                    or (executable and not before.mode & 0o111)):
                raise ValueError(f'invalid Ana build artifact: {path.name}')
            yield stream, before.size
            if before != _FileState.capture(os.fstat(stream.fileno())):
                raise ValueError(f'build artifact changed while reading: {path.name}')
            # Reopen the original parent by name to detect replaced parents as well as files.
            with physical_directory(path.parent) as named_parent:
                named = os.stat(path.name, dir_fd=named_parent, follow_symlinks=False)
                if before != _FileState.capture(named):
                    raise ValueError(f'build artifact was replaced while reading: {path.name}')


def read_artifact(path, maximum=MAX_METADATA_BYTES):
    with _artifact(path, maximum, single_link=True) as (stream, expected):
        value = stream.read(maximum + 1)
        if len(value) != expected:
            raise ValueError('Ana build artifact length changed')
    return value


def parse_metadata(data):
    def unique(pairs):
        result = {}
        for key, value in pairs:
            if key in result:
                raise ValueError(f'duplicate Ana build metadata field: {key}')
            result[key] = value
        return result

    def invalid(value):
        raise ValueError(f'invalid Ana build metadata number: {value}')

    return json.loads(data, object_pairs_hook=unique, parse_constant=invalid)


def verify_embedding(binary, distribution, outputs, inventory, inventory_digest, lifecycle, lifecycle_digest):
    # Cargo may hard-link its own output to the hashed deps binary. For that
    # executable require a stable descriptor/inode but allow its original link count.
    with _artifact(binary, MAX_PAYLOAD_BYTES, single_link=False, executable=True) as (stream, size):
        if not size:
            raise ValueError('empty Ana server executable')
        # Read a bounded snapshot. A mutable mmap can SIGBUS if the build output
        # is truncated and makes the checked bytes change beneath a search.
        data = stream.read(MAX_PAYLOAD_BYTES + 1)
        if len(data) != size:
            raise ValueError('Ana server executable length changed')
        if inventory not in data or inventory_digest.encode('ascii') not in data:
            raise ValueError('Ana server executable omitted its compiled Web inventory')
        if lifecycle not in data or lifecycle_digest.encode('ascii') not in data:
            raise ValueError('Ana server executable omitted its compiled lifecycle digest')
        for path, expected in outputs.items():
            relative = Path(path)
            if relative.is_absolute() or '..' in relative.parts or relative.as_posix() != path:
                raise ValueError('invalid embedded Ana asset path')
            content = read_artifact(distribution / relative, MAX_PAYLOAD_BYTES)
            if hashlib.sha256(content).hexdigest() != expected or content not in data:
                raise ValueError(f'Ana server executable omitted exact Web bytes: {path}')
        return hashlib.sha256(data).hexdigest()


def write_receipt(destination, receipt):
    with physical_directory(destination.parent) as directory:
        name = '.ana-build-' + secrets.token_hex(16)
        flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC
        fd = os.open(name, flags, 0o600, dir_fd=directory)
        try:
            with os.fdopen(fd, 'wb') as temporary:
                temporary.write(json.dumps(receipt, separators=(',', ':')).encode())
                temporary.flush()
                os.fsync(temporary.fileno())
            os.replace(name, destination.name, src_dir_fd=directory, dst_dir_fd=directory)
            os.fsync(directory)
        finally:
            try:
                os.unlink(name, dir_fd=directory)
            except FileNotFoundError:
                pass
