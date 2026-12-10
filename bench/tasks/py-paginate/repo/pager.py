def paginate(items, page, size):
    """Return the items on 1-based page `page` of `size` items, and the page count."""
    pages = len(items) // size
    start = page * size
    return items[start:start + size], pages
