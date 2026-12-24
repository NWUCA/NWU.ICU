"""Check Git index blobs for private data without displaying the matched contents."""

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path, PurePosixPath

HOOK = b"""#!/bin/sh
# NWU.ICU privacy check. No machine-specific paths.
if [ ! -f scripts/check_privacy.py ]; then
    echo 'Privacy check unavailable on this branch. Restore scripts/check_privacy.py first.' >&2
    exit 1
fi
for python in python python3; do
    if "$python" -c 'import sys; sys.exit(sys.version_info < (3, 10))' 2>/dev/null; then
        exec "$python" scripts/check_privacy.py --staged
    fi
done
if command -v py >/dev/null 2>&1; then exec py -3 scripts/check_privacy.py --staged; fi
echo 'Privacy check requires Python 3.10 or later.' >&2
exit 1
"""

PRIVATE_FILE = re.compile(
    r'(?:.*\.env(?:\..*)?|\.npmrc(?:\..*)?|\.pgpass|id_(?:rsa|dsa|ecdsa|ed25519)(?:_sk)?|'
    r'docker-compose\.server\.ya?ml|.*\.(?:pem|key|ppk|p12|pfx|local\.md)|'
    r'.*\.(?:dump|backup|sql|sqlite3)(?:\..*)?)$'
)
BACKEND_DATA_DIRS = {
    'media',
    'resource-storage',
    'archive-cache',
    'guest-uploads',
    'backup',
    'sql',
    'staticfiles',
    'logs',
}
DEFAULT_AVATARS = {
    'backend/media/uploads/annoymous_avatar.jpg',
    'backend/media/uploads/default_avatar.jpg',
}
TOKEN = re.compile(
    r'(?<![\w-])(?:gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[\w]{30,}|(?:AKIA|ASIA)[A-Z0-9]{16}|'
    r'(?:sk-|glpat-|xox[baprs]-|npm_|pypi-)[\w-]{20,}|\d{7,12}:[\w-]{32,}|'
    r'eyJ[\w-]{10,}\.[\w-]{10,}\.[\w-]{12,})'
)
PATTERNS = {
    'personal path': re.compile(
        r'(?<![a-zA-Z0-9_/])(?:(?i:file):///?)?(?:[a-zA-Z]:[\\/]+|/mnt/[a-zA-Z]/|/(?:home|Users|root)/|'
        r'\\\\(?i:wsl(?:\.localhost|\$))\\)[\w.\u0080-\uffff-]+'
    ),
    'private key': re.compile(r'-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----'),
    'access token': TOKEN,
    'authorization header': re.compile(
        r"""(?i)\bauthorization['"]?\s*:\s*['"]?bearer +[\w.+/=-]{20,}"""
    ),
}
DATABASE_URL = re.compile(
    r'(?i)\b(?:postgres(?:ql)?|mysql|mariadb|mssql|mongodb|rediss?)(?:\+[\w.-]+)?://'
    r'[^:@/\s]*:([^@/\s]+)@'
)
JSON_KEY = re.compile(
    r'''(?i)"[\w.-]*(?:api[-_]?key|access[-_]?token|secret[-_]?key|auth[-_]?token|password)"'''
    r'''\s*:\s*"([^"]+)"'''
)
LITERAL = re.compile(
    r"""(?i)^\s*(?:export\s+)?(?:(?:let|const|var)\s+)?"""
    r"""(?P<name>[\w.-]*SECRET_KEY|PASSWORD|TOKEN|[\w./:-]*(?:_authToken|API_?KEY|"""
    r"""ACCESS_TOKEN|BOT_TOKEN|GITHUB_TOKEN|API_TOKEN|AUTH_TOKEN|CLIENT_SECRET|API_SECRET|APP_SECRET|"""
    r"""AWS_SECRET_ACCESS_KEY|_PASSWORD))"""
    r"""\s*(?::\s*str\s*)?[:=]\s*"""
    r"""(?:[rubf]{0,2}['"](?P<quoted>[^'"\r\n]+)['"]|(?P<plain>[^\s'"]+))"""
)
ENV_DEFAULT = re.compile(
    r"""(?:os\.getenv|os\.environ\.get|env|config)\(\s*[^,()\n]+,\s*"""
    r"""(?:default\s*=\s*)?['"]([^'"\r\n]+)['"]"""
)


def git(*args):
    return subprocess.check_output(['git', *args], stderr=subprocess.DEVNULL)


def install():
    result = subprocess.run(
        ['git', 'config', '--get', 'core.hooksPath'],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    if result.returncode != 1:
        sys.exit('Cannot install over a custom hooks path. See docs/privacy-check.md.')
    hook = Path(git('rev-parse', '--git-path', 'hooks/pre-commit').decode().strip())
    hook.parent.mkdir(parents=True, exist_ok=True)
    try:
        with hook.open('xb') as stream:
            stream.write(HOOK)
    except FileExistsError:
        if hook.is_symlink() or not hook.is_file() or hook.read_bytes() != HOOK:
            sys.exit('Existing pre-commit hook left unchanged. See docs/privacy-check.md.')
    hook.chmod(0o755)
    print('Privacy check installed for this repository.')


def private_path(path):
    relative = PurePosixPath(path.lower())
    if TOKEN.search(path):
        return True
    if {'.ssh', 'server-backups', 'deployment-records'}.intersection(relative.parts):
        return True
    if relative.parent.name == 'settings' and relative.name in ('production.py', 'development.py'):
        return True
    # Git leaves ignored files at the former backend root during an in-place upgrade.
    parts = relative.parts
    backend = parts[0] == 'backend'
    local = parts[1:] if backend else parts
    if local and local[0] in BACKEND_DATA_DIRS:
        return path not in DEFAULT_AVATARS
    if local == ('crontab',) or (
        len(local) == 2 and local[0] == 'data' and local[1].startswith('resource_directories.json')
    ):
        return True
    if relative.name.endswith('.zip') and not path.startswith('frontend/'):
        return True
    name = relative.name
    if str(relative) == 'backend/.env.test' or name == '.npmrc.example':
        return False
    if '.env' in name and name.endswith(('.example', '.sample')):
        return False
    return bool(PRIVATE_FILE.fullmatch(name))


def placeholder(value):
    if value in {'nwuicu_test_password', 'nwuicu_debug_password', 'debug_admin_change_me'}:
        return True
    return value.startswith(('${', '<')) or re.match(
        r'(?i)^\$[a-z_]\w*$|^(?:change[-_]me|replace[-_]|your[-_]|'
        r'(?:test|github-actions)-only-secret-key|'
        r'windows-[a-z]+-only-secret-key-change-)',
        value,
    )


def literal_secret(line, path):
    if any(len(m[1]) >= 16 and not placeholder(m[1]) for m in JSON_KEY.finditer(line)):
        return True
    # Rust types and raw string delimiters are not part of the secret.
    # Check literals and env defaults, not expressions such as password::rules().
    if path.endswith('.rs'):
        line = re.sub(
            r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:let(?:\s+mut)?|const|static)\s+"
            r"(\w+)(?:\s*:\s*(?:&(?:'static\s+)?str|String))?\s*=\s*(?:b?r#+(?=\"))?",
            r"\1 = ", line,
        )
    match = LITERAL.match(line)
    if not match:
        return False
    code = path.endswith(('.py', '.py.sample', '.ts', '.js', '.vue', '.tsx', '.jsx', '.rs'))
    value = match['quoted'] or match['plain']
    if code and not match['quoted']:
        default = ENV_DEFAULT.match(line, match.start('plain'))
        if not default:
            return False
        value = default[1]
    if placeholder(value):
        return False
    # Short dummy credentials are common in tests and CI service definitions.
    name = PurePosixPath(path).name
    if name.startswith('test_') or '.test.' in name or name in ('.env.test', 'ci.yml'):
        return len(value) >= (32 if match['name'].upper() == 'SECRET_KEY' else 20)
    secret_key = match['name'].upper().endswith('SECRET_KEY')
    if name.endswith('.py.sample') and (not match['quoted'] or not secret_key):
        return len(value) >= 20
    return len(value) >= 8 or secret_key


def inspect_blob(path, data):
    if data.startswith((b'\xff\xfe', b'\xfe\xff')):
        text = data.decode('utf-16', errors='replace')
    elif b'\0' in data[:8192]:
        return
    else:
        text = data.decode('utf-8-sig', errors='replace')
    for number, line in enumerate(text.splitlines(), 1):
        for label, pattern in PATTERNS.items():
            if pattern.search(line):
                yield number, label
        if any(not placeholder(m[1]) for m in DATABASE_URL.finditer(line)):
            yield number, 'database password'
        if literal_secret(line, path):
            yield number, 'hardcoded credential'


def index_entries(all_files):
    changed = None
    if not all_files:
        changed = set(git('diff', '--cached', '--name-only', '--diff-filter=ACMRT', '-z').split(b'\0'))
    for entry in git('ls-files', '--stage', '-z').split(b'\0'):
        if not entry:
            continue
        fields, name = entry.split(b'\t', 1)
        mode, oid, stage = fields.split()
        if stage != b'0':
            sys.exit('Resolve index conflicts before checking privacy.')
        if mode != b'160000' and (changed is None or name in changed):
            yield name.decode('utf-8', errors='replace'), oid


def check(all_files):
    blocked = False
    with subprocess.Popen(
        ['git', 'cat-file', '--batch'],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
    ) as process:
        for path, oid in index_entries(all_files):
            display = json.dumps(TOKEN.sub('[redacted]', path), ensure_ascii=False)
            if private_path(path):
                print(f'{display}: private filename', file=sys.stderr)
                blocked = True
                continue
            process.stdin.write(oid + b'\n')
            process.stdin.flush()
            header = process.stdout.readline().split()
            if len(header) != 3 or header[1] != b'blob':
                sys.exit('Unable to read staged file.')
            data = process.stdout.read(int(header[2]))
            if process.stdout.read(1) != b'\n':
                sys.exit('Incomplete Git object.')
            for line, label in inspect_blob(path, data):
                print(f'{display}:{line}: {label}', file=sys.stderr)
                blocked = True
        process.stdin.close()
        if process.wait():
            sys.exit('Git object check failed.')
    if blocked:
        sys.exit('Privacy check failed. Remove private data from the staged files before committing.')
    print('Privacy check passed.')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--staged', action='store_true', help='Check staged changes (default)')
    mode.add_argument('--all', action='store_true', help='Check every indexed file')
    mode.add_argument('--install', action='store_true', help='Install a local pre-commit hook')
    args = parser.parse_args()
    if git('rev-parse', '--show-prefix').strip():
        sys.exit('Run the privacy check from the repository root.')
    if args.install:
        install()
    else:
        check(args.all)


if __name__ == '__main__':
    try:
        main()
    except (OSError, subprocess.CalledProcessError):
        sys.exit('Privacy check could not run. Verify Git and repository permissions.')
