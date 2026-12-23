import django.db.models.deletion
from django.db import migrations, models

import common.file.models


class Migration(migrations.Migration):
    dependencies = [('common', '0052_upload_staging')]

    operations = [
        migrations.AlterField(
            model_name='uploadedfile',
            name='file',
            field=models.FileField(upload_to=common.file.models.user_upload_path),
        ),
        migrations.AddField(
            model_name='storageentry',
            name='local_only',
            field=models.BooleanField(db_default=False, default=False),
        ),
        migrations.CreateModel(
            name='StoragePage',
            fields=[
                (
                    'entry',
                    models.OneToOneField(
                        on_delete=django.db.models.deletion.CASCADE,
                        primary_key=True,
                        serialize=False,
                        to='common.storageentry',
                    ),
                ),
                ('digest', models.CharField(max_length=64)),
                ('kind', models.CharField(max_length=12)),
                ('data', models.BinaryField()),
            ],
        ),
    ]
