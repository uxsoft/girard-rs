from datetime import date, timedelta


def month_end(d):
    """The last day of d's month."""
    nxt = date(d.year, d.month + 1, 1)
    return nxt - timedelta(days=1)
