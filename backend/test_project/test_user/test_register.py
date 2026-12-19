from unittest.mock import patch

from django.conf import settings
from django.test import override_settings
from django.urls import reverse
from rest_framework import status
from rest_framework.test import APITestCase

from test_project.common import create_user
from user.tokens import UserTokenPurpose, issue_user_token
from utils.utils import get_msg_msg


@override_settings(DEBUG=True)
class RegisterTests(APITestCase):
    def setUp(self):
        self.register_data = {
            "username": "testUser",
            "password": "testPassword1",
            "email": "asd@exapmple.com",
            "captcha_key": "2b4c32b83a911018fdda8b5ce0ebf8ae3f7a81fd",
            "captcha_value": "PASSED",
        }
        self.url = reverse('api:register')
        self.dup_username_url = reverse('api:username')

    def test_user_name_duplicate_when_dup(self):
        self.client.post(self.url, self.register_data, format='json')
        response = self.client.post(
            self.dup_username_url, {"username": self.register_data['username']}, format='json'
        )
        self.assertEqual(response.status_code, status.HTTP_400_BAD_REQUEST)

    def test_user_name_duplicate_when_not_dup(self):
        response = self.client.post(
            self.dup_username_url, {"username": self.register_data['username']}, format='json'
        )
        self.assertEqual(response.status_code, status.HTTP_200_OK)

    @override_settings(DEBUG=False, DATA_UPLOAD_MAX_MEMORY_SIZE=128)
    def test_oversized_json_is_rejected_before_serializer_validation(self):
        response = self.client.post(
            self.dup_username_url,
            {"username": "x" * 512},
            format='json',
        )

        # Django maps RequestDataTooBig to a generic 400 response. The reverse
        # proxy returns 413 first in production; this verifies the app boundary
        # still rejects the body when it is reached directly.
        self.assertEqual(response.status_code, status.HTTP_400_BAD_REQUEST)
        self.assertNotIn(b'username_not_match_length', response.content)

    def test_create_account_password_must_contain_one_number(self):
        register_data_copy = self.register_data.copy()
        for password in ['password', 'PASSWORD', 'passWORD', '12345678', '123password', '123PASSWORD']:
            register_data_copy['password'] = password
            response = self.client.post(self.url, register_data_copy, format='json')
            self.assertIn("password_invalid_char", response.data['errors'][0]['err_code'])
            self.assertEqual(response.status_code, status.HTTP_400_BAD_REQUEST)

    def test_create_account_password_not_compliant_length(self):
        register_data_copy = self.register_data.copy()
        for password in ['1pA', 'Thequickbrownfoxjumpedoverthelazydog']:
            register_data_copy['password'] = password
            response = self.client.post(self.url, register_data_copy, format='json')
            self.assertIn("password_not_match_length", response.data['errors'][0]['err_code'])
            self.assertEqual(response.status_code, status.HTTP_400_BAD_REQUEST)

    def test_create_account_with_college_email(self):
        register_data_copy = self.register_data.copy()
        register_data_copy["email"] = "test@" + settings.UNIVERSITY_MAIL_SUFFIX
        response = self.client.post(self.url, register_data_copy, format='json')
        self.assertEqual(response.status_code, status.HTTP_400_BAD_REQUEST)
        self.assertIn("invalid_college_email", response.data['errors'][0]['err_code'])

    def test_create_account_with_correct_info(self):
        with patch('user.views.notify_user_registered') as notify:
            response = self.client.post(self.url, self.register_data, format='json')
        self.assertEqual(response.status_code, status.HTTP_200_OK)
        self.assertEqual(get_msg_msg('has_sent_email'), response.data['message'])
        notify.assert_called_once()
        self.assertEqual(notify.call_args.args[0].username, self.register_data['username'])

    def test_create_account_with_exist_email(self):
        self.client.post(self.url, self.register_data, format='json')
        register_data_copy = self.register_data.copy()
        register_data_copy["username"] += 'copy'
        response = self.client.post(self.url, register_data_copy, format='json')
        self.assertIn("email_duplicate", response.data['errors'][0]['err_code'])
        self.assertEqual(response.status_code, status.HTTP_400_BAD_REQUEST)

    def test_create_account_with_exist_username(self):
        self.client.post(self.url, self.register_data, format='json')
        register_data_copy = self.register_data.copy()
        register_data_copy["email"] = 'copy' + register_data_copy["email"]
        response = self.client.post(self.url, register_data_copy, format='json')
        self.assertIn("username_duplicate", response.data['errors'][0]['err_code'])
        self.assertEqual(response.status_code, status.HTTP_400_BAD_REQUEST)

    def test_create_account_with_illegal_username(self):
        register_data_copy = self.register_data.copy()
        register_data_copy["username"] = 'asdasdas!d'
        response = self.client.post(self.url, register_data_copy, format='json')
        self.assertIn("username_invalid_char", response.data['errors'][0]['err_code'])
        self.assertEqual(response.status_code, status.HTTP_400_BAD_REQUEST)

    def test_create_account_with_illegal_username_length(self):
        register_data_copy = self.register_data.copy()
        register_data_copy["username"] = register_data_copy["username"] * 20
        response = self.client.post(self.url, register_data_copy, format='json')
        self.assertIn("username_not_match_length", response.data['errors'][0]['err_code'])
        self.assertEqual(response.status_code, status.HTTP_400_BAD_REQUEST)


@override_settings(DEBUG=True)
class ActiveTests(APITestCase):
    def setUp(self):
        self.register_data = {
            "username": "testUser",
            "password": "testPassword1",
            "email": "asd@exapmple.com",
            "captcha_key": "2b4c32b83a911018fdda8b5ce0ebf8ae3f7a81fd",
            "captcha_value": "PASSED",
        }
        self.url = reverse('api:register')
        self.activation_url = reverse('api:register-activate')

    def create_account_with_correct_info(self):
        response = self.client.post(self.url, self.register_data, format='json')
        self.assertEqual(response.status_code, status.HTTP_200_OK)
        self.assertEqual(get_msg_msg('has_sent_email'), response.data['message'])
        return response.data['contents']['token']

    def test_wrong_token(self):
        token = self.create_account_with_correct_info()
        invalid_token = token[:-1] + ('0' if token[-1] != '0' else '1')
        response = self.client.post(
            self.activation_url,
            {'token': invalid_token},
            format='json',
        )
        self.assertEqual(response.status_code, status.HTTP_400_BAD_REQUEST)

    def test_correct_token(self):
        token = self.create_account_with_correct_info()
        response = self.client.post(self.activation_url, {'token': token}, format='json')
        self.assertEqual(response.status_code, status.HTTP_200_OK)

    def test_password_reset_token_cannot_activate_account(self):
        user = create_user(
            username='inactive_user',
            email='inactive@example.com',
            is_active=False,
        )
        token = issue_user_token(
            user,
            UserTokenPurpose.PASSWORD_RESET,
            email=user.email,
        )

        response = self.client.post(self.activation_url, {'token': token}, format='json')

        self.assertEqual(response.status_code, status.HTTP_400_BAD_REQUEST)
        user.refresh_from_db()
        self.assertFalse(user.is_active)

    def test_college_email_bind_token_cannot_activate_account(self):
        user = create_user(
            username='inactive_user',
            email='inactive@example.com',
            is_active=False,
            college_email='student@' + settings.UNIVERSITY_MAIL_SUFFIX,
        )
        token = issue_user_token(
            user,
            UserTokenPurpose.COLLEGE_EMAIL_BIND,
            email=user.college_email,
        )

        response = self.client.post(self.activation_url, {'token': token}, format='json')

        self.assertEqual(response.status_code, status.HTTP_400_BAD_REQUEST)
        user.refresh_from_db()
        self.assertFalse(user.is_active)
