def find_duplicates(items):
    """Items that occur more than once, in order of their second occurrence."""
    out = []
    for i, x in enumerate(items):
        if x in items[:i] and x not in out:
            out.append(x)
    return out
