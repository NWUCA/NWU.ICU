import json
import os
import shutil
import subprocess
import sys
from importlib.util import find_spec
from io import StringIO
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest import skipUnless
from unittest.mock import patch

from django.conf import settings
from django.core.management import call_command
from django.test import SimpleTestCase
from django.urls import reverse
from rest_framework.test import APITestCase

from course_assessment.managers import get_search_highlight_ranges
from course_assessment.models import Course, Review, School, Semeseter, Teacher
from course_assessment.pinyin import get_backend, to_pinyin
from scripts.export_resource_tree import SEARCH_ORDER, order_search_index
from test_project.common import create_user


class PinyinBackendTests(SimpleTestCase):
    def setUp(self):
        get_backend.cache_clear()
        self.addCleanup(get_backend.cache_clear)

    def test_default_prefers_extension_and_shares_it_with_sort_and_highlights(self):
        native = SimpleNamespace(
            to_pinyin=lambda name: {'甲': 'a', '乙': 'b'}[name],
            get_search_highlight_ranges=lambda text, query: [(1, 3)],
        )
        with patch.dict(os.environ), patch.dict(sys.modules, nwu_pinyin=native):
            os.environ.pop('PINYIN_BACKEND', None)
            self.assertIs(get_backend(), native)
            self.assertEqual(to_pinyin('甲'), 'a')
            self.assertEqual(get_search_highlight_ranges('abc', 'a'), [(1, 3)])
            data = {'entries': [{'name': n, 'type': 'file', 'path': '/' + n} for n in '乙甲']}
            order_search_index(data)
            self.assertEqual([item['name'] for item in data['entries']], ['甲', '乙'])
            self.assertEqual(data['search_order'], SEARCH_ORDER)

    def test_unusable_extension_warns_once_in_auto_and_fails_in_strict_mode(self):
        for native in (None, SimpleNamespace(to_pinyin=str)):
            with self.subTest(native=native), patch.dict(sys.modules, nwu_pinyin=native):
                get_backend.cache_clear()
                with patch.dict(os.environ, PINYIN_BACKEND='auto'):
                    with self.assertLogs('course_assessment.pinyin', level='WARNING') as log:
                        self.assertEqual(to_pinyin('银行'), 'yinhang')
                        self.assertEqual(to_pinyin('重庆'), 'chongqing')
                    self.assertEqual(len(log.records), 1)
                get_backend.cache_clear()
                with patch.dict(os.environ, PINYIN_BACKEND='rust'), self.assertRaises(ImportError):
                    get_backend()

    def test_python_override_and_invalid_configuration(self):
        with patch.dict(os.environ, PINYIN_BACKEND='python'):
            self.assertEqual(get_backend().__name__, 'course_assessment._python_pinyin')
            self.assertEqual(get_search_highlight_ranges('西北大学', 'xibei'), [(0, 2)])
        get_backend.cache_clear()
        with patch.dict(os.environ, PINYIN_BACKEND='typo'), self.assertRaisesRegex(
            ValueError, 'PINYIN_BACKEND'
        ):
            get_backend()

    def test_django_and_resources_only_load_the_selected_engine_on_demand(self):
        script = """
import sys
import django
django.setup()
from django.urls import resolve
resolve('/api/user/csrf/')
from scripts.export_resource_tree import resource_name_key
from course_assessment.managers import get_search_highlight_ranges
assert 'pypinyin' not in sys.modules and 'nwu_pinyin' not in sys.modules
assert resource_name_key({'type': 'file', 'name': '重庆银行2'})[1] == ('chongqingyinhang', 2, '')
assert get_search_highlight_ranges('西北大学', 'xibei') == [(0, 2)]
assert ('pypinyin' in sys.modules) == (sys.argv[1] == 'python')
assert ('nwu_pinyin' in sys.modules) == (sys.argv[1] == 'rust')
"""
        native = find_spec('nwu_pinyin') is not None
        modes = ['python', 'auto']
        if native:
            modes.append('rust')
        for mode in modes:
            expected = 'rust' if native and mode != 'python' else 'python'
            with self.subTest(mode=mode):
                subprocess.run(
                    [sys.executable, '-B', '-c', script, expected],
                    env={**os.environ, 'PINYIN_BACKEND': mode},
                    cwd=settings.BASE_DIR,
                    check=True,
                    timeout=45,
                )

    def test_copied_exporter_works_without_project_or_dependencies(self):
        with TemporaryDirectory() as temp:
            directory = Path(temp)
            root = directory / 'files'
            root.mkdir()
            (root / '新资料2.pdf').touch()
            path = directory / 'export_resource_tree.py'
            shutil.copyfile(settings.BASE_DIR / 'scripts' / path.name, path)
            output = directory / 'tree.json'
            subprocess.run(
                [sys.executable, '-I', '-S', str(path), '--root', str(root), '--output', str(output)],
                cwd=directory,
                check=True,
                timeout=15,
            )
            data = json.loads(output.read_text(encoding='utf-8'))
            self.assertNotIn('search_order', data)
            self.assertEqual(data['summary']['file_count'], 1)

    @skipUnless(find_spec('nwu_pinyin'), 'native extension is built in Docker')
    def test_native_matches_python_for_the_full_dictionary_and_mixed_inputs(self):
        import nwu_pinyin
        from pypinyin.constants import PHRASES_DICT, PINYIN_DICT

        from course_assessment import _python_pinyin as reference

        for cp in PINYIN_DICT:
            char = chr(cp)
            self.assertEqual(nwu_pinyin.to_pinyin(char), reference.to_pinyin(char), char)
        for word in PHRASES_DICT:
            self.assertEqual(nwu_pinyin.to_pinyin(word), reference.to_pinyin(word), word)
        for text, query in [
            ('', 'a'),
            ('老师', ''),
            ('重庆银行的重心在重庆', '重庆'),
            ('银行行业 行业银行', 'hang'),
            ('一心一意 一心一', 'yi'),
            ('金融行业与音乐节', 'yinyue'),
            ('高等数学12与高等数学2', 'gaodeng'),
            ('西北大学📚NWU 𠮷野家', 'nwu'),
            ('女儿与绿茶', 'lv'),
            ('你好你好', 'ihao'),
            ('中文\0ABC\n重庆', '\0'),
            ('ＡＢＣﬃABCßẞΣςİK', 'ss'),
            ('中' * 64, 'h'),
        ]:
            with self.subTest(text=text, query=query):
                self.assertEqual(nwu_pinyin.to_pinyin(text), reference.to_pinyin(text))
                self.assertEqual(
                    nwu_pinyin.get_search_highlight_ranges(text, query),
                    reference.get_search_highlight_ranges(text, query),
                )


class PinyinSearchTests(APITestCase):
    def test_new_and_edited_records_and_rebuilt_pinyin_are_searchable(self):
        school = School.objects.create(name='测试学院')
        teacher = Teacher.objects.create(name='王老师', school=school)
        course = Course.objects.create(name='算法导论', school=school, classification='general')
        course.teachers.add(teacher)
        review = Review.objects.create(
            course=course,
            created_by=create_user(is_active=True),
            semester=Semeseter.objects.create(name='测试学期'),
            content='<p>讲解清楚</p>',
            rating=4,
            difficulty=3,
            grade=3,
            homework=3,
            reward=3,
        )

        def search(kind, keyword):
            result = self.client.post(reverse('api:search'), {'type': kind, 'keyword': keyword})
            self.assertEqual(result.status_code, 200)
            return result.data['contents']['search_result']

        for kind, obj, keyword in [
            ('teacher', teacher, 'wanglaoshi'),
            ('course', course, 'suanfadaolun'),
            ('review', review, 'jiangjieqingchu'),
        ]:
            with self.subTest(kind=kind):
                obj.refresh_from_db()
                self.assertIn(keyword, obj.pinyin)
                self.assertIsNotNone(obj.search_vector)
                hits = search(kind, keyword)
                self.assertEqual([hit['id'] for hit in hits], [obj.pk])
                key = 'content_highlight_ranges' if kind == 'review' else 'name_highlight_ranges'
                self.assertEqual(hits[0][key], [(0, 3 if kind == 'teacher' else 4)])
                type(obj).objects.filter(pk=obj.pk).update(pinyin='stale')
                call_command('update_module_pinyin_name', kind, stdout=StringIO())
                obj.refresh_from_db()
                self.assertIn(keyword, obj.pinyin)

        course.name = '数据结构'
        course.save()
        review.content = '<p>例题丰富</p>'
        review.save()
        self.assertEqual(search('course', 'suanfadaolun'), [])
        self.assertEqual(search('review', 'jiangjieqingchu'), [])
        self.assertEqual(search('course', 'shujujiegou')[0]['id'], course.pk)
        self.assertEqual(search('review', 'litifengfu')[0]['id'], review.pk)
