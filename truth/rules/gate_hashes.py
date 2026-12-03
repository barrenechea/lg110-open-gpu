import hashlib, os


def sha256(path):
    """Returns the sha256 hex digest of a file."""
    h = hashlib.sha256()
    with open(path, 'rb') as f:
        for block in iter(lambda: f.read(1 << 20), b''): h.update(block)
    return h.hexdigest()


def blob_entry(path):
    """Returns the git mode and blob id a file would have in a commit."""
    if os.path.islink(path):
        mode, data = '120000', os.readlink(path).encode()
    else:
        mode, data = ('100755' if os.lstat(path).st_mode & 0o100 else '100644'), open(path, 'rb').read()
    return mode, hashlib.sha1(b'blob %d\0' % len(data) + data).hexdigest()
