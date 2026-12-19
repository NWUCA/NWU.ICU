from django.conf import settings
from django.db import migrations, models


class Migration(migrations.Migration):
    dependencies = [
        migrations.swappable_dependency(settings.AUTH_USER_MODEL),
        ('common', '0048_announcement_system_notifications'),
    ]

    operations = [
        migrations.CreateModel(
            name='ResourceUploadSubmission',
            fields=[
                ('upload_request', models.OneToOneField(
                    on_delete=models.CASCADE, primary_key=True, related_name='submission',
                    serialize=False, to='common.resourceuploadrequest',
                )),
                ('uploaded_by', models.ForeignKey(
                    on_delete=models.CASCADE, related_name='+', to=settings.AUTH_USER_MODEL,
                )),
                ('client_request_id', models.UUIDField()),
                ('fingerprint', models.CharField(max_length=64)),
            ],
            options={
                'constraints': [
                    models.UniqueConstraint(
                        fields=('uploaded_by', 'client_request_id'),
                        name='unique_resource_upload_submission',
                    ),
                ],
            },
        ),
    ]
