import assert from "node:assert/strict";
import manifest from "../package.json" with { type: "json" };
import lock from "../package-lock.json" with { type: "json" };

assert.equal(lock.name, manifest.name);
assert.equal(lock.version, manifest.version);
assert.equal(lock.packages[""].name, manifest.name);
assert.equal(lock.packages[""].version, manifest.version);
for (const section of ["dependencies", "devDependencies", "optionalDependencies", "peerDependencies"]) {
  assert.deepEqual(lock.packages[""][section] ?? {}, manifest[section] ?? {}, `Lock differs in ${section}`);
}

for (const name of Object.keys(manifest.dependencies ?? {})) {
  const dependency = lock.packages[`node_modules/${name}`];
  assert.ok(dependency && !dependency.dev, `Runtime package is missing from the production graph: ${name}`);
}

for (const [path, dependency] of Object.entries(lock.packages)) {
  if (!path) continue;
  const source = new URL(dependency.resolved);
  assert.equal(source.origin, "https://registry.npmjs.org", `Unexpected package registry for ${path}`);
  assert.equal(source.username + source.password + source.search + source.hash, "", `Non-canonical source for ${path}`);
  assert.match(source.pathname, /\.tgz$/u, `Missing published archive for ${path}`);
  assert.match(dependency.integrity ?? "", /^sha512-[A-Za-z0-9+/]{86}==$/u, `Missing npm archive integrity for ${path}`);
}
