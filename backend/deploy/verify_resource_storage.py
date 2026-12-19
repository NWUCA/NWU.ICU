"""Read one published file as the UID/GID shared by the app and gateway reader."""

import os
import stat
import subprocess
import sys
from pathlib import Path


def probe():
    root = Path(os.environ['RESOURCE_STORAGE_HOST_PATH'])
    if not root.is_absolute() or root == Path('/') or Path(os.path.realpath(root)) != root:
        raise RuntimeError('Expected an absolute, physical resource directory.')
    path = os.environ.get('RESOURCE_TEST_PATH', '')
    parts = path.split('/')[1:]
    if (path and not path.startswith('/')) or any(
        not part
        or part.startswith('.')
        or part.casefold() == 'readme.md'
        or part.endswith((' ', '.'))
        or ':' in part
        or '\\' in part
        or not part.isprintable()
        for part in parts
    ):
        raise RuntimeError('Set RESOURCE_TEST_PATH to a published file under the resource root.')

    uid, gid = int(os.environ['UPLOAD_UID']), int(os.environ['UPLOAD_GID'])
    if min(uid, gid) <= 0:
        raise RuntimeError('Expected non-root UPLOAD_UID and UPLOAD_GID.')
    # Bind mounts do not require access to ancestors outside the resource root.
    os.chdir(root)
    if os.geteuid() == 0:
        os.setgroups([])
        os.setgid(gid)
        os.setuid(uid)
    elif (os.geteuid(), os.getegid()) != (uid, gid):
        raise RuntimeError('Run the resource probe as root or the configured application user.')
    if not os.access('.', os.R_OK | os.W_OK | os.X_OK):
        raise RuntimeError('The application needs read, write and search access to the resource root.')

    if not path:
        with os.scandir('.') as entries:
            for entry in entries:
                if entry.name != '.nwuicu-management' or not entry.is_dir(follow_symlinks=False):
                    raise RuntimeError('Set RESOURCE_TEST_PATH for a nonempty resource directory.')
        print('Empty resource directory verified. No published file to sample.', file=sys.stderr)
        return

    # Descend one component at a time without following aliases or listing other files.
    for part in parts[:-1]:
        directory = os.open(part, os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            os.fchdir(directory)
        finally:
            os.close(directory)
    name = parts[-1]
    if not stat.S_ISREG(os.stat(name, follow_symlinks=False).st_mode):
        raise RuntimeError('RESOURCE_TEST_PATH must identify a regular file.')
    fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        if not stat.S_ISREG(os.fstat(fd).st_mode) or not os.read(fd, 1):
            raise RuntimeError('Expected a readable, nonempty resource file.')
    finally:
        os.close(fd)


def verify_resource_storage(config):
    # verify_storage already compares all target binds and modes with the known-good web.
    root = os.environ['RESOURCE_STORAGE_HOST_PATH']
    mounts = config['services']['web']['volumes']
    sources = [m['source'] for m in mounts if m['target'] == '/resource-storage']
    if sources != [str(Path(root))]:
        raise RuntimeError('RESOURCE_STORAGE_HOST_PATH differs from the verified web mount.')
    # Keep the credential change local to this probe, even when called by rollback checks.
    keys = ('RESOURCE_STORAGE_HOST_PATH', 'RESOURCE_TEST_PATH', 'UPLOAD_UID', 'UPLOAD_GID')
    try:
        result = subprocess.run(
            [sys.executable, '-I', '-B', str(Path(__file__).resolve())],
            env={key: os.environ[key] for key in keys if key in os.environ},
            capture_output=True,
            text=True,
            timeout=15,
        )
    except subprocess.TimeoutExpired:
        raise RuntimeError('Resource storage probe timed out.') from None
    if result.returncode:
        raise RuntimeError(result.stderr.strip() or 'Resource storage probe failed.')
    if result.stderr:
        print(result.stderr, end='', file=sys.stderr)


if __name__ == '__main__':
    try:
        probe()
    except RuntimeError as error:
        sys.exit(str(error))
    except (KeyError, ValueError, OSError, OverflowError):
        sys.exit('Check the resource directory, upload UID/GID and access to RESOURCE_TEST_PATH.')
