def median(xs):
    s = sorted(xs)
    return s[len(s) // 2]


def mean(xs):
    return sum(xs) / len(xs)
