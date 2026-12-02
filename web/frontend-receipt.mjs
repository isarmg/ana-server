import { createHash } from 'node:crypto';
import { readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { isAbsolute, join, relative } from 'node:path';

const digest = (bytes) => createHash('sha256').update(bytes).digest('hex');

export function frontendReceipt(output, root) {
  if (!output) return null;
  if (!isAbsolute(output)) throw new Error('Frontend metadata path must be absolute');

  return {
    name: 'ana-server-frontend-receipt',
    apply: 'build',
    writeBundle(options, bundle) {
      const distribution = relative(root, options.dir);
      const outputRoot = join(root, distribution);
      const outputs = readdirSync(outputRoot, { recursive: true, withFileTypes: true })
        .filter((entry) => entry.isFile())
        .map((entry) => relative(outputRoot, join(entry.parentPath, entry.name)))
        .sort()
        .map((path) => ({ path, sha256: digest(readFileSync(join(outputRoot, path))) }));

      const owners = new Map();
      for (const chunk of Object.values(bundle)) {
        if (chunk.type !== 'chunk') continue;
        for (const id of Object.keys(chunk.modules)) {
          if (!owners.has(id)) owners.set(id, []);
          owners.get(id).push(chunk.fileName);
        }
      }

      const indices = new Map([...owners.keys()].map((id, index) => [id, index]));
      const lock = JSON.parse(readFileSync(join(root, 'package-lock.json'), 'utf8'));
      const modules = [...owners].map(([id, files]) => {
        const info = this.getModuleInfo(id);
        const imports = [...new Set([...(info?.importedIds ?? []), ...(info?.dynamicallyImportedIds ?? [])])]
          .filter((child) => indices.has(child))
          .map((child) => indices.get(child));
        if (!id.startsWith('\0')) {
          // Vite's raw loader keeps the query in the graph ID.
          const source = id.replace(/\?raw$/, '');
          const path = relative(root, source);
          return { path, sha256: digest(readFileSync(source)), files, imports };
        }
        const code = info?.code || Object.values(bundle)
          .find((chunk) => chunk.type === 'chunk' && chunk.modules[id]?.code)?.modules[id].code;
        if (!code) throw new Error(`Missing source for generated frontend module ${id}`);
        const record = { path: null, virtual_id: id, code, sha256: digest(code), files, imports };
        if (id === '\0rolldown/runtime.js') {
          record.generated_runtime = { provider: 'rolldown', version: lock.packages['node_modules/rolldown'].version, module: id };
        }
        return record;
      });
      writeFileSync(output, JSON.stringify({ format_version: 1, distribution, outputs, modules }) + '\n');
    },
  };
}
