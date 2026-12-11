import re

_PATTERN = re.compile(r"P(?:(\d+)D)?T?(?:(\d+)H)?(?:(\d+)S)?")


def parse_duration(text):
    m = _PATTERN.fullmatch(text)
    if not m:
        raise ValueError(text)
    days, hours, seconds = (float(g) if g else 0 for g in m.groups())
    return days * 86400 + hours * 3600 + seconds
