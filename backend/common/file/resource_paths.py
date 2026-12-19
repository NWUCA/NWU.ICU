"""Path rules shared by the resource browser and the upload workflow."""

from .resource_directories import normalize_directory_path


class HiddenResourcePath(ValueError):
    """A well-formed path that the browser intentionally hides."""


def visible_name(name, *, allow_readme=False):
    return not name.startswith('.') and (allow_readme or name.casefold() != 'readme.md')


def normalize_visible_path(raw_path, *, allow_readme=False):
    path = normalize_directory_path(raw_path)
    parts = path.split('/')[1:]
    if any(':' in part or part.endswith((' ', '.')) for part in parts):
        raise ValueError('资料路径不合法')
    # Management must still be able to list and clean up legacy README.md folders.
    if any(not visible_name(part, allow_readme=allow_readme) for part in parts):
        raise HiddenResourcePath('资料路径不可见')
    return path


def upload_file_path(target_path, relative_path):
    if not relative_path or relative_path != relative_path.strip():
        raise ValueError('投稿文件路径不合法')
    # Concatenation preserves an erroneous leading slash for validation.
    path = normalize_visible_path(f'{target_path}/{relative_path}', allow_readme=True)
    # A README may describe a directory, but cannot be a parent of a new file.
    if any(not visible_name(part) for part in path.split('/')[:-1]):
        raise HiddenResourcePath('投稿目标目录不可见')
    return path


def resource_storage_path(root, normalized_path):
    """Reject aliases even inside the tree, including on paths yet to be published."""
    target = root
    for part in normalized_path.split('/'):
        if not part:
            continue
        target = target / part
        if target.is_symlink() or getattr(target, 'is_junction', lambda: False)():
            raise HiddenResourcePath('资料路径不能经过符号链接或目录联接')
    return target
