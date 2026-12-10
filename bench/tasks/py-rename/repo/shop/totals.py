def calc_total(prices, tax=0.2):
    """calc_total sums prices and adds tax."""
    return round(sum(prices) * (1 + tax), 2)
