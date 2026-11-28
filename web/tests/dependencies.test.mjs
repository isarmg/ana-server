import assert from "node:assert/strict";
import manifest from "../package.json" with { type: "json" };
import lock from "../package-lock.json" with { type: "json" };

assert.equal(lock.name, manifest.name);
assert.equal(lock.packages[""].name, manifest.name);
for (const section of ["dependencies", "optionalDependencies", "peerDependencies"]) {
  assert.deepEqual(manifest[section] ?? {}, {}, `Unexpected npm runtime ${section}`);
  assert.deepEqual(lock.packages[""][section] ?? {}, {}, `Unexpected locked npm runtime ${section}`);
}
for (const [path, dependency] of Object.entries(lock.packages)) {
  if (path) assert.equal(dependency.dev, true, `Unexpected npm runtime package ${path}`);
}
