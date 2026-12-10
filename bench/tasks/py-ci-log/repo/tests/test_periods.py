from datetime import date
from billing.periods import month_end


def test_month_end():
    assert month_end(date(2026, 2, 10)) == date(2026, 2, 28)
    assert month_end(date(2026, 12, 3)) == date(2026, 12, 31)
