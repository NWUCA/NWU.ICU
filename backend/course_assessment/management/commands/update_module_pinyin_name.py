from django.core.management.base import BaseCommand
from django.db import transaction

from course_assessment.models import Course, Review, Teacher


class Command(BaseCommand):
    help = 'Updates the pinyin field for all existing module records'

    def add_arguments(self, parser):
        parser.add_argument('module_name', type=str, help='module name')

    def handle(self, *args, **options):
        module_name = options['module_name'].lower()
        module_dict = {
            'teacher': Teacher,
            'course': Course,
            'review': Review,
        }
        module = module_dict.get(module_name)
        if module is None:
            self.stdout.write('invalid module name')
            return
        self.stdout.write(f'Starting to update {module_name} pinyin...')
        items = module.objects.all()
        total = items.count()
        updated = 0

        with transaction.atomic():
            for item in items.iterator():
                # The same pre_save handlers as normal writes populate this field.
                item.save(update_fields=['pinyin'])
                updated += 1
                if updated % 100 == 0:
                    self.stdout.write(f'Updated {updated}/{total} {module_name}')

        self.stdout.write(
            self.style.SUCCESS(f'Successfully updated pinyin for {updated} {module_name}')
        )
