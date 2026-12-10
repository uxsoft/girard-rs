#!/usr/bin/env bash
set -e
python3 - <<'PYEOF'
import random, csv
random.seed(7)
regions = ["north", "south", "east", "west", "central"]
with open("sales.csv", "w", newline="") as f:
    w = csv.writer(f)
    w.writerow(["region", "product", "units", "unit_price"])
    for i in range(20000):
        w.writerow([random.choice(regions), f"p{random.randint(1,300)}", random.randint(1, 20), f"{random.uniform(1, 99):.2f}"])
PYEOF
