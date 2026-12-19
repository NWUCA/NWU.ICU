from pathlib import Path
from unittest.mock import patch

import pytest
from django.core.management import call_command

from common.file.models import UploadedFile


@pytest.fixture(autouse=True)
def empty_media(settings, tmp_path):
    settings.MEDIA_ROOT = tmp_path
    settings.DEFAULT_USER_AVATAR_FILE_NAME = 'default_avatar.jpg'
    settings.ANONYMOUS_USER_AVATAR_FILE_NAME = 'annoymous_avatar.jpg'


def test_empty_media_uses_bundled_avatars_and_repeated_startup_writes_nothing(settings, tmp_path):
    call_command('create_init_avatar')
    seeds = Path(settings.BASE_DIR) / 'common' / 'default_avatars'
    for uuid, name in (
        (settings.DEFAULT_USER_AVATAR_UUID, 'default_avatar.jpg'),
        (settings.ANONYMOUS_USER_AVATAR_UUID, 'annoymous_avatar.jpg'),
    ):
        avatar = UploadedFile.objects.get(pk=uuid)
        assert avatar.file_type == 'avatar'
        assert avatar.file.name == f'uploads/{name}'
        assert avatar.file_size == (seeds / name).stat().st_size
        assert Path(avatar.file.path).read_bytes() == (seeds / name).read_bytes()

    call_command('create_init_avatar')
    assert UploadedFile.objects.count() == 2
    assert len(list((tmp_path / 'uploads').iterdir())) == 2


def test_existing_avatar_is_preserved_and_missing_role_uses_its_custom_template(settings, tmp_path):
    templates = tmp_path / 'default_file'
    templates.mkdir()
    default = templates / settings.DEFAULT_USER_AVATAR_FILE_NAME
    default.write_bytes(b'original site logo')
    call_command('create_init_avatar')
    logo = UploadedFile.objects.get(pk=settings.DEFAULT_USER_AVATAR_UUID)
    anonymous = UploadedFile.objects.get(pk=settings.ANONYMOUS_USER_AVATAR_UUID)
    anonymous.delete()
    default.write_bytes(b'changed logo')
    settings.ANONYMOUS_USER_AVATAR_FILE_NAME = 'custom.jpg'
    (templates / 'custom.jpg').write_bytes(b'custom anonymous avatar')

    call_command('create_init_avatar')
    logo.refresh_from_db()
    assert Path(logo.file.path).read_bytes() == b'original site logo'
    anonymous = UploadedFile.objects.get(pk=settings.ANONYMOUS_USER_AVATAR_UUID)
    assert Path(anonymous.file.path).read_bytes() == b'custom anonymous avatar'

    with patch('builtins.input', return_value='n') as prompt:
        call_command('create_init_avatar', '--yes')
    prompt.assert_called_once()
    logo.refresh_from_db()
    assert Path(logo.file.path).read_bytes() == b'original site logo'


def test_missing_tracked_upload_is_restored_without_replacing_the_row(settings):
    call_command('create_init_avatar')
    avatar = UploadedFile.objects.get(pk=settings.DEFAULT_USER_AVATAR_UUID)
    original = UploadedFile.objects.filter(pk=avatar.pk).values().get()
    path = Path(avatar.file.path)
    contents = path.read_bytes()
    path.unlink()

    call_command('create_init_avatar')
    assert path.read_bytes() == contents
    assert UploadedFile.objects.filter(pk=avatar.pk).values().get() == original


def test_missing_custom_avatar_is_not_replaced_with_a_different_image(settings, tmp_path):
    templates = tmp_path / 'default_file'
    templates.mkdir()
    template = templates / settings.DEFAULT_USER_AVATAR_FILE_NAME
    template.write_bytes(b'custom avatar')
    call_command('create_init_avatar')
    avatar = UploadedFile.objects.get(pk=settings.DEFAULT_USER_AVATAR_UUID)
    path = Path(avatar.file.path)
    path.unlink()
    template.unlink()

    call_command('create_init_avatar')
    assert not path.exists()
    assert UploadedFile.objects.get(pk=avatar.pk).file_hash == avatar.file_hash
