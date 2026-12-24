"""Public, read-only browsing of the configured resource tree on Windows/Linux."""
import hashlib
import mimetypes
import posixpath
from datetime import datetime, timezone
from pathlib import Path
from urllib.parse import quote

from django.conf import settings
from django.http import FileResponse, Http404, HttpResponse, StreamingHttpResponse
from django.utils.cache import get_conditional_response
from django.utils.http import content_disposition_header, http_date
from rest_framework import serializers
from rest_framework.exceptions import APIException, ValidationError
from rest_framework.permissions import AllowAny
from rest_framework.views import APIView

from scripts.export_resource_tree import (
    SEARCH_ORDER,
    resource_name_key,
    search_order_key,
)
from utils.utils import return_response

from . import blobs, delivery, page_assets, storage
from .download_trace import TRACE_HEADER, download_trace
from .page_assets import README_LIMIT
from .r2_limits import client_key, limit_download, range_bounds
from .resource_access import ResourceAccess
from .resource_directories import (
    ResourceDirectoryCacheError,
    read_resource_directory_cache,
)
from .resource_limits import (
    authorize_resource,
    check_download_gate,
    download_gate_enabled,
    require_resource_ticket,
)
from .resource_paths import (
    HiddenResourcePath,
    normalize_visible_path,
    resource_storage_path,
    visible_name,
)
from .resource_statistics import record_download

RESOURCE_PAGE_SIZE = 100


class ResourceUnavailable(APIException):
    status_code = 503
    default_detail = '资料目录暂时无法访问，请稍后重试。'


def resource_root():
    if storage.primary():
        root = storage.CatalogPath()
        if not root.is_dir():
            raise ResourceUnavailable()
        return root
    configured = getattr(settings, 'RESOURCE_STORAGE_ROOT', None)
    if not configured:
        raise ResourceUnavailable()
    try:
        root = Path(configured).resolve(strict=True)
        if not root.is_dir():
            raise ResourceUnavailable()
        return root
    except (OSError, RuntimeError) as error:
        raise ResourceUnavailable() from error


def normalize_resource_path(raw_path, *, allow_readme=False):
    try:
        return normalize_visible_path(raw_path, allow_readme=allow_readme)
    except HiddenResourcePath:
        raise Http404
    except ValueError:
        raise ValidationError({'path': '资料路径不合法。'})


def resolve_resource(raw_path, *, allow_readme=False):
    path = normalize_resource_path(raw_path, allow_readme=allow_readme)
    root = resource_root()
    try:
        target = resource_storage_path(root, path).resolve(strict=True)
        target.relative_to(root)
        if any(part.startswith('.') for part in target.relative_to(root).parts):
            raise Http404
        if not allow_readme and target.name.casefold() == 'readme.md':
            raise Http404
    except (OSError, RuntimeError, ValueError) as error:
        raise Http404 from error
    return target, path


def entry_metadata(target, path, *, stat=None):
    stat = stat or target.stat()
    return {
        'name': target.name,
        'path': path,
        'type': 'directory' if target.is_dir() else 'file',
        'size': None if target.is_dir() else stat.st_size,
        'modified_at': datetime.fromtimestamp(stat.st_mtime, timezone.utc).isoformat(),
    }


def read_directory_readme(directory):
    candidates = sorted(
        (p for p in directory.iterdir() if p.name.casefold() == 'readme.md'),
        key=lambda p: (p.name != 'readme.md', p.name),
    )
    for candidate in candidates:
        if candidate.is_symlink() or not candidate.is_file():
            continue
        try:
            if isinstance(candidate, storage.CatalogPath):
                entry = candidate.entry
                if entry.size > README_LIMIT:
                    return '', '目录说明超过 1 MB，暂时无法显示。'
                raw = page_assets.read(entry, 'readme')
            else:
                with candidate.open('rb') as source:
                    raw = source.read(README_LIMIT + 1)
            if len(raw) > README_LIMIT:
                return '', '目录说明超过 1 MB，暂时无法显示。'
            for encoding in ('utf-8-sig', 'gb18030'):
                try:
                    return raw.decode(encoding), ''
                except UnicodeDecodeError:
                    pass
            return raw.decode('utf-8', errors='replace'), ''
        except OSError:
            return '', '目录说明暂时无法读取。'
    return '', ''


def browse_resource(raw_path, user=None):
    """One permission/path-checked representation for HTML and the JSON API."""
    target, path = resolve_resource(raw_path)
    access = ResourceAccess(user)
    access.require(path)
    try:
        contents = entry_metadata(target, path)
        contents['download_gate_enabled'] = download_gate_enabled()
        contents['indexable'] = access.mode(path) == 'public'
        directory = target if target.is_dir() else target.parent
        contents['readme'], contents['readme_warning'] = read_directory_readme(directory)
        if target.is_dir():
            entries = []
            for child in target.iterdir():
                if not visible_name(child.name):
                    continue
                child_path = posixpath.join(path, child.name)
                if not access.allowed(child_path):
                    continue
                try:
                    if isinstance(child, storage.CatalogPath):
                        normalize_resource_path(child_path)
                        resolved = child
                    else:
                        resolved, _ = resolve_resource(child_path)
                    if resolved.is_dir() or resolved.is_file():
                        entries.append(entry_metadata(resolved, child_path))
                except (Http404, ValidationError, OSError):
                    continue
            contents['entries'] = sorted(entries, key=resource_name_key)
            contents['page_size'] = RESOURCE_PAGE_SIZE
        elif not target.is_file():
            raise Http404
    except OSError as error:
        raise ResourceUnavailable() from error
    return contents


class ResourceBrowseView(APIView):
    permission_classes = [AllowAny]

    def get(self, request):
        response = return_response(
            contents=browse_resource(request.query_params.get('path', '/'), request.user)
        )
        response['Cache-Control'] = 'no-store'
        return response


def resource_search_index():
    try:
        return read_resource_directory_cache()
    except ResourceDirectoryCacheError as error:
        raise ResourceUnavailable('资料搜索索引暂时不可用，请先按目录浏览。') from error


def matching_resources(keyword, user=None, *, entries=None, access=None):
    """Search indexed metadata with live ACLs; browsing/downloads check disk."""
    if entries is None:
        entries = resource_search_index()['entries']
    matches = []
    access = access or ResourceAccess(user)
    keyword = keyword.casefold()
    for entry in entries:
        name = entry.get('name', '')
        path = entry.get('path', '')
        if (
            entry.get('type') not in {'file', 'directory'}
            or path == '/'
            or not visible_name(name)
            or keyword not in name.casefold()
        ):
            continue
        try:
            path = normalize_resource_path(path)
            if name != posixpath.basename(path) or not access.allowed(path):
                continue
        except (Http404, ValidationError):
            continue
        matches.append(
            {
                'name': name,
                'path': path,
                'type': entry['type'],
                'size': entry.get('size'),
                'modified_at': entry.get('modified_at'),
            }
        )
    return matches


def search_resources(keyword, page, page_size, user=None):
    matches = [
        {
            'name': metadata['name'],
            'size': metadata['size'] or 0,
            'path': posixpath.dirname(metadata['path']),
            'type': 'dir' if metadata['type'] == 'directory' else 'file',
            'url': '/disk',
        }
        for metadata in matching_resources(keyword, user)
    ]
    matches.sort(key=lambda item: (item['type'] != 'dir', item['path'], item['name'].casefold()))
    total = len(matches)
    return {
        'total_pages': (total + page_size - 1) // page_size,
        'current_page': page,
        'has_next': total > page * page_size,
        'has_previous': page > 1,
        'total_count': total,
    }, matches[(page - 1) * page_size : page * page_size]


class ResourceSearchSerializer(serializers.Serializer):
    q = serializers.CharField(max_length=200)
    path = serializers.CharField(max_length=4096, default='/', trim_whitespace=False)
    page = serializers.IntegerField(min_value=1, default=1)
    clamp_page = serializers.BooleanField(default=False)
    sort = serializers.ChoiceField(choices=['name', 'modified', 'size'], default='name')
    direction = serializers.ChoiceField(choices=['asc', 'desc'], required=False)
    type = serializers.ChoiceField(choices=['all', 'file', 'directory'], default='all')


class ResourceAuthorizeSerializer(serializers.Serializer):
    path = serializers.CharField(max_length=4096, trim_whitespace=False)
    inline = serializers.BooleanField(default=False)


class ResourceFileAuthorizeView(APIView):
    permission_classes = [AllowAny]

    def post(self, request):
        serializer = ResourceAuthorizeSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        path = normalize_resource_path(serializer.validated_data['path'])
        target, path = resolve_resource(path)
        ResourceAccess(request.user).require(path)
        if not target.is_file():
            raise Http404
        url, expires_in = authorize_resource(request, path, serializer.validated_data['inline'])
        return return_response(
            contents={
                'url': url,
                'expires_in': expires_in,
                'gate_enabled': download_gate_enabled(),
            }
        )


class ResourceTransferSerializer(serializers.Serializer):
    path = serializers.CharField(max_length=4096, trim_whitespace=False)
    resume = serializers.CharField(max_length=32768, required=False)


class ResourceTransferView(APIView):
    permission_classes = [AllowAny]

    def post(self, request):
        serializer = ResourceTransferSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        query = serializer.validated_data
        target, path = resolve_resource(query['path'])
        ResourceAccess(request.user).require(path)
        if not target.is_file():
            raise Http404
        resume = query.get('resume')
        try:
            stat = target.stat()
        except OSError as error:
            raise Http404 from error
        metadata = entry_metadata(target, path, stat=stat)
        remote = isinstance(target, storage.CatalogPath)
        version = target.entry.digest if remote else f'{stat.st_mtime_ns:x}-{stat.st_size:x}'
        if remote and settings.R2_BROWSER_DIRECT_ENABLED:
            if not resume:
                check_download_gate(request, path)
            grant = delivery.browser_transfer(request, path, target.entry, resume)
            if not resume:
                # An accepted download, not a measured object read or a completion.
                record_download(request, path)
        else:
            if resume:
                raise Http404
            url, ttl = authorize_resource(request, path)
            grant = {'url': f'{url}&v={version}', 'expires_in': ttl, 'resume': None}
        response = return_response(contents={**metadata, 'version': version, **grant})
        response['Cache-Control'] = 'private, no-store'
        response['Referrer-Policy'] = 'no-referrer'
        return response


def search_resource_page(params, user):
    """Use the same search, visibility rules and pagination for HTML and JSON."""
    serializer = ResourceSearchSerializer(data=params)
    serializer.is_valid(raise_exception=True)
    query = serializer.validated_data
    path = normalize_resource_path(query['path'])
    access = ResourceAccess(user)
    access.require(path)
    index = resource_search_index()
    entries = index['entries']
    if path != '/':
        current = next((entry for entry in entries if entry.get('path') == path), None)
        if not current or current.get('type') not in {'file', 'directory'}:
            raise Http404
        if current['type'] == 'file':
            path = posixpath.dirname(path)
    matches = matching_resources(query['q'], entries=entries, access=access)
    if query['type'] != 'all':
        matches = [item for item in matches if item['type'] == query['type']]
    # Stable ties keep paginated results deterministic. Apply locality before
    # slicing, so current-folder files cannot fall behind remote folders.
    if index.get('search_order') != SEARCH_ORDER:
        matches.sort(key=search_order_key)
    descending = query.get('direction', 'asc' if query['sort'] == 'name' else 'desc') == 'desc'
    if query['sort'] == 'modified':
        matches.sort(key=lambda item: item['modified_at'] or '', reverse=descending)
    elif query['sort'] == 'size':
        matches.sort(key=lambda item: item['size'] or 0, reverse=descending)
    elif descending:
        matches.reverse()
    matches.sort(
        key=lambda item: (posixpath.dirname(item['path']) != path, item['type'] != 'directory')
    )
    page_size = RESOURCE_PAGE_SIZE
    page = query['page']
    # Saved disk links can outlive results. Infinite-scroll callers still need
    # an empty page after the end, so never append the last page twice.
    if query['clamp_page']:
        page = min(page, max(1, (len(matches) + page_size - 1) // page_size))
    return {
        'entries': matches[(page - 1) * page_size : page * page_size],
        'total_count': len(matches),
        'page': page,
        'page_size': page_size,
    }


class ResourceSearchView(APIView):
    permission_classes = [AllowAny]

    def get(self, request):
        response = return_response(contents=search_resource_page(request.query_params, request.user))
        response['Cache-Control'] = 'private, no-store'
        return response


# Never serve uploaded HTML/SVG as a same-origin active document.
INLINE_TYPES = {
    '.pdf': 'application/pdf',
    '.png': 'image/png',
    '.jpg': 'image/jpeg',
    '.jpeg': 'image/jpeg',
    '.gif': 'image/gif',
    '.webp': 'image/webp',
    '.avif': 'image/avif',
    '.txt': 'text/plain; charset=utf-8',
}


def stream_range(source, start, length):
    try:
        source.seek(start)
        while length > 0:
            chunk = source.read(min(length, 64 * 1024))
            if not chunk:
                break
            length -= len(chunk)
            yield chunk
    finally:
        source.close()


class ResourceFileView(APIView):
    permission_classes = [AllowAny]

    def finalize_response(self, request, response, *args, **kwargs):
        response = super().finalize_response(request, response, *args, **kwargs)
        if response.status_code not in (200, 206, 304):
            response['Cache-Control'] = 'private, no-store'
        return response

    def check_download_access(self, request, path, inline):
        require_resource_ticket(request, path, inline)

    def get(self, request):
        target, path = resolve_resource(request.query_params.get('path', '/'))
        access = ResourceAccess(request.user)
        access.require(path)
        if not target.is_file():
            raise Http404
        inline = request.query_params.get('inline') == '1' and target.suffix.lower() in INLINE_TYPES
        self.check_download_access(request, path, inline)
        automatic = (
            request.query_params.get('thumbnail') == '1'
            or request.headers.get('Sec-Fetch-Dest') == 'image'
        )
        if automatic and (not inline or target.suffix.lower() not in page_assets.IMAGE_SUFFIXES):
            raise Http404
        try:
            stat = target.stat()
        except OSError as error:
            raise Http404 from error
        size = stat.st_size
        content_type = (
            INLINE_TYPES[target.suffix.lower()]
            if inline
            else (mimetypes.guess_type(target.name)[0] or 'application/octet-stream')
        )
        modified_at = stat.st_mtime_ns // 1_000_000_000
        modified = http_date(modified_at)
        etag = f'"{stat.st_mtime_ns:x}-{size:x}"'
        remote = preview = None
        if automatic and isinstance(target, storage.CatalogPath):
            try:
                preview = page_assets.read(target.entry, 'thumbnail')
            except OSError as error:
                raise Http404 from error
            size = len(preview)
            etag = f'"{hashlib.sha256(preview).hexdigest()}"'
            content_type = 'image/webp'
        elif isinstance(target, storage.CatalogPath):
            remote = target.entry
            etag = f'"{remote.digest}"'
        elif not automatic:
            remote = storage.trial_entry(path, stat)
        if 'v' in request.query_params and request.query_params['v'] != etag.strip('"'):
            return HttpResponse(status=412)
        # Recheck the live ACL and ticket/quota above on every request. Evaluate
        # validators before Range, opening the file, counting it or handing it to nginx.
        revalidate = (
            access.mode(path) == 'public'
            and not download_gate_enabled()
            and 'access' not in request.query_params
        )
        cache_control = 'private, no-cache' if revalidate else 'private, no-store'
        if revalidate:
            conditional = get_conditional_response(request, etag=etag, last_modified=modified_at)
            if conditional is not None:
                if conditional.status_code == 304:
                    conditional['ETag'] = etag
                    conditional['Last-Modified'] = modified
                    conditional['Cache-Control'] = cache_control
                return conditional

        trace = download_trace(
            request, kind='preview' if inline else 'attachment', resource=path, version=etag
        )
        range_header = request.headers.get('Range', '')
        if request.headers.get('If-Range', etag) not in {etag, modified}:
            range_header = ''
        start = 0
        if range_header:
            try:
                start, end = range_bounds(range_header, size)
            except ValueError:
                response = HttpResponse(status=416)
                response['Content-Range'] = f'bytes */{size}'
                response[TRACE_HEADER] = trace
                return response
        node = None
        # Version-pinned worker fetches reject redirects, even after a config change.
        if revalidate and remote and 'v' not in request.query_params:
            node = delivery.choose_node(request, size, inline)
        if node:
            track = request.method == 'GET' and request.query_params.get('inline') != '1' and start == 0
            return delivery.redirect(node, path, remote, inline, trace, request, track)
        if preview is not None:
            data = preview[start : end + 1] if range_header else preview
            response = HttpResponse(
                b'' if request.method == 'HEAD' else data, content_type=content_type
            )
            response['Content-Length'] = str(len(data))
            if range_header:
                response.status_code = 206
                response['Content-Range'] = f'bytes {start}-{end}/{size}'
        elif remote:
            if request.method == 'HEAD':
                response = HttpResponse(content_type=content_type)
            else:
                limited = limit_download(client_key(request), end - start + 1 if range_header else None)
                if limited is not None:
                    return limited
                try:
                    source = blobs.read_blob(
                        remote.digest, size, (start, end) if range_header else None
                    )
                except OSError as error:
                    raise ResourceUnavailable() from error
                response = StreamingHttpResponse(
                    iter(lambda: source.read(256 * 1024), b''), content_type=content_type
                )
                response._resource_closers.append(source.close)
            response['Content-Length'] = str(end - start + 1 if range_header else size)
            if range_header:
                response.status_code = 206
                response['Content-Range'] = f'bytes {start}-{end}/{size}'
        elif settings.RESOURCE_DOWNLOAD_X_ACCEL:
            response = HttpResponse(content_type=content_type)
            response[
                'X-Accel-Redirect'
            ] = f'/_protected/resources{quote(path, safe="/")}?nwu_trace={trace}'
        else:
            try:
                source = target.open('rb')
            except OSError as error:
                raise Http404 from error
            if range_header:
                response = StreamingHttpResponse(
                    stream_range(source, start, end - start + 1), status=206, content_type=content_type
                )
                response['Content-Length'] = str(end - start + 1)
                response['Content-Range'] = f'bytes {start}-{end}/{size}'
                # The iterator may be closed before its first read.
                response._resource_closers.append(source.close)
            else:
                response = FileResponse(source, content_type=content_type)
        response['Content-Disposition'] = content_disposition_header(not inline, target.name)
        if not response.has_header('X-Accel-Redirect'):
            response[TRACE_HEADER] = trace
        response['Accept-Ranges'] = 'bytes'
        response['Last-Modified'] = modified
        response['ETag'] = etag
        response['X-Content-Type-Options'] = 'nosniff'
        response['Content-Security-Policy'] = "sandbox; default-src 'none'"
        response['Cache-Control'] = cache_control
        if request.method == 'GET' and request.query_params.get('inline') != '1' and start == 0:
            record_download(request, path)
        return response
