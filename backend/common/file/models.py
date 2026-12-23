import uuid
from pathlib import PurePosixPath

from django.db import models

from user.models import User


def image_path(name):
    # Older avatar and editor uploads share uploads/ with normal attachments.
    return name.startswith('uploads/images/') or PurePosixPath(name).suffix.lower() in {
        '.avif',
        '.bmp',
        '.gif',
        '.heic',
        '.heif',
        '.ico',
        '.jfif',
        '.jpeg',
        '.jpg',
        '.png',
        '.svg',
        '.tif',
        '.tiff',
        '.webp',
    }


def user_upload_path(instance, filename):
    if instance.file_type in {'avatar', 'img'} and not image_path(filename):
        # The upload validator checks decoded images, even for extensionless files.
        return 'uploads/images/' + filename
    return 'uploads/' + filename


class UploadedFile(models.Model):
    id = models.UUIDField(primary_key=True, default=uuid.uuid4, editable=False)
    file = models.FileField(upload_to=user_upload_path)
    uploaded_at = models.DateTimeField(auto_now_add=True)
    created_by = models.ForeignKey(User, on_delete=models.SET_NULL, null=True)
    file_hash = models.CharField(max_length=64, null=True)
    file_name = models.CharField(max_length=256, null=True)
    file_size = models.IntegerField(null=True)
    file_type = models.CharField(
        choices=[('avatar', 'Avatar'), ('file', 'File'), ('img', 'Image')], default='file'
    )
    ref_count = models.IntegerField(default=0)


class ResourceUploadDirectoryBlacklist(models.Model):
    path = models.CharField(max_length=2048, unique=True)
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        ordering = ('path',)
        verbose_name = '投稿文件夹黑名单'
        verbose_name_plural = verbose_name


class ResourceUploadRequest(models.Model):
    STATUS_PENDING = 'pending'
    STATUS_PUBLISHING = 'publishing'
    STATUS_APPROVED = 'approved'
    STATUS_REJECTED = 'rejected'
    STATUS_PUBLISH_FAILED = 'publish_failed'
    STATUS_CHOICES = [
        (STATUS_PENDING, '未审核'),
        (STATUS_PUBLISHING, '发布中'),
        (STATUS_APPROVED, '审核通过'),
        (STATUS_REJECTED, '审核拒绝'),
        (STATUS_PUBLISH_FAILED, '发布异常'),
    ]

    uploaded_by = models.ForeignKey(
        User, on_delete=models.PROTECT, related_name='resource_upload_requests', null=True
    )
    target_path = models.TextField()
    creates_new_folder = models.BooleanField(default=False)
    status = models.CharField(
        max_length=16, choices=STATUS_CHOICES, default=STATUS_PENDING, db_index=True
    )
    total_size = models.BigIntegerField(default=0)
    created_at = models.DateTimeField(auto_now_add=True)
    updated_at = models.DateTimeField(auto_now=True)
    revision = models.PositiveIntegerField(default=1)
    reviewed_at = models.DateTimeField(null=True, blank=True)
    reviewed_by = models.ForeignKey(
        User,
        on_delete=models.SET_NULL,
        null=True,
        blank=True,
        related_name='reviewed_resource_upload_requests',
    )
    rejection_reason = models.TextField(blank=True)
    publish_error = models.TextField(blank=True)
    files_deleted_at = models.DateTimeField(null=True, blank=True)

    class Meta:
        ordering = ('-created_at',)
        permissions = [
            ('review_resource_uploads', 'Can review resource uploads'),
            ('manage_resource_files', 'Can manage published resource files'),
        ]

    def __str__(self):
        owner = self.uploaded_by.username if self.uploaded_by_id else '匿名投稿'
        return f'#{self.pk} {owner} -> {self.target_path}'


class ResourceUploadSubmission(models.Model):
    """Keep retry keys separate so older web and worker releases can use the same schema."""

    upload_request = models.OneToOneField(
        ResourceUploadRequest, primary_key=True, on_delete=models.CASCADE, related_name='submission'
    )
    uploaded_by = models.ForeignKey(User, on_delete=models.CASCADE, related_name='+', null=True)
    guest_key = models.CharField(max_length=64, null=True)
    client_request_id = models.UUIDField()
    fingerprint = models.CharField(max_length=64)

    class Meta:
        constraints = [
            models.UniqueConstraint(
                fields=('uploaded_by', 'client_request_id'), name='unique_resource_upload_submission'
            ),
            models.UniqueConstraint(
                fields=('guest_key', 'client_request_id'), name='unique_guest_upload_submission'
            ),
            models.CheckConstraint(
                condition=(
                    models.Q(uploaded_by__isnull=False, guest_key__isnull=True)
                    | models.Q(uploaded_by__isnull=True, guest_key__isnull=False)
                ),
                name='upload_submission_has_one_owner',
            ),
        ]


class ResourceUploadFile(models.Model):
    upload_request = models.ForeignKey(
        ResourceUploadRequest, on_delete=models.CASCADE, related_name='files'
    )
    file = models.FileField(upload_to='resource_uploads/%Y/%m/%d/')
    # New guest and private-bucket submissions are outside the permanent media catalog.
    staging_key = models.CharField(max_length=128, null=True, editable=False, db_index=True)
    original_name = models.CharField(max_length=512)
    relative_path = models.TextField()
    size = models.BigIntegerField()
    content_hash = models.CharField(max_length=64, blank=True)
    published_path = models.TextField(blank=True)
    published_at = models.DateTimeField(null=True, blank=True)

    @property
    def has_source(self):
        return bool(self.staging_key or self.file)

    def open_source(self):
        if self.staging_key:
            from .upload_staging import open_source

            return open_source(self)
        return self.file.open('rb')

    def __str__(self):
        return self.relative_path


class ResourcePublishJob(models.Model):
    STATUS_PENDING = 'pending'
    STATUS_PROCESSING = 'processing'
    STATUS_RETRY = 'retry'
    STATUS_SUCCEEDED = 'succeeded'
    STATUS_FAILED = 'failed'
    STATUS_CHOICES = [
        (STATUS_PENDING, '待处理'),
        (STATUS_PROCESSING, '处理中'),
        (STATUS_RETRY, '等待重试'),
        (STATUS_SUCCEEDED, '已完成'),
        (STATUS_FAILED, '失败'),
    ]

    upload_request = models.ForeignKey(
        ResourceUploadRequest, on_delete=models.CASCADE, related_name='publish_jobs'
    )
    revision = models.PositiveIntegerField()
    target_path = models.TextField()
    status = models.CharField(
        max_length=16, choices=STATUS_CHOICES, default=STATUS_PENDING, db_index=True
    )
    attempts = models.PositiveIntegerField(default=0)
    available_at = models.DateTimeField()
    locked_at = models.DateTimeField(null=True, blank=True)
    last_error = models.TextField(blank=True)
    created_at = models.DateTimeField(auto_now_add=True)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        constraints = [
            models.UniqueConstraint(
                fields=('upload_request', 'revision'), name='unique_resource_publish_job_revision'
            ),
        ]


class ResourceNotificationOutbox(models.Model):
    CHANNEL_TELEGRAM = 'telegram'
    CHANNEL_SITE_MESSAGE = 'site_message'
    CHANNEL_EMAIL = 'email'
    CHANNEL_CHOICES = [
        (CHANNEL_TELEGRAM, 'Telegram'),
        (CHANNEL_SITE_MESSAGE, '站内信'),
        (CHANNEL_EMAIL, '邮件'),
    ]
    STATUS_PENDING = 'pending'
    STATUS_PROCESSING = 'processing'
    STATUS_RETRY = 'retry'
    STATUS_SENT = 'sent'
    STATUS_FAILED = 'failed'
    STATUS_CHOICES = [
        (STATUS_PENDING, '待发送'),
        (STATUS_PROCESSING, '发送中'),
        (STATUS_RETRY, '等待重试'),
        (STATUS_SENT, '已发送'),
        (STATUS_FAILED, '失败'),
    ]

    event_key = models.CharField(max_length=255, unique=True)
    upload_request = models.ForeignKey(
        ResourceUploadRequest,
        on_delete=models.CASCADE,
        null=True,
        blank=True,
        related_name='notification_outbox',
    )
    recipient = models.ForeignKey(
        User, on_delete=models.CASCADE, null=True, blank=True, related_name='+'
    )
    sender = models.ForeignKey(User, on_delete=models.SET_NULL, null=True, blank=True, related_name='+')
    channel = models.CharField(max_length=24, choices=CHANNEL_CHOICES)
    subject = models.CharField(max_length=255, blank=True)
    body = models.TextField()
    result_snapshot = models.JSONField(default=dict, blank=True)
    aggregation_key = models.CharField(max_length=255, blank=True, db_index=True)
    status = models.CharField(
        max_length=16, choices=STATUS_CHOICES, default=STATUS_PENDING, db_index=True
    )
    attempts = models.PositiveIntegerField(default=0)
    available_at = models.DateTimeField()
    locked_at = models.DateTimeField(null=True, blank=True)
    sent_at = models.DateTimeField(null=True, blank=True)
    last_error = models.TextField(blank=True)
    created_at = models.DateTimeField(auto_now_add=True)
    updated_at = models.DateTimeField(auto_now=True)
