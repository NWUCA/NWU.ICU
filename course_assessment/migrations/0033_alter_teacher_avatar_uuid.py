from django.db import migrations, models


class Migration(migrations.Migration):
    dependencies = [('course_assessment', '0032_recalculate_course_ratings')]

    operations = [
        migrations.AlterField(
            model_name='teacher',
            name='avatar_uuid',
            field=models.UUIDField(blank=True, null=True),
        ),
    ]
