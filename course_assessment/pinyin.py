def to_pinyin(text):
    # Background commands import the course models but rarely need the dictionary.
    from pypinyin import lazy_pinyin

    return ''.join(lazy_pinyin(text))
