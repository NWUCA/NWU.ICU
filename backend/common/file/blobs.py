"""Immutable private blobs. No bucket URL or credentials are exposed to clients."""

import hashlib
import re
from contextlib import closing, contextmanager, suppress
from functools import lru_cache

import boto3
from botocore.config import Config
from botocore.exceptions import BotoCoreError, ClientError
from django.conf import settings
from django.core.exceptions import ImproperlyConfigured

from . import r2_usage

PREFIX = 'blobs/v1/'
CHUNK = 1024 * 1024


def checksum(stream):
    digest = hashlib.sha256()
    size = 0
    while chunk := stream.read(CHUNK):
        digest.update(chunk)
        size += len(chunk)
    return digest.hexdigest(), size


def object_key(digest):
    if not re.fullmatch('[a-f0-9]{64}', digest):
        raise ValueError('Invalid object digest')
    return PREFIX + digest


@lru_cache(maxsize=2)
def _client(account, access, secret):
    if not re.fullmatch('[a-f0-9]{32}', account) or not access or not secret:
        raise ImproperlyConfigured('Invalid R2 configuration')
    s3 = boto3.client(
        's3',
        endpoint_url=f'https://{account}.r2.cloudflarestorage.com',
        region_name='auto',
        aws_access_key_id=access,
        aws_secret_access_key=secret,
        config=Config(
            signature_version='s3v4',
            s3={'addressing_style': 'path'},
            request_checksum_calculation='when_required',
            response_checksum_validation='when_required',
            connect_timeout=5,
            read_timeout=45,
            retries={'total_max_attempts': 3, 'mode': 'standard'},
        ),
    )
    s3.meta.events.register('before-send.s3', r2_usage.before_send)
    return s3


def client():
    return _client(settings.R2_ACCOUNT_ID, settings.R2_ACCESS_KEY_ID, settings.R2_SECRET_ACCESS_KEY)


@contextmanager
def storage_errors():
    try:
        yield
    except ClientError as exc:
        if exc.response['ResponseMetadata']['HTTPStatusCode'] == 404:
            raise FileNotFoundError('Missing R2 object') from exc
        raise OSError('Private object request rejected') from exc
    except BotoCoreError as exc:
        raise OSError('Private object service unavailable') from exc


def coordinates(digest):
    return {'Bucket': settings.R2_BUCKET, 'Key': object_key(digest)}


def read_blob(digest, size, interval=None):
    params = coordinates(digest)
    expected = size
    if interval is not None:
        start, end = interval
        params['Range'] = f'bytes={start}-{end}'
        expected = end - start + 1
    with storage_errors():
        result = client().get_object(**params)
        if result['ContentLength'] != expected or (
            interval is not None and result.get('ContentRange') != f'bytes {start}-{end}/{size}'
        ):
            result['Body'].close()
            raise OSError('Invalid object size or range')
        return result['Body']


def verify_blob(digest, size, *, full=True):
    with storage_errors():
        if full:
            with closing(read_blob(digest, size)) as stream:
                if checksum(stream) != (digest, size):
                    raise OSError('Object checksum mismatch')
        elif client().head_object(**coordinates(digest))['ContentLength'] != size:
            raise OSError('Object size mismatch')


def _multipart(params, stream, condition):
    upload = client().create_multipart_upload(**params)
    args = {**params, 'UploadId': upload['UploadId']}
    parts = []
    try:
        while chunk := stream.read(32 * CHUNK):
            part = client().upload_part(**args, PartNumber=len(parts) + 1, Body=chunk)
            parts.append({'PartNumber': len(parts) + 1, 'ETag': part['ETag']})
        client().complete_multipart_upload(**args, MultipartUpload={'Parts': parts}, **condition)
    except Exception:
        with suppress(ClientError, BotoCoreError):
            client().abort_multipart_upload(**args)
        raise


def repair_blob(stream, digest, size):
    """Explicit repair only. Replace a corrupt version if its ETag is still current."""
    with storage_errors():
        params = coordinates(digest)
        current = client().head_object(**params)
        with closing(client().get_object(**params, IfMatch=current['ETag'])['Body']) as source:
            if checksum(source) == (digest, size):
                return
        stream.seek(0)
        if checksum(stream) != (digest, size):
            raise OSError('Unverified repair source')
        store_blob(stream, digest, size, replace_etag=current['ETag'])


def store_blob(stream, digest, size, *, replace_etag=None):
    """A collision/retry is successful only after reading back the correct bytes."""
    params = coordinates(digest)
    condition = {'IfMatch': replace_etag} if replace_etag else {'IfNoneMatch': '*'}
    with storage_errors():
        stream.seek(0)
        try:
            if size > 128 * CHUNK:
                _multipart(params, stream, condition)
            else:
                client().put_object(**params, Body=stream, ContentLength=size, **condition)
        except ClientError as exc:
            if exc.response['ResponseMetadata']['HTTPStatusCode'] != 412:
                raise
        verify_blob(digest, size)


def list_blobs():
    with storage_errors():
        for page in (
            client().get_paginator('list_objects_v2').paginate(Bucket=settings.R2_BUCKET, Prefix=PREFIX)
        ):
            for obj in page.get('Contents', ()):
                yield obj['Key'][len(PREFIX) :], obj['Size']
