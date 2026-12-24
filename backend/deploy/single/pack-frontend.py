#!/usr/bin/env python3
"""Create a static release on the build machine; verify it again on the host."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile


PUBLIC_POLICY = "script-src 'self';"
ADMIN_POLICY = "script-src 'self' moz-extension: chrome-extension:;"
ROOT_FILES = {'index.html', 'startup.css', 'resource-entry.js', 'resource-entry.css', 'favicon.ico', 'favicon.png'}
ASSET = re.compile(r'assets/[\w.-]+\.(?:css|js|png|webp|jpg|jpeg|gif|ico|svg|woff2?|ttf|wasm)')
MANIFEST = 'release.json'


def sha(path):
    with path.open('rb') as handle:
        return hashlib.file_digest(handle, 'sha256').hexdigest()


def files(root, *, packed):
    """Only publish known public build outputs. Do not follow links from a staging tree."""
    if root.is_symlink() or not root.is_dir():
        raise ValueError('expected a real dist directory')
    for path in sorted(root.iterdir()):
        if path.name == 'assets' and path.is_dir() and not path.is_symlink():
            for asset in sorted(path.iterdir()):
                name = asset.relative_to(root).as_posix()
                if asset.is_symlink() or not asset.is_file() or asset.name.startswith('.') or not ASSET.fullmatch(name):
                    raise ValueError(f'unexpected asset: {name}')
                yield name
            continue
        if path.is_symlink() or not path.is_file():
            raise ValueError(f'unexpected entry: {path.name}')
        if packed and path.name == MANIFEST:
            continue
        if path.name not in ROOT_FILES and not (packed and path.name == 'manage.html'):
            raise ValueError(f'unexpected file: {path.name}')
        yield path.name


def validate_entry(root, commit):
    html = (root / 'index.html').read_text(encoding='utf-8')
    if html.count(PUBLIC_POLICY) != 1 or ADMIN_POLICY in html:
        raise ValueError('unexpected public CSP')
    if (root / 'manage.html').read_text(encoding='utf-8') != html.replace(PUBLIC_POLICY, ADMIN_POLICY):
        raise ValueError('unexpected management CSP')
    scripts = re.findall(r'<script\b[^>]*\bsrc="([^"]+)"', html)
    styles = re.findall(r'<link\b[^>]*rel="stylesheet"[^>]*href="([^"]+)"', html)
    styles = [name for name in styles if name != '/startup.css']
    if not scripts or not styles:
        raise ValueError('missing frontend entries')
    for name in scripts + styles:
        if not name.startswith('/assets/') or not ASSET.fullmatch(name[1:]) or not (root / name[1:]).is_file():
            raise ValueError('invalid frontend entry')
    js = ''.join(f'import "{name}";\n' for name in scripts)
    css = ''.join(f'@import url("{name}");\n' for name in styles)
    if js != (root / 'resource-entry.js').read_text() or css != (root / 'resource-entry.css').read_text():
        raise ValueError('resource document and SPA entries differ')
    # Check reachable entry scripts, never arbitrary lazy chunks or stale assets.
    hits = sum((root / name[1:]).read_bytes().count(commit.encode('ascii')) for name in scripts)
    if hits < 2:
        raise ValueError('expected FRONTEND_COMMIT and BACKEND_COMMIT in the application entry')


def manifest(root, commit):
    digests = {name: sha(root / name) for name in files(root, packed=True)}
    if not ROOT_FILES.issubset(digests):
        raise ValueError('incomplete frontend build')
    validate_entry(root, commit)
    obj = {'commit': commit, 'files': digests}
    return (json.dumps(obj, sort_keys=True, indent=2) + '\n').encode('utf-8')


def verify(root, commit, expected=None):
    content = manifest(root, commit)
    if (root / MANIFEST).read_bytes() != content:
        raise ValueError('frontend manifest mismatch')
    digest = hashlib.sha256(content).hexdigest()
    if expected is not None and digest != expected:
        raise ValueError('untrusted frontend manifest digest')
    return digest


def pack(source, output, commit):
    if output.exists() or output.is_symlink():
        raise ValueError('output already exists')
    if source.resolve() in output.resolve().parents:
        raise ValueError('output inside source')
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        dist = Path(tmp) / 'dist'
        dist.mkdir()
        (dist / 'assets').mkdir()
        for name in files(source, packed=False):
            shutil.copyfile(source / name, dist / name)
        # Without SSI, the SPA reads the current site's public /api/site-config/.
        index = dist / 'index.html'
        html = index.read_text(encoding='utf-8').replace('<!--# include virtual="/_site/bootstrap" -->', '')
        index.write_text(html, encoding='utf-8')
        (dist / 'manage.html').write_text(html.replace(PUBLIC_POLICY, ADMIN_POLICY), encoding='utf-8')
        (dist / MANIFEST).write_bytes(manifest(dist, commit))
        digest = verify(dist, commit)
        for path in dist.rglob('*'):
            path.chmod(0o755 if path.is_dir() else 0o644)
        dist.chmod(0o755)
        dist.rename(output)
        return digest


def docker(*args):
    return subprocess.check_output(['docker', *args], text=True).strip()


def from_gateway(gateway, backend, output, commit):
    for ref in (gateway, backend):
        if not re.fullmatch(r'[\w./:-]+@sha256:[0-9a-f]{64}', ref or ''):
            raise ValueError('both images must be pinned by digest')
    labels = json.loads(docker('image', 'inspect', '--format', '{{json .Config.Labels}}', gateway))
    if not labels or any(labels.get(key) != value for key, value in (
        ('org.opencontainers.image.revision', commit),
        ('io.nwuicu.backend-commit', commit),
        ('io.nwuicu.backend-image', backend),
    )):
        raise ValueError('gateway/backend pairing mismatch')
    with tempfile.TemporaryDirectory() as tmp:
        source = Path(tmp) / 'dist'
        cid = docker('create', '--pull=never', '--network=none', gateway)
        try:
            docker('cp', f'{cid}:/usr/share/nginx/html', str(source))
        finally:
            docker('rm', cid)
        # The Nginx base image includes a default error document unrelated to Vue.
        (source / '50x.html').unlink(missing_ok=True)
        return pack(source, output, commit)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--commit', required=True)
    src = parser.add_mutually_exclusive_group(required=True)
    src.add_argument('--dist', type=Path)
    src.add_argument('--gateway')
    src.add_argument('--verify', type=Path)
    parser.add_argument('--backend')
    parser.add_argument('--output', type=Path)
    parser.add_argument('--sha256')
    args = parser.parse_args()
    if not re.fullmatch('[0-9a-f]{40}', args.commit):
        parser.error('expected full lowercase commit SHA')
    if bool(args.output) == bool(args.verify) or (args.sha256 is not None and not args.verify):
        parser.error('use --output when packing and --sha256 only with --verify')
    if bool(args.backend) != bool(args.gateway):
        parser.error('use --gateway and --backend together')
    try:
        if args.verify:
            print(verify(args.verify, args.commit, args.sha256))
        elif args.gateway:
            print(from_gateway(args.gateway, args.backend, args.output, args.commit))
        else:
            print(pack(args.dist, args.output, args.commit))
    except (OSError, ValueError, subprocess.CalledProcessError) as exc:
        parser.error(str(exc))


if __name__ == '__main__':
    main()
