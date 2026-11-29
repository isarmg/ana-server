import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readdirSync, readFileSync } from "node:fs";
import manifest from "../package.json" with { type: "json" };
import lock from "../package-lock.json" with { type: "json" };

assert.equal(lock.name, manifest.name);
assert.equal(lock.version, manifest.version);
assert.equal(lock.packages[""].name, manifest.name);
assert.equal(lock.packages[""].version, manifest.version);
assert.deepEqual(lock.packages[""].devDependencies, manifest.devDependencies);
for (const section of ["dependencies", "optionalDependencies", "peerDependencies"]) {
  assert.deepEqual(manifest[section] ?? {}, {}, `Unexpected npm runtime ${section}`);
  assert.deepEqual(lock.packages[""][section] ?? {}, {}, `Unexpected locked npm runtime ${section}`);
}
const vendor = new URL("./vendor/", import.meta.url);
const archives = new Set();
for (const [path, dependency] of Object.entries(lock.packages)) {
  if (!path) continue;
  assert.equal(dependency.dev, true, `Unexpected npm runtime package ${path}`);
  const name = path.slice("node_modules/".length).replace(/^@/, "").replaceAll("/", "-");
  const archive = `${name}-${dependency.version}.tgz`;
  assert.match(archive, /^[a-zA-Z0-9_.-]+\.tgz$/);
  assert.equal(dependency.resolved, `file:tests/vendor/${archive}`);
  const content = readFileSync(new URL(archive, vendor));
  const integrity = `sha512-${createHash("sha512").update(content).digest("base64")}`;
  assert.equal(integrity, dependency.integrity, `Invalid vendored npm archive ${archive}`);
  archives.add(archive);
}
assert.deepEqual(new Set(readdirSync(vendor).filter(name => name.endsWith(".tgz"))), archives);
