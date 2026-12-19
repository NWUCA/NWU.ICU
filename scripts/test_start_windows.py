"""Exercise the Windows launcher in a temporary checkout with no Docker access."""

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

LAUNCHER = Path(__file__).resolve().parents[1] / 'backend/scripts/start-windows.ps1'
HARNESS = r"""
$ErrorActionPreference = 'Stop'
function docker {
    $global:LASTEXITCODE = 0
    if ($args -contains 'config') {
        $mounts = foreach ($item in @{'media'='/app/media'; 'data'='/app/data';
                                      'resource-storage'='/resource-storage'}.GetEnumerator()) {
            $base = if ($item.Key -eq $env:WRONG_MOUNT) { 'backend' } else { '.' }
            $source = [IO.Path]::GetFullPath((Join-Path $PWD $base $item.Key))
            @{type='bind'; target=$item.Value; source=$source}
        }
        @{services=@{web=@{volumes=$mounts; environment=@{fixture='do-not-print'}}}} |
            ConvertTo-Json -Depth 8
    } elseif ($args -contains 'up') {
        Write-Output 'stub-started'
    } else {
        throw 'Unexpected Docker command'
    }
}
& ./backend/scripts/start-windows.ps1 -SkipFrontend
"""


@unittest.skipUnless(shutil.which('pwsh'), 'PowerShell 7 required')
class WindowsStartupTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        (self.root / 'backend/scripts').mkdir(parents=True)
        (self.root / 'frontend').mkdir()
        shutil.copy(LAUNCHER, self.root / 'backend/scripts')
        for folder in ('backend', 'frontend'):
            (self.root / folder / '.env.windows.example').write_text('DEBUG=True\n')

    def launch(self, wrong='', confirm=False, blocked=False):
        command = HARNESS.rstrip() + (' -ConfirmMigratedStorage' if confirm else '')
        result = subprocess.run(
            ['pwsh', '-NoProfile', '-NonInteractive', '-Command', command],
            cwd=self.root,
            env={**os.environ, 'WRONG_MOUNT': wrong},
            capture_output=True,
            encoding='utf-8',
        )
        output = result.stdout + result.stderr
        self.assertNotIn('do-not-print', output)
        if blocked:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn('Legacy', output)
            self.assertNotIn('stub-started', output)
            self.assertFalse((self.root / 'backend/.env.windows').exists())
            self.assertFalse((self.root / 'frontend/.env.windows.local').exists())
        else:
            self.assertEqual(result.returncode, 0, output)
            self.assertIn('stub-started', output)

    def test_fresh_checkout(self):
        self.launch()

    def test_legacy_environment_requires_explicit_configuration(self):
        (self.root / '.env.windows').write_text('DEBUG=True\n')
        self.launch(blocked=True)

    def test_mount_mismatch_stops_before_writes_and_reuse_succeeds(self):
        source = 'export MEDIA_STORAGE_HOST_PATH=../media\n'
        (self.root / 'backend/.env').write_text(source)
        folders = ('media', 'data', 'resource-storage')
        for folder in folders:
            (self.root / folder).mkdir()
        for folder in folders:
            with self.subTest(folder=folder):
                self.launch(wrong=folder, blocked=True)
        self.launch()
        active = (self.root / 'backend/.env.windows').read_text()
        self.assertIn('export MEDIA_STORAGE_HOST_PATH=../media', active.splitlines())
        self.assertIn('ENV_FILE=.env.windows', active.splitlines())
        self.assertEqual(active.count('MEDIA_STORAGE_HOST_PATH'), 1)

    def test_explicit_confirmation_after_storage_migration(self):
        (self.root / 'media').mkdir()
        (self.root / 'backend/.env.windows').write_text('DEBUG=True\n')
        self.launch(wrong='media', confirm=True)


if __name__ == '__main__':
    unittest.main()
