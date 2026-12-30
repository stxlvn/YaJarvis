import assert from "node:assert/strict";
import { test } from "node:test";
import { PL, plCanRepair, plHasUpdate, plUpdateCandidates } from "./plugins.js";

test("восстановить можно вручную и только из официального каталога", () => {
  const repo = "newfpv/YaJarvis";
  const broken = { id: "youtube", official: true, source: repo, kind: "", version: "", repair_available: true };
  const item = { id: "youtube", kind: "rust", official: true, version: "1.1.20" };
  PL.data = { repo, installed: [broken] };
  PL.official.items = [item];
  assert.equal(plCanRepair(broken), true);
  assert.equal(plHasUpdate(broken), false);
  assert.deepEqual(plUpdateCandidates(), []);
  assert.equal(plCanRepair({ ...broken, repair_available: false }), false);
  assert.equal(plCanRepair({ ...broken, official: false }, item), false);
  assert.equal(plCanRepair({ ...broken, source: "other/YaJarvis" }, item), false);
  for (const other of [null, { ...item, id: "vpn" }, { ...item, official: false }, { ...item, kind: "lua" }, { ...item, version: "" }]) {
    assert.equal(plCanRepair(broken, other), false);
  }
});
