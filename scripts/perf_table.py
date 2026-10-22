#!/usr/bin/env python3
"""Compares two bench runs (`PERF scenario=… metric=…` lines, see
scripts/perf-compare.sh) as a Markdown table of medians."""

import sys


def load(path):
    rows = {}
    with open(path) as f:
        for line in f:
            if not line.startswith("PERF "):
                continue
            fields = dict(part.split("=", 1) for part in line.split()[1:])
            key = (fields["scenario"], fields["metric"])
            rows[key] = (fields["unit"], float(fields["median"]), float(fields["p95"]))
    return rows


def fmt(value):
    if value is None:
        return "–"
    if abs(value) >= 100:
        return f"{value:.0f}"
    if abs(value) >= 10:
        return f"{value:.1f}"
    return f"{value:.2f}"


def main():
    if len(sys.argv) != 3:
        sys.exit("usage: perf_table.py <base.txt> <head.txt>")
    base, head = load(sys.argv[1]), load(sys.argv[2])
    keys = list(base) + [k for k in head if k not in base]
    print("| Scenario | Metric | Unit | Before | After | Change |")
    print("|---|---|---|---:|---:|---:|")
    for scenario, metric in keys:
        b = base.get((scenario, metric))
        h = head.get((scenario, metric))
        unit = (b or h)[0]
        before = b[1] if b else None
        after = h[1] if h else None
        if before is None or after is None:
            change = "–"
        elif before == after:
            change = "0%"
        elif abs(before) < 1e-9:
            change = "new"
        else:
            pct = (after - before) / abs(before) * 100
            change = f"{pct:+.0f}%"
            if abs(pct) >= 5:
                change = f"**{change}**"
        print(f"| {scenario} | {metric} | {unit} | {fmt(before)} | {fmt(after)} | {change} |")


if __name__ == "__main__":
    main()
