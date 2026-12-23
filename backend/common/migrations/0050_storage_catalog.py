import uuid

from django.db import migrations, models


class Migration(migrations.Migration):
    dependencies = [('common', '0049_resource_upload_submission')]
    operations = [
        migrations.CreateModel(
            name='StorageState',
            fields=[
                ('id', models.PositiveSmallIntegerField(default=1, primary_key=True, serialize=False)),
                ('authority', models.CharField(default='local', max_length=8)),
                ('mounts', models.JSONField(default=dict)),
                ('epoch', models.UUIDField(default=uuid.uuid4)),
                ('revision', models.UUIDField(default=uuid.uuid4)),
            ],
        ),
        migrations.CreateModel(
            name='StorageEntry',
            fields=[
                ('token', models.CharField(max_length=64, primary_key=True, serialize=False)),
                ('name', models.TextField()),
                ('parent', models.CharField(db_index=True, max_length=64)),
                ('directory', models.BooleanField()),
                ('size', models.BigIntegerField()),
                ('modified_ns', models.BigIntegerField()),
                ('digest', models.CharField(blank=True, max_length=64)),
                ('source', models.CharField(blank=True, max_length=160)),
            ],
        ),
        migrations.CreateModel(
            name='StorageChange',
            fields=[
                ('token', models.CharField(max_length=64, primary_key=True, serialize=False)),
                ('name', models.TextField()),
                ('generation', models.UUIDField()),
            ],
        ),
    ]
