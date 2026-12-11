#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
node - <<'JSEOF'
const assert = require("assert");
const { slugify } = require(process.cwd() + "/slug.js");
assert.strictEqual(slugify("Crème Brûlée!"), "creme-brulee");
assert.strictEqual(slugify("  Hello,   World  "), "hello-world");
assert.strictEqual(slugify("Ångström 2.0"), "angstrom-2-0");
assert.strictEqual(slugify("--a--"), "a");
console.log("ok");
JSEOF
