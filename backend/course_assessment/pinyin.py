"""Select one implementation per process, without importing Django or either dictionary eagerly."""

import logging
import os
from functools import cache

logger = logging.getLogger(__name__)


@cache
def get_backend():
    mode = os.environ.get('PINYIN_BACKEND', 'auto').strip().lower()
    if mode not in {'auto', 'rust', 'python'}:
        raise ValueError('PINYIN_BACKEND must be auto, rust or python')
    if mode != 'python':
        try:
            import nwu_pinyin

            for name in ('to_pinyin', 'get_search_highlight_ranges'):
                if not callable(getattr(nwu_pinyin, name, None)):
                    raise ImportError(f'nwu_pinyin is missing {name}')
            return nwu_pinyin
        except ImportError as exc:
            if mode == 'rust':
                raise
            logger.warning('Rust pinyin unavailable, using Python (%s)', exc)

    from . import _python_pinyin

    return _python_pinyin


def to_pinyin(text):
    return get_backend().to_pinyin(text)
