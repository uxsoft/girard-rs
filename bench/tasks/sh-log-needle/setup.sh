#!/usr/bin/env bash
set -e
mkdir -p logs
python3 - <<'PYEOF'
import random
random.seed(11)
out = []
for i in range(200000):
    rid = f"r-{random.getrandbits(32):08x}"
    status = random.choice([200]*40 + [404, 302, 500])
    if status == 500:
        out.append(f"t={i} req={rid} status=500 err=\"upstream timeout\"")
    else:
        out.append(f"t={i} req={rid} status={status} ms={random.randint(1,900)}")
out.insert(154321, "t=154321 worker-7 panicked at 'index out of bounds' while serving req=r-58f1c2a9")
out.insert(154322, "t=154322 req=r-58f1c2a9 status=500 err=\"worker crashed\"")
open("logs/server.log", "w").write("\n".join(out) + "\n")
PYEOF
