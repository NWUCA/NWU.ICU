import os
import runpy
from types import SimpleNamespace
from unittest.mock import patch

from django.conf import settings
from django.test import SimpleTestCase


class GunicornStartupTests(SimpleTestCase):
    def hooks(self, **env):
        calls = []
        with (
            patch.dict(os.environ, env),
            patch('gc.disable', side_effect=lambda: calls.append('disable')),
            patch('gc.freeze', side_effect=lambda: calls.append('freeze')),
            patch('gc.enable', side_effect=lambda: calls.append('enable')),
            patch('course_assessment.pinyin.get_backend', side_effect=lambda: calls.append('pinyin')),
            patch('django.urls.resolve', side_effect=calls.append),
            patch('django.db.connections.close_all', side_effect=lambda: calls.append('close')),
        ):
            config = runpy.run_path(str(settings.BASE_DIR / 'gunicorn.conf.py'))
            server = SimpleNamespace(cfg=SimpleNamespace(preload_app=config['preload_app']))
            config['when_ready'](server)
            calls.append('fork')
            config['post_fork'](server, None)
            return calls

    def test_master_freezes_after_preloading_and_child_restores_gc(self):
        self.assertEqual(
            self.hooks(
                GUNICORN_PRELOAD_APP='true', GUNICORN_GC_FREEZE='true', GUNICORN_WARM_URLS='true'
            ),
            ['disable', 'pinyin', '/api/user/csrf/', 'close', 'freeze', 'fork', 'enable'],
        )

    def test_memory_optimizations_can_be_disabled_independently(self):
        self.assertEqual(
            self.hooks(GUNICORN_PRELOAD_APP='false'),
            ['fork'],
        )
        self.assertEqual(
            self.hooks(GUNICORN_PRELOAD_APP='true', GUNICORN_GC_FREEZE='0', GUNICORN_WARM_URLS='true'),
            ['pinyin', '/api/user/csrf/', 'close', 'fork'],
        )
        self.assertEqual(
            self.hooks(GUNICORN_PRELOAD_APP='true', GUNICORN_GC_FREEZE='true', GUNICORN_WARM_URLS='0'),
            ['disable', 'pinyin', 'close', 'freeze', 'fork', 'enable'],
        )
