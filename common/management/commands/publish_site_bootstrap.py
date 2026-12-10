import hashlib
import os
import tempfile
from pathlib import Path

from django.conf import settings
from django.core.management.base import BaseCommand

from common.site_config import render_site_config_bootstrap


class Command(BaseCommand):
    help = 'Publish the escaped public site configuration to STATIC_ROOT and print its SHA-256.'
    requires_system_checks = []

    def handle(self, *args, **options):
        content = render_site_config_bootstrap().encode('utf-8')
        digest = hashlib.sha256(content).hexdigest()
        directory = Path(settings.STATIC_ROOT) / '.site-bootstrap'
        directory.mkdir(mode=0o755, exist_ok=True, parents=True)
        target = directory / f'{digest}.html'
        temporary = None
        try:
            with tempfile.NamedTemporaryFile(dir=directory, delete=False) as output:
                temporary = Path(output.name)
                output.write(content)
            temporary.chmod(0o644)
            os.replace(temporary, target)
        finally:
            if temporary is not None:
                temporary.unlink(missing_ok=True)
        return digest
