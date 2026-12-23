from django.db import migrations, models


class Migration(migrations.Migration):
    dependencies = [('common', '0050_storage_catalog')]
    operations = [
        migrations.CreateModel(
            name='R2DownloadWindow',
            fields=[
                ('id', models.AutoField(auto_created=True, primary_key=True, serialize=False, verbose_name='ID')),
                ('minute', models.BigIntegerField()),
                ('client', models.CharField(max_length=64)),
                ('requests', models.PositiveIntegerField()),
                ('small_ranges', models.PositiveIntegerField()),
            ],
            options={'unique_together': {('minute', 'client')}},
        ),
        migrations.CreateModel(
            name='R2DailyUsage',
            fields=[
                ('day', models.DateField(primary_key=True, serialize=False)),
                ('writes', models.PositiveBigIntegerField(default=0)),
                ('reads', models.PositiveBigIntegerField(default=0)),
                ('node_reads', models.PositiveBigIntegerField(default=0)),
            ],
        ),
        migrations.CreateModel(
            name='R2UsageAlert',
            fields=[
                ('key', models.CharField(max_length=48, primary_key=True, serialize=False)),
                ('created_at', models.DateTimeField(auto_now_add=True)),
            ],
        ),
    ]
