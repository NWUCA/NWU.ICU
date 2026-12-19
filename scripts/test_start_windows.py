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
$targets = @{'media'='/app/media'; 'data'='/app/data'; 'resource-storage'='/resource-storage'}
function docker {
    $global:LASTEXITCODE = 0
    if ($env:FAIL_STEP -and $args -contains $env:FAIL_STEP) {
        $global:LASTEXITCODE = 1
        return
    }
    if ($args -contains 'config') {
        $candidate = $args[[array]::IndexOf($args, '--env-file') + 1]
        if ($candidate -ne $env:ENV_FILE -or
            !(Select-String -LiteralPath $candidate -Pattern '^RESOURCE_STORAGE_HOST_PATH=' -Quiet)) {
            throw 'Check the resolved settings before startup'
        }
        $mounts = foreach ($item in $targets.GetEnumerator()) {
            $base = if ($item.Key -eq $env:WRONG_MOUNT -or $env:OLD_WEB) { 'backend' } else { '.' }
            $source = [IO.Path]::GetFullPath((Join-Path $PWD $base $item.Key))
            @{type='bind'; target=$item.Value; source=$source}
        }
        @{volumes=@{pgdata=@{name='campus_pgdata'}}
          services=@{web=@{volumes=$mounts; environment=@{fixture='do-not-print'}}}} |
            ConvertTo-Json -Depth 8
    } elseif ($args -contains 'ps') {
        if ($args -notcontains '--all' -or $args -notcontains 'web' -or
            $args -notcontains '--env-file') { throw 'Must check stopped web containers too' }
        if ($env:OLD_WEB) { 'existing-web' }
    } elseif ($args -contains 'inspect') {
        if ($args -notcontains 'existing-web') { throw 'Unexpected container' }
        $mounts = foreach ($item in $targets.GetEnumerator()) {
            $base = if ($item.Key -eq $env:OLD_WEB) { 'other-checkout' } else { 'backend' }
            $source = [IO.Path]::GetFullPath((Join-Path $PWD $base $item.Key))
            if ($IsWindows -and $env:OLD_WEB -eq 'translated') {
                $source = $source.Replace('\', '/') -replace '^([A-Z]):/', '/run/desktop/mnt/host/$1/'
            }
            @{Type='bind'; Destination=$item.Value; Source=$source}
        }
        ConvertTo-Json -InputObject $mounts
    } elseif ($args -contains 'volume' -and $args -contains 'ls') {
        if ($args -notcontains 'name=campus_pgdata') { throw 'Must check the resolved project volume' }
        if ($env:OLD_VOLUME) { 'campus_pgdata' }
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

    def launch(self, wrong='', confirm=False, blocked=False, web='', volume='', fail=''):
        command = HARNESS.rstrip() + (' -ConfirmMigratedStorage' if confirm else '')
        active = self.root / 'backend/.env.windows'
        before = active.read_bytes() if active.exists() else None
        result = subprocess.run(
            ['pwsh', '-NoProfile', '-NonInteractive', '-Command', command],
            cwd=self.root,
            env={
                **os.environ,
                'WRONG_MOUNT': wrong,
                'OLD_WEB': web,
                'OLD_VOLUME': volume,
                'FAIL_STEP': fail,
            },
            capture_output=True,
            encoding='utf-8',
        )
        output = result.stdout + result.stderr
        self.assertNotIn('do-not-print', output)
        if blocked:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn('Cannot verify' if fail else 'Legacy', output)
            self.assertNotIn('stub-started', output)
            self.assertEqual(active.read_bytes() if active.exists() else None, before)
            self.assertFalse((self.root / 'frontend/.env.windows.local').exists())
        else:
            self.assertEqual(result.returncode, 0, output)
            self.assertIn('stub-started', output)

    def test_fresh_checkout(self):
        self.launch()

    def test_other_checkout_must_not_rebind_existing_database(self):
        for target in ('media', 'data', 'resource-storage'):
            with self.subTest(target=target):
                self.launch(web=target, blocked=True)
        self.launch(web='media', confirm=True)

    def test_existing_containers_with_matching_mounts_can_restart(self):
        self.launch(web='matching')
        if os.name == 'nt':
            self.launch(web='translated')

    def test_database_volume_without_web_requires_confirmation(self):
        self.launch(volume='exists', blocked=True)
        self.launch(volume='exists', confirm=True)

    def test_failed_inspection_preserves_the_existing_configuration(self):
        (self.root / 'backend/.env.windows').write_text('DEBUG=False\n')
        for step in ('config', 'ps', 'inspect', 'volume'):
            with self.subTest(step=step):
                self.launch(fail=step, web='' if step == 'volume' else 'matching', blocked=True)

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
