import os
import runpy
from unittest.mock import patch
from uuid import uuid4

from django.test import TestCase
from rest_framework.settings import APISettings
from rest_framework.test import APIRequestFactory

from common.file.view import FileDownloadView


class ApiRendererTests(TestCase):
    def missing_file(self, debug, accept='text/html,application/xhtml+xml,*/*;q=0.8'):
        # APIView binds the renderer list at import time. Load each startup
        # configuration separately without mutating the running test process.
        with patch.dict(
            os.environ,
            DEBUG=str(debug),
            FRONTEND_URL='https://testserver',
            SITE_ORIGIN='https://testserver',
            WEBAUTHN_EXPECTED_ORIGINS='https://testserver',
            WEBAUTHN_RP_ID='testserver',
        ):
            config = runpy.run_path('settings/settings.py')['REST_FRAMEWORK']
        renderers = APISettings(config).DEFAULT_RENDERER_CLASSES
        view = FileDownloadView.as_view(renderer_classes=renderers)
        key = uuid4()
        request = APIRequestFactory().get(f'/api/download/{key}/', HTTP_ACCEPT=accept)
        response = view(request, file_uuid=key)
        self.assertEqual(response.status_code, 404)
        self.assertEqual(response.data['errors'][0]['err_code'], 'file_not_exist')
        return response.render()

    def test_production_browser_gets_json(self):
        response = self.missing_file(debug=False)
        self.assertEqual(response['Content-Type'], 'application/json')
        self.assertNotIn(b'Django REST framework', response.content)

    def test_development_browser_keeps_browsable_api(self):
        response = self.missing_file(debug=True)
        self.assertTrue(response['Content-Type'].startswith('text/html'))
        self.assertIn(b'Django REST framework', response.content)

    def test_development_api_client_still_gets_json(self):
        response = self.missing_file(debug=True, accept='application/json')
        self.assertEqual(response['Content-Type'], 'application/json')
