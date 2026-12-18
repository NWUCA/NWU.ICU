"""Build the read-only Rust tables from the same pypinyin data as the Python fallback."""

import struct
import sys
from pathlib import Path

import pypinyin
from pypinyin.constants import PHRASES_DICT, PINYIN_DICT, RE_HANS


def make_tables(output):
    # Review segmentation and compare both engines before upgrading the dictionary.
    if pypinyin.__version__ != '0.52.0' or not PHRASES_DICT:
        raise RuntimeError('Expected pypinyin 0.52.0 with the full phrase dictionary')

    pool = bytearray(b'\0\0')
    offsets = {}

    def intern(text):
        if text not in offsets:
            encoded = text.encode()
            offsets[text] = len(pool)
            pool.extend(struct.pack('<H', len(encoded)))
            pool.extend(encoded)
        return offsets[text]

    # Single-character entries use 0 for non-Han, 1 for unmapped Han and
    # otherwise an offset into the length-prefixed UTF-8 pool.
    singles = bytearray()
    folds = bytearray()
    last_han = 0
    for cp in range(sys.maxunicode + 1):
        char = chr(cp)
        offset = 0
        if RE_HANS.fullmatch(char):
            last_han = cp
            py = ''.join(pypinyin.lazy_pinyin(char)) if cp in PINYIN_DICT else char
            if py != py.casefold():
                raise ValueError(f'Unexpected case-sensitive reading for U+{cp:04X}')
            offset = 1 if py == char else intern(py)
        singles.extend(struct.pack('<I', offset))
        if char != char.casefold():
            folds.extend(struct.pack('<II', cp, intern(char.casefold())))
    del singles[4 * (last_han + 1) :]

    # Flatten the prefix tree breadth first. Children occupy a sorted, contiguous slice.
    root = {}
    for word in sorted(PHRASES_DICT):
        if RE_HANS.fullmatch(word):
            node = root
            for char in word:
                node = node.setdefault(ord(char), {})
            node[None] = intern(''.join(pypinyin.lazy_pinyin(word)))
    queue = [(0, root)]
    tree = bytearray()
    for code, node in queue:
        first = len(queue)
        queue.extend((cp, node[cp]) for cp in sorted(k for k in node if k is not None))
        tree.extend(struct.pack('<IIII', code, first, len(queue) - first, node.get(None, 0)))

    output.mkdir(parents=True, exist_ok=True)
    for name, data in [('single', singles), ('fold', folds), ('tree', tree), ('pool', pool)]:
        (output / f'{name}.bin').write_bytes(data)


if __name__ == '__main__':
    make_tables(Path(__file__).resolve().parent / 'tables')
