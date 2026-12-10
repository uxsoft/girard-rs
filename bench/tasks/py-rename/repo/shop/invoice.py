from . import totals


def invoice(lines):
    return {"lines": lines, "total": totals.calc_total([p for _, p in lines], tax=0.1)}
