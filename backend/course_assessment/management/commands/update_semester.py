from datetime import date

from django.core.management.base import BaseCommand, CommandError
from django.db import connection, transaction

from course_assessment.models import Semeseter


class Command(BaseCommand):
    help = 'Add missing semesters without renaming existing ones.'

    def add_arguments(self, parser):
        parser.add_argument(
            '--start_year', type=int, default=2017, help='The starting year for the semester update'
        )

    def handle(self, *args, **options):
        start_year = options['start_year']
        today = date.today()
        if not 1 <= start_year <= today.year:
            raise CommandError(f'--start_year must be between 1 and {today.year}.')

        expected = [
            f'{year:04d}-{season}'
            for year in range(start_year, today.year + 1)
            for month, season in ((3, '春'), (7, '秋'))
            if year < today.year or month <= today.month
        ]
        with transaction.atomic():
            # Names are not unique. Serialize concurrent initialization and cron
            # even on an empty table, while allowing ordinary reads.
            if connection.vendor == 'postgresql':
                table = connection.ops.quote_name(Semeseter._meta.db_table)
                with connection.cursor() as cursor:
                    cursor.execute(f'LOCK TABLE {table} IN SHARE ROW EXCLUSIVE MODE')
            existing = set(Semeseter.objects.values_list('name', flat=True))
            missing = [Semeseter(name=name) for name in expected if name not in existing]
            Semeseter.objects.bulk_create(missing)
        self.stdout.write(f'Added {len(missing)} semesters.')
