"""Exercise the privacy check in disposable repositories, never in the developer's index."""

import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name('check_privacy.py')


@unittest.skipUnless(shutil.which('git'), 'Git CLI required')
class PrivacyCheckTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.env = {k: v for k, v in os.environ.items() if not k.startswith('GIT_')}
        self.env.update(GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL=os.devnull, GIT_TERMINAL_PROMPT='0')
        self.command('git', 'init', '--quiet', '--template=')
        # The scanner and installed hook must both respect an alternate Git index.
        self.env['GIT_INDEX_FILE'] = str(self.root / '.git/temporary-index')
        (self.root / 'scripts').mkdir()
        shutil.copyfile(SCRIPT, self.root / 'scripts/check_privacy.py')

    def command(self, *args, success=True):
        result = subprocess.run(args, cwd=self.root, env=self.env, capture_output=True, text=True)
        if success:
            self.assertEqual(result.returncode, 0, result.stderr)
        else:
            self.assertNotEqual(result.returncode, 0)
        return result.stdout + result.stderr

    def scan(self, *args, success=True):
        return self.command(sys.executable, 'scripts/check_privacy.py', *args, success=success)

    def stage(self, path, content):
        target = self.root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(content.encode('utf-8'))
        self.command('git', 'add', '--force', '--', path)
        return target

    def test_partial_staging_uses_index_and_redacts_the_match(self):
        secret = 'ghp_' + 'x' * 36
        target = self.stage('with spaces.txt', 'heading\n' + secret)
        target.write_text('clean')
        for option in ('--staged', '--all'):
            output = self.scan(option, success=False)
            self.assertIn('with spaces.txt":2: access token', output)
            self.assertNotIn(secret, output)
        self.command('git', 'add', '--', target.name)
        target.write_text(secret)
        self.scan()

    def test_forced_files_and_paths_are_rejected(self):
        for name in ('.env.local', '.npmrc', 'config/private.key', 'db.dump.gz', 'id_ed25519'):
            self.stage(name, '')
        paths = [
            'C' + r':\Users\private',
            '/' + 'home/private',
            '/mnt/' + 'x/a',
            '\\\\' + r'wsl$\distro',
            'file:///C:' + '/example',
            'file:///' + 'home/example',
            '工作目录在' + 'D' + ':/demo',
            '工作目录在' + '/mnt/' + 'x/projects',
        ]
        self.stage('paths.txt', '\n'.join(paths))
        output = self.scan(success=False)
        self.assertEqual(output.count('private filename'), 5)
        self.assertEqual(output.count('personal path'), len(paths))

    def test_key_detection_includes_templates_without_printing_values(self):
        key = 'sensitive-value'
        self.stage('settings.py', f"SECRET_KEY = '{key}'")
        self.stage('.env.example', 'SECRET_KEY=' + 'z' * 50)
        self.stage('notes.md', '-----BEGIN ' + 'OPENSSH PRIVATE KEY-----')
        output = self.scan(success=False)
        self.assertEqual(output.count('hardcoded credential'), 2)
        self.assertIn('private key', output)
        self.assertNotIn(key, output)

    def test_database_urls_and_json_api_keys(self):
        value = 'sensitive-value-' + 'z' * 12
        self.stage('database.txt', 'postgresql://user:' + value + '@localhost/app')
        self.stage('redis.txt', 'redis://:' + value + '@localhost')
        self.stage('config.json', '{"nested":{"apiKey":"' + value + '"}}')
        self.stage('config2.json', '{"api_key":"' + value + '"}')
        output = self.scan(success=False)
        self.assertEqual(output.count('database password'), 2)
        self.assertEqual(output.count('hardcoded credential'), 2)
        self.assertNotIn(value, output)

    def test_database_passwords_bearer_headers_and_special_characters(self):
        value = '$' + 'secret-fixture-' * 3
        self.stage('.env.sample', 'DB_PASSWORD=' + value)
        self.stage('settings.py', f"SECRET_KEY = '{value}'")
        self.stage('request.txt', 'Authorization: Bearer ' + 'x' * 24)
        output = self.scan(success=False)
        self.assertEqual(output.count('hardcoded credential'), 2)
        self.assertIn('authorization header', output)
        self.assertNotIn(value, output)

    def test_short_passwords_and_frontend_constants(self):
        value = 'sensitive-' + 'demo'
        self.stage('.env.example', 'DB_PASSWORD=' + value)
        self.stage('config.ts', f"export const API_KEY = '{value}'")
        output = self.scan(success=False)
        self.assertEqual(output.count('hardcoded credential'), 2)
        self.assertNotIn(value, output)

    def test_rust_secrets_and_expressions(self):
        value = 'sensitive-' + 'example'
        self.stage('auth.rs', '\n'.join([
            'let password = read_password();',
            'password::rules(password)?;',
            'token: digest(name),',
            f'pub const SECRET_KEY: &str = r#"{value}"#;',
            f'let mut password: String = "{value}".into();',
            f'let token = env("TOKEN", "{value}");',
            f'let token = "{value}";',
        ]))
        output = self.scan(success=False)
        self.assertEqual(output.count('hardcoded credential'), 4)
        self.assertNotIn(value, output)

    def test_environment_lookup_with_hardcoded_default(self):
        value = 'fixture-' * 6
        self.stage('production.py.sample', f"SECRET_KEY = os.getenv('SECRET_KEY','{value}')")
        self.stage('settings.py', f"SECRET_KEY = env('SECRET_KEY', default='{value}')")
        output = self.scan(success=False)
        self.assertEqual(output.count('hardcoded credential'), 2)
        self.assertNotIn(value, output)

    def test_templates_runtime_settings_and_known_test_values(self):
        self.stage('backend/.env.test', 'SECRET_KEY=test-only-' + 'secret-key-not-for-production')
        self.stage('.env.production.example', 'SECRET_KEY=CHANGE_ME')
        self.stage('deploy/.env.umami.example', 'APP_SECRET=CHANGE_ME')
        self.stage('settings.py', "SECRET_KEY = env('SECRET_KEY')")
        self.stage('config.ts', 'const API_KEY = process.env.API_KEY')
        self.stage('config.json', '{"api_key":"CHANGE_ME_BEFORE_USING"}')
        self.stage('db.example', 'postgresql://app:$' + '{DATABASE_PASSWORD}@db:5432/app')
        self.stage('README.md', 'https://example.org/ 127.0.0.1 /app/media')
        self.scan('--all')

    def test_monorepo_paths_and_release_artifacts(self):
        blocked = (
            '.env.test',
            'frontend/.env.test',
            'backend/settings/production.py',
            'backend/settings/development.py',
            'docker-compose.server.yaml',
            'site-bootstrap.env',
            'release-images.env.tmp',
        )
        for name in blocked:
            self.stage(name, '')
        self.stage('backend/.env.test', 'DB_PASSWORD=' + 'x' * 32)
        output = self.scan('--all', success=False)
        self.assertEqual(output.count('private filename'), len(blocked))
        self.assertIn('hardcoded credential', output)

    def test_legacy_and_current_data_are_ignored_and_rejected_even_if_forced(self):
        repo = SCRIPT.parents[1]
        shutil.copyfile(repo / '.gitignore', self.root / '.gitignore')
        (self.root / 'backend').mkdir()
        shutil.copyfile(repo / 'backend/.gitignore', self.root / 'backend/.gitignore')
        blocked = [
            prefix + name
            for prefix in ('', 'backend/')
            for name in (
                'media/resource_uploads/essay.pdf',
                'media/uploads/receipt.png',
                'resource-storage/private.bin',
                'data/resource_directories.json',
                'data/resource_directories.json.lock',
                'data/resource_directories.json.work.tmp',
                'logs/backend.log',
                'archive-cache/fixture.bin',
                'guest-uploads/fixture.bin',
                'backup/report.csv',
                'sql/summary.csv',
                'staticfiles/export.txt',
                'crontab',
                'settings/production.py',
                'settings/development.py',
                'sql.zip',
                'exports/weekly/db.zip',
                'exports/weekly/db-copy.ZIP',
                'id_rsa',
                'id_ed25519_sk',
            )
        ]
        ignored = self.command('git', 'check-ignore', '--no-index', '--', *blocked)
        self.assertCountEqual(ignored.splitlines(), blocked)
        for name in blocked:
            self.stage(name, 'PK\0binary')
        for mode in ('--staged', '--all'):
            output = self.scan(mode, success=False)
            self.assertEqual(output.count('private filename'), len(blocked))

    def test_frontend_zip_fixtures_remain_trackable(self):
        repo = SCRIPT.parents[1]
        for path in ('.gitignore', 'frontend/.gitignore'):
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(repo / path, self.root / path)
        for name in ('frontend/example.zip', 'frontend/tests/fixtures/example.zip'):
            target = self.root / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(b'PK\0binary')
            self.command('git', 'add', '--', name)
        self.scan('--staged')
        self.scan('--all')

    def test_only_the_two_tracked_uploads_are_allowed_under_media(self):
        for name in ('annoymous_avatar.jpg', 'default_avatar.jpg'):
            self.stage(f'backend/media/uploads/{name}', '\0image')
            self.stage(f'backend/common/default_avatars/{name}', '\0image')
        self.stage('frontend/src/media/logo.png', '\0image')
        self.stage('backend/deploy/nwuicu.schedule', '# schedule')
        self.scan('--all')
        self.stage('media/uploads/default_avatar.jpg', '\0image')
        self.stage('backend/media/default_file/default_avatar.jpg', '\0image')
        output = self.scan('--all', success=False)
        self.assertEqual(output.count('private filename'), 2)

    def test_utf16_and_binary_files(self):
        token = 'ghp_' + 'a' * 36
        item = self.stage('example.txt', '')
        item.write_bytes(token.encode('utf-16'))
        self.stage('example.bin', '\0' + token)
        self.command('git', 'add', '--', item.name)
        output = self.scan(success=False)
        self.assertIn('example.txt":1: access token', output)
        self.assertNotIn('example.bin', output)
        self.assertNotIn(token, output)

    def test_install_is_repeatable_and_hook_checks_the_index(self):
        self.scan('--install')
        self.scan('--install')
        self.stage('backup.sql', '')
        output = self.command('git', 'hook', 'run', 'pre-commit', success=False)
        self.assertIn('private filename', output)
        (self.root / 'scripts/check_privacy.py').unlink()
        output = self.command('git', 'hook', 'run', 'pre-commit', success=False)
        self.assertIn('Privacy check unavailable on this branch', output)

    def test_installer_preserves_existing_hooks_and_config(self):
        hook = self.root / '.git/hooks/pre-commit'
        hook.parent.mkdir(exist_ok=True)
        hook.write_bytes(b'custom hook')
        self.scan('--install', success=False)
        self.assertEqual(hook.read_bytes(), b'custom hook')
        self.command('git', 'config', '--local', 'core.hooksPath', 'custom-hooks')
        self.scan('--install', success=False)
        self.assertFalse((self.root / 'custom-hooks').exists())


if __name__ == '__main__':
    unittest.main()
