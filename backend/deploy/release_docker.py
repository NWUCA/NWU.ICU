"""Read Docker state without logging configuration, CLI errors or environment data."""

import json
import os
import subprocess
from pathlib import Path


def docker(*args: str) -> str:
    try:
        result = subprocess.run(
            ['docker', *args], capture_output=True, text=True, check=True, timeout=30
        )
    except (OSError, subprocess.SubprocessError, UnicodeError):
        raise RuntimeError('Docker command failed or timed out.') from None
    return result.stdout.strip()


def dc(*args: str) -> str:
    env_file = os.environ.get('ENV_FILE', '')
    if not Path(env_file).is_absolute() or not Path(env_file).is_file():
        raise RuntimeError('Provide an absolute production ENV_FILE.')
    return docker(
        'compose',
        '--env-file',
        env_file,
        '-f',
        'docker-compose.production.yaml',
        '-f',
        '../docker-compose.server.yaml',
        *args,
    )


def inspect_containers(*names: str) -> list[dict]:
    if not names or any(not name or name.startswith('-') for name in names):
        raise RuntimeError('Missing or invalid container reference.')
    containers = json.loads(docker('inspect', '--type', 'container', *names))
    if not isinstance(containers, list) or len(containers) != len(names):
        raise RuntimeError('Unexpected container count.')
    return containers
