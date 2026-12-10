#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
python3 - <<'PYEOF'
import sys; sys.path.insert(0, ".")
import client
class R:
    def __init__(self, status, body): self.status, self.body = status, body
    def json(self): return self.body
class S:
    def get(self, url, headers=None):
        h = headers or {}
        ok = (url == client.BASE + "/v3/invoices/inv_9" and h.get("Authorization") == "Ledger t0k"
              and h.get("Ledgerly-Version") == "2026-07-01")
        return R(200, {"id": "inv_9", "amounts": {"total": {"value": "1234.56", "currency": "EUR"}}}) if ok else R(401, {})
assert client.fetch_invoice(S(), "inv_9", "t0k") == 123456
print("ok")
PYEOF
