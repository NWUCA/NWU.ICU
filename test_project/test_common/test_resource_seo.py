import json
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit
from xml.etree import ElementTree

from bs4 import BeautifulSoup
from django.contrib.auth import get_user_model
from django.test import TestCase, override_settings

from common.file.resource_directories import write_resource_directory_cache
from common.file.resource_seo import resource_page_url
from common.models import ResourceAccessRule
from scripts.export_resource_tree import build_resource_tree


@override_settings(SECURE_SSL_REDIRECT=False, SITE_ORIGIN='https://nwu.icu', WEBSITE_NAME='NWU.ICU')
class ResourceSEOTests(TestCase):
    def setUp(self):
        self.temp = TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name) / 'resources'
        self.root.mkdir()
        self.folder = self.root / '课程(一)'
        self.folder.mkdir()
        self.filename = '试卷 #1% &答案.zip'
        (self.folder / self.filename).write_bytes(b'example')
        (self.folder / 'readme.md').write_text(
            '说明 </script><script>alert(1)</script>', encoding='utf-8'
        )
        (self.root / '.secret').write_text('hidden')
        self.settings_override = override_settings(
            RESOURCE_STORAGE_ROOT=self.root,
            RESOURCE_DIRECTORY_CACHE_FILE=Path(self.temp.name) / 'index.json',
        )
        self.settings_override.enable()
        self.addCleanup(self.settings_override.disable)
        self.reindex()

    def reindex(self):
        tree = build_resource_tree(self.root)
        write_resource_directory_cache(tree['paths'], entries=tree['entries'])

    def test_resource_document_has_public_content_without_javascript(self):
        path = '/课程(一)/' + self.filename
        response = self.client.get(resource_page_url(path))
        self.assertEqual(response.status_code, 200)
        self.assertIn('no-store', response['Cache-Control'])
        document = BeautifulSoup(response.content, 'html.parser')
        self.assertEqual(document.title.text, f'{self.filename} - 课程(一) - NWU.ICU')
        self.assertEqual(document.h1.text, self.filename)
        self.assertEqual(
            document.find('link', rel='canonical')['href'], 'https://nwu.icu' + resource_page_url(path)
        )
        self.assertIsNone(document.find('meta', attrs={'name': 'robots'}))
        self.assertEqual(len(document.find_all('script')), 3)
        site_config = json.loads(document.find(id='site-config-bootstrap').string)
        self.assertEqual(site_config, self.client.get('/api/site-config/').json())
        bootstrap = json.loads(document.find(id='resource-bootstrap').string)
        self.assertEqual(bootstrap['path'], path)
        self.assertIn('<script>', bootstrap['readme'])
        api = self.client.get('/api/resources/browse/', {'path': path})
        self.assertEqual(bootstrap, api.json()['contents'])

    def test_direct_file_has_a_usable_first_view_before_vue_starts(self):
        path = '/课程(一)/' + self.filename
        document = BeautifulSoup(self.client.get(resource_page_url(path)).content, 'html.parser')
        self.assertIn('.resource-document', document.head.style.string)
        styles = document.select_one('link#resource-styles[rel="preload"][as="style"]')
        self.assertEqual(styles['href'], '/resource-entry.css')
        self.assertIsNone(document.select_one('link[rel="stylesheet"]'))
        self.assertIsNotNone(document.select_one('script[type="module"][src="/resource-entry.js"]'))
        root = document.select_one('#app .resource-document')
        self.assertEqual(root.select_one('[aria-current="page"]').get_text(strip=True), self.filename)
        self.assertEqual(root.select_one('details pre').text, '说明 </script><script>alert(1)</script>')
        self.assertTrue(root.details.has_attr('open'))
        self.assertIsNotNone(root.select_one('section[aria-label="文件详情"] + details'))
        detail = root.select_one('section[aria-label="文件详情"]')
        self.assertEqual(detail.h1.text, self.filename)
        self.assertIn('7 B', detail.text)
        self.assertRegex(detail.time.text, r'^\d{4}/\d{2}/\d{2}$')
        # An early click must start a download without navigating away during startup.
        download = detail.select_one('a[download][rel="nofollow"]')
        self.assertIsNotNone(download)
        self.assertEqual(parse_qs(urlsplit(download['href']).query), {'path': [path]})
        self.assertEqual(len(detail.select('a')), 1)

    def test_readme_cookie_only_changes_the_initial_disclosure(self):
        self.client.cookies['resource_readme_collapsed'] = 'true'
        response = self.client.get(resource_page_url('/课程(一)'))
        document = BeautifulSoup(response.content, 'html.parser')
        self.assertFalse(document.details.has_attr('open'))
        self.assertTrue(document.details.has_attr('data-collapsed'))
        self.assertIn('说明', document.details.pre.text)
        self.assertIn('no-store', response['Cache-Control'])

    def test_directory_pages_keep_natural_order_links_and_full_bootstrap(self):
        folder = self.root / '资料'
        folder.mkdir()
        for number in range(105, 0, -1):
            (folder / f'第{number}章.txt').write_bytes(b'x' * number)
        path = resource_page_url('/资料')
        first = BeautifulSoup(self.client.get(path).content, 'html.parser')
        bootstrap = json.loads(first.find(id='resource-bootstrap').string)
        api = self.client.get('/api/resources/browse/', {'path': '/资料'}).json()['contents']
        self.assertEqual(bootstrap, api)
        self.assertEqual(len(bootstrap['entries']), 105)
        self.assertEqual(bootstrap['page_size'], 100)
        self.assertEqual(len(first.select('a.doc-row')), 100)
        self.assertIsNone(first.select_one('a[rel="prev"]'))
        self.assertIn('105 个文件', first.main.text)
        next_url = first.select_one('a[rel="next"]')['href']
        second = BeautifulSoup(self.client.get(next_url).content, 'html.parser')
        self.assertIsNotNone(second.select_one('a[rel="prev"]'))
        self.assertIsNone(second.select_one('a[rel="next"]'))
        links = [a['href'] for doc in (first, second) for a in doc.select('a.doc-row')]
        self.assertEqual(links, [resource_page_url(f'/资料/第{i}章.txt') for i in range(1, 106)])
        self.assertEqual(json.loads(second.find(id='resource-bootstrap').string), bootstrap)

        for query in ('sort=size', 'direction=desc'):
            result = BeautifulSoup(self.client.get(f'{path}?{query}').content, 'html.parser')
            last_url = result.select_one('a[rel="next"]')['href']
            last = BeautifulSoup(self.client.get(last_url).content, 'html.parser')
            self.assertEqual([a['href'] for a in last.select('a.doc-row')], links[:5][::-1])
            self.assertEqual(json.loads(last.find(id='resource-bootstrap').string), bootstrap)

    def test_directory_sort_is_stable_and_preserves_directory_priority(self):
        (self.root / '第10讲.txt').write_bytes(b'x')
        (self.root / '第2讲.txt').write_bytes(b'x')
        (self.root / '第1讲.txt').write_bytes(b'xx')
        for query, order in (
            ('sort=size&page=9999', [1, 2, 10]),
            ('sort=size&direction=asc', [2, 10, 1]),
            ('sort=name&direction=desc', [10, 2, 1]),
            ('sort=unknown&page=invalid', [1, 2, 10]),
        ):
            with self.subTest(query=query):
                result = BeautifulSoup(self.client.get('/disk?' + query).content, 'html.parser')
                self.assertEqual(
                    [a['href'] for a in result.select('a.doc-row')],
                    [resource_page_url('/课程(一)')] + [resource_page_url(f'/第{i}讲.txt') for i in order],
                )

    def test_search_document_and_api_share_natural_order_pagination_and_current_folder_priority(self):
        keyword = '章节 & #'
        for number in range(101, 0, -1):
            (self.folder / f'{keyword}{number}.txt').write_bytes(b'x')
        (self.root / f'{keyword}1').mkdir()
        self.reindex()
        path = '/课程(一)'
        query = {'q': keyword, 'sort': 'name', 'direction': 'asc'}
        response = self.client.get(resource_page_url(path) + '/', query)
        self.assertEqual(response.status_code, 301)
        response = self.client.get(response.url)
        links = []
        for page in (1, 2):
            self.assertEqual(response.status_code, 200)
            self.assertIn('private', response['Cache-Control'])
            document = BeautifulSoup(response.content, 'html.parser')
            bootstrap = json.loads(document.find(id='resource-search-bootstrap').string)
            params = {**query, 'path': path, 'page': page}
            api = self.client.get('/api/resources/search/', params).json()['contents']
            self.assertEqual(bootstrap, {'query': params, 'contents': api})
            rows = [a['href'] for a in document.select('a.doc-row')]
            self.assertEqual(rows, [resource_page_url(item['path']) for item in api['entries']])
            links.extend(rows)
            self.assertIn('全局找到 102 项', document.main.text)
            self.assertIn('当前目录', document.main.text)
            self.assertNotIn(self.filename, document.main.text)
            browse = json.loads(document.find(id='resource-bootstrap').string)
            self.assertEqual(len(browse['entries']), 102)
            self.assertNotIn('q', parse_qs(urlsplit(document.select_one('.doc-query a')['href']).query))
            link = document.select_one('a[rel="next"]' if page == 1 else 'a[rel="prev"]')['href']
            self.assertEqual(
                parse_qs(urlsplit(link).query),
                {key: [value] for key, value in {**query, 'page': str(3 - page)}.items()},
            )
            if page == 1:
                response = self.client.get(link)
        self.assertEqual(
            links,
            [resource_page_url(f'{path}/{keyword}{i}.txt') for i in range(1, 102)]
            + [resource_page_url(f'/{keyword}1')],
        )

    def test_stale_search_links_clamp_the_page_without_repeating_infinite_scroll_results(self):
        query = {'q': '试卷', 'page': 999}
        response = self.client.get('/disk', query)
        document = BeautifulSoup(response.content, 'html.parser')
        self.assertIn(self.filename, document.select_one('a.doc-row').text)
        bootstrap = json.loads(document.find(id='resource-search-bootstrap').string)
        self.assertEqual(bootstrap['query']['page'], 999)
        self.assertEqual(bootstrap['contents']['page'], 1)
        url = '/api/resources/search/'
        api = self.client.get(url, {**query, 'clamp_page': '1'}).json()['contents']
        self.assertEqual(api, bootstrap['contents'])
        self.assertEqual(self.client.get(url, query).json()['contents']['entries'], [])

    def test_search_document_filters_private_results_and_handles_a_missing_index(self):
        ResourceAccessRule.objects.create(path='/课程(一)', mode='login')
        url = '/disk?q=试卷'
        denied = self.client.get(url)
        self.assertNotIn(self.filename, denied.content.decode())
        document = BeautifulSoup(denied.content, 'html.parser')
        self.assertIn('没有找到匹配的资料', document.main.text)
        self.assertEqual(document.select('a.doc-row'), [])
        bootstrap = json.loads(document.find(id='resource-search-bootstrap').string)
        self.assertEqual(bootstrap['contents']['total_count'], 0)
        user = get_user_model().objects.create_user(username='search-reader')
        self.client.force_login(user)
        document = BeautifulSoup(self.client.get(url).content, 'html.parser')
        self.assertIn(self.filename, document.main.text)
        self.assertEqual(document.select_one('.doc-name small').text, '/课程(一)')
        with override_settings(RESOURCE_DIRECTORY_CACHE_FILE=Path(self.temp.name) / 'missing.json'):
            response = self.client.get(url)
        self.assertEqual(response.status_code, 200)
        document = BeautifulSoup(response.content, 'html.parser')
        self.assertIn('搜索暂时不可用', document.main.text)
        self.assertIsNotNone(document.find(id='resource-bootstrap'))
        self.assertIsNone(document.find(id='resource-search-bootstrap'))
        self.assertEqual(document.select('a.doc-row'), [])

    def test_search_document_handles_missing_dates_and_escapes_the_query(self):
        write_resource_directory_cache(['/课程(一)'])
        result = BeautifulSoup(self.client.get('/disk?q=课程').content, 'html.parser')
        self.assertEqual(result.select_one('a.doc-row time').text, '—')
        keyword = '</script><script>alert(1)</script>'
        result = BeautifulSoup(self.client.get('/disk', {'q': keyword}).content, 'html.parser')
        self.assertIn(keyword, result.main.text)
        self.assertIsNone(result.main.script)
        bootstrap = json.loads(result.find(id='resource-search-bootstrap').string)
        self.assertEqual(bootstrap['query']['q'], keyword)

    def test_initial_preview_uses_the_file_endpoint_and_respects_the_download_gate(self):
        (self.folder / '笔记 & 例题.txt').write_text('内容', encoding='utf-8')
        path = '/课程(一)/笔记 & 例题.txt'
        for gated in (False, True):
            with self.subTest(gated=gated), patch(
                'common.file.resource_browser.download_gate_enabled', return_value=gated
            ):
                response = self.client.get(resource_page_url(path))
                document = BeautifulSoup(response.content, 'html.parser')
                links = document.select('a[href^="/api/resources/file/"]')
                if gated:
                    self.assertEqual(links, [])
                    self.assertIn('JavaScript', document.noscript.text)
                else:
                    self.assertEqual(
                        [parse_qs(urlsplit(link['href']).query) for link in links],
                        [{'path': [path]}, {'path': [path], 'inline': ['1']}],
                    )

    def test_directory_links_are_encoded_and_hidden_entries_are_absent(self):
        response = self.client.get(resource_page_url('/课程(一)'))
        document = BeautifulSoup(response.content, 'html.parser')
        self.assertEqual(document.h1.text, '课程(一)')
        self.assertIn('0 个文件夹 · 1 个文件', document.main.text)
        self.assertEqual(document.select_one('a.doc-parent')['href'], '/disk')
        links = [link['href'] for link in document.select('section[aria-label="文件列表"] a')]
        self.assertEqual(links, [resource_page_url('/课程(一)/' + self.filename)])
        self.assertNotIn('readme.md', response.content.decode())
        root = self.client.get('/disk')
        self.assertNotIn('.secret', root.content.decode())

    def test_trailing_slash_redirects_directly_and_missing_resources_return_404(self):
        self.assertRedirects(self.client.get('/disk/'), '/disk', status_code=301)
        self.assertRedirects(
            self.client.get(resource_page_url('/课程(一)') + '/'),
            resource_page_url('/课程(一)'),
            status_code=301,
        )
        for url in ('/disk/not-found', '/disk/.secret', '/disk/课程(一)/readme.md', '/disk/../secret'):
            response = self.client.get(url)
            self.assertEqual(response.status_code, 404)
            self.assertEqual(response['X-Robots-Tag'], 'noindex, follow')
            self.assertNotIn('id="resource-bootstrap"', response.content.decode())
            self.assertIn('id="site-config-bootstrap"', response.content.decode())

    def test_permissions_apply_to_html_and_sitemap_even_for_logged_in_requests(self):
        ResourceAccessRule.objects.create(path='/课程(一)', mode='login')
        path = '/课程(一)/' + self.filename
        denied = self.client.get(resource_page_url(path))
        self.assertEqual(denied.status_code, 401)
        self.assertNotIn(self.filename, denied.content.decode())
        user = get_user_model().objects.create_user(username='seo-reader', password='test-password')
        self.client.force_login(user)
        allowed = self.client.get(resource_page_url(path))
        self.assertEqual(allowed.status_code, 200)
        self.assertEqual(allowed['X-Robots-Tag'], 'noindex, follow')
        sitemap = self.client.get('/sitemap.xml?page=1')
        self.assertNotIn(resource_page_url(path), sitemap.content.decode())
        ResourceAccessRule.objects.filter(path='/课程(一)').update(mode='admin')
        self.assertEqual(self.client.get(resource_page_url(path)).status_code, 404)

    def test_sitemap_uses_current_index_and_live_acl_without_scanning_tree(self):
        with patch('common.file.resource_seo.SITEMAP_PAGE_SIZE', 2):
            index = self.client.get('/sitemap.xml')
            self.assertEqual(index.status_code, 200)
            root = ElementTree.fromstring(index.content)
            self.assertEqual(len(root), 2)
            page = self.client.get('/sitemap.xml?page=1')
            self.assertEqual(len(ElementTree.fromstring(page.content)), 2)
            self.assertEqual(self.client.get('/sitemap.xml?page=3').status_code, 404)
        (self.folder / self.filename).unlink()
        self.reindex()
        page = self.client.get('/sitemap.xml?page=1').content.decode()
        self.assertNotIn(resource_page_url('/课程(一)/' + self.filename), page)
        ResourceAccessRule.objects.create(path='/课程(一)', mode='admin')
        page = self.client.get('/sitemap.xml?page=1').content.decode()
        self.assertNotIn(resource_page_url('/课程(一)'), page)
        self.assertNotIn('readme.md', page)
        self.assertNotIn('.secret', page)

    def test_discovery_types_and_storage_failures(self):
        robots = self.client.get('/robots.txt')
        self.assertEqual(robots['Content-Type'], 'text/plain; charset=utf-8')
        self.assertContains(robots, 'Sitemap: https://nwu.icu/sitemap.xml')
        self.assertEqual(
            self.client.get('/sitemap.xml')['Content-Type'], 'application/xml; charset=utf-8'
        )
        with override_settings(RESOURCE_STORAGE_ROOT=self.root / 'missing'):
            unavailable = self.client.get('/disk')
            self.assertEqual(unavailable.status_code, 503)
            self.assertEqual(unavailable['Retry-After'], '300')
            self.assertNotIn('X-Robots-Tag', unavailable)
            self.assertIsNone(
                BeautifulSoup(unavailable.content, 'html.parser').find('meta', attrs={'name': 'robots'})
            )
            self.assertEqual(self.client.get('/sitemap.xml').status_code, 503)
        (Path(self.temp.name) / 'index.json').unlink()
        self.assertEqual(self.client.get('/sitemap.xml').status_code, 503)

    def test_download_gate_does_not_publish_an_unauthorized_download_link(self):
        with patch('common.file.resource_browser.download_gate_enabled', return_value=True):
            response = self.client.get(resource_page_url('/课程(一)/' + self.filename))
        document = BeautifulSoup(response.content, 'html.parser')
        self.assertFalse(document.select('a[href^="/api/resources/file/"]'))
