#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
node - <<'JSEOF'
const assert = require("assert");
const { Emitter } = require(process.cwd() + "/emitter.js");
const e = new Emitter(); const log = [];
const a = (x) => log.push("a" + x); const b = (x) => log.push("b" + x);
e.on("x", a); e.once("x", b);
e.emit("x", 1); e.emit("x", 2);
assert.deepStrictEqual(log, ["a1", "b1", "a2"]);
e.off("x", a); e.emit("x", 3);
assert.deepStrictEqual(log, ["a1", "b1", "a2"]);
const c = () => log.push("c"); e.once("y", c); e.off("y", c); e.emit("y");
assert.deepStrictEqual(log, ["a1", "b1", "a2"]);
console.log("ok");
JSEOF
