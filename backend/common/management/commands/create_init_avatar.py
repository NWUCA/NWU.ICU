from hashlib import sha256
from pathlib import Path

from django.conf import settings
from django.core.files import File
from django.core.management.base import BaseCommand

from common.file.models import UploadedFile
from common.file.references import file_lifecycle

# Keep the original names so the two paths moved out of media/uploads can be identified.
AVATAR_SEEDS = Path(__file__).resolve().parents[2] / 'default_avatars'


def restore_missing_seed(avatar, seed):
    """Repair only a former tracked upload with exactly the original contents."""
    name = avatar.file.name
    storage = avatar.file.storage
    if (
        avatar.file_type != 'avatar'
        or avatar.created_by_id is not None
        or name != f'uploads/{seed.name}'
        or storage.exists(name)
        or avatar.file_hash != sha256(seed.read_bytes()).hexdigest()
    ):
        return False

    with seed.open('rb') as source:
        saved_name = storage.save(name, File(source))
    if saved_name != name:
        # Another writer created the original. Discard only our unused copy.
        storage.delete(saved_name)
        return False
    return True


class Command(BaseCommand):
    help = 'Create init avatar'

    def add_arguments(self, parser):
        parser.add_argument(
            '-y', '--yes', action='store_true', help='Prompt before replacing existing avatars'
        )

    def handle(self, *args, **options):
        file_dir = Path(settings.MEDIA_ROOT) / 'default_file'
        avatars = (
            (
                settings.DEFAULT_USER_AVATAR_UUID,
                settings.DEFAULT_USER_AVATAR_FILE_NAME,
                AVATAR_SEEDS / 'default_avatar.jpg',
            ),
            (
                settings.ANONYMOUS_USER_AVATAR_UUID,
                settings.ANONYMOUS_USER_AVATAR_FILE_NAME,
                AVATAR_SEEDS / 'annoymous_avatar.jpg',
            ),
        )

        for uuid, file_name, seed in avatars:
            overwrite = options['yes'] and UploadedFile.objects.filter(pk=uuid).exists()
            if overwrite:
                confirm = input(f'File {file_name} with uuid={uuid} already exists. Overwrite? (Y/n): ')
                if confirm.lower() == 'n':
                    self.stdout.write(self.style.WARNING('Operation cancelled.'))
                    return

            with file_lifecycle():
                existing = UploadedFile.objects.filter(pk=uuid).first()
                if existing and not overwrite:
                    if restore_missing_seed(existing, seed):
                        self.stdout.write(self.style.SUCCESS(f'Restored {existing.file.name}'))
                    continue

                source = file_dir / file_name
                if not source.is_file():
                    source = seed
                with source.open('rb') as stream:
                    if existing:
                        existing.delete()
                    image = File(stream, name=source.name)
                    UploadedFile.objects.create(
                        id=uuid,
                        file=image,
                        file_size=image.size,
                        file_type='avatar',
                        file_name=image.name,
                    )
                self.stdout.write(
                    self.style.SUCCESS(f'Successfully created {source.name} with uuid={uuid}')
                )
