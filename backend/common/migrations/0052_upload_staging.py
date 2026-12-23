from django.conf import settings
from django.db import migrations, models


class Migration(migrations.Migration):
    dependencies = [
        migrations.swappable_dependency(settings.AUTH_USER_MODEL),
        ('common', '0051_r2_usage'),
    ]
    operations = [
        migrations.AlterField(
            model_name='resourceuploadrequest',
            name='uploaded_by',
            field=models.ForeignKey(
                null=True, on_delete=models.PROTECT, related_name='resource_upload_requests',
                to=settings.AUTH_USER_MODEL,
            ),
        ),
        migrations.AlterField(
            model_name='resourceuploadsubmission',
            name='uploaded_by',
            field=models.ForeignKey(
                null=True, on_delete=models.CASCADE, related_name='+', to=settings.AUTH_USER_MODEL,
            ),
        ),
        migrations.AddField(
            model_name='resourceuploadsubmission',
            name='guest_key',
            field=models.CharField(max_length=64, null=True),
        ),
        migrations.AddConstraint(
            model_name='resourceuploadsubmission',
            constraint=models.UniqueConstraint(
                fields=('guest_key', 'client_request_id'), name='unique_guest_upload_submission'
            ),
        ),
        migrations.AddConstraint(
            model_name='resourceuploadsubmission',
            constraint=models.CheckConstraint(
                condition=(
                    models.Q(uploaded_by__isnull=False, guest_key__isnull=True)
                    | models.Q(uploaded_by__isnull=True, guest_key__isnull=False)
                ),
                name='upload_submission_has_one_owner',
            ),
        ),
        migrations.AddField(
            model_name='resourceuploadfile',
            name='staging_key',
            field=models.CharField(db_index=True, editable=False, max_length=128, null=True),
        ),
    ]
