"""Compatible implementation for installations without the native extension."""

from functools import lru_cache

from pypinyin import lazy_pinyin


def to_pinyin(text):
    return ''.join(lazy_pinyin(text))


# Only retain single-character readings, never whole reviews or search queries.
@lru_cache(maxsize=4096)
def _character_pinyin(character):
    return to_pinyin(character).casefold()


def get_search_highlight_ranges(content, query):
    """Return character ranges matched by either the original query or its pinyin."""
    if not content or not query:
        return []

    ranges = []

    def add_range(start, end):
        if start < end:
            ranges.append((start, end))

    normalized_content = content.casefold()
    normalized_query = query.casefold()
    match_start = normalized_content.find(normalized_query)
    while match_start != -1:
        add_range(match_start, match_start + len(normalized_query))
        match_start = normalized_content.find(normalized_query, match_start + len(normalized_query))

    pinyin_segments = [_character_pinyin(character) for character in content]
    pinyin_content = ''.join(pinyin_segments)
    pinyin_query = to_pinyin(query).casefold()
    pinyin_match_start = pinyin_content.find(pinyin_query)
    while pinyin_query and pinyin_match_start != -1:
        pinyin_match_end = pinyin_match_start + len(pinyin_query)
        segment_start = 0
        for character_index, segment in enumerate(pinyin_segments):
            segment_end = segment_start + len(segment)
            if segment_end > pinyin_match_start and segment_start < pinyin_match_end:
                add_range(character_index, character_index + 1)
            segment_start = segment_end
        pinyin_match_start = pinyin_content.find(pinyin_query, pinyin_match_start + len(pinyin_query))

    merged_ranges = []
    for start, end in sorted(ranges):
        if merged_ranges and start <= merged_ranges[-1][1]:
            merged_ranges[-1] = (merged_ranges[-1][0], max(merged_ranges[-1][1], end))
        else:
            merged_ranges.append((start, end))
    return merged_ranges
