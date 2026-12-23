from datetime import datetime
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

import pytest
from django.test import override_settings

from user.models import User


@pytest.fixture(scope='session', autouse=True)
def isolate_uploaded_files():
    # Exercise Django's actual file modes without touching the developer's media bind mount.
    with TemporaryDirectory(prefix='nwuicu-media-') as directory, override_settings(
        MEDIA_ROOT=directory, GUEST_UPLOAD_ROOT=Path(directory) / 'guests'
    ):
        yield


@pytest.fixture(scope='session', autouse=True)
def mock_telegram_send_message():
    # Cover all notification paths, including background threads and tests that
    # override the otherwise-empty Telegram credentials with dummy values.
    with patch('telebot.TeleBot.send_message', autospec=True) as send_message:
        yield send_message


@pytest.fixture(autouse=True)
def enable_db_access_for_all_tests(db):
    pass


@pytest.fixture
def user(db):
    user = User.objects.create(
        username='test_user',
        name='test_name',
        cookie=b"",
        cookie_last_update=datetime.now(),
        nickname="nickname",
    )
    return user


@pytest.fixture
def user2(db):
    user = User.objects.create(
        username='test_user2',
        name='test_name2',
        cookie=b"",
        cookie_last_update=datetime.now(),
        nickname="nickname2",
    )
    return user


@pytest.fixture
def logged_in_client(user, client):
    client.force_login(user)
    return client
