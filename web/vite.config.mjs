import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vite';
import { frontendReceipt } from './frontend-receipt.mjs';

const root = fileURLToPath(new URL('.', import.meta.url));
const fontLicenses = ['OFL.txt', 'CJK-LICENSE.txt', 'NORMAL-LICENSE.txt'];
const licenses = Object.fromEntries(fontLicenses.map((name) => [
  name, new URL(`./vendor/xcss/web-fonts/${name}`, import.meta.url),
]));
licenses['LICENSE-xcss-Apache-2.0.txt'] = new URL('./vendor/xcss/LICENSE', import.meta.url);

export default defineConfig({
  root,
  base: '/admin/',
  oxc: { jsx: { runtime: 'automatic' } },
  build: {
    assetsInlineLimit: 0,
    chunkSizeWarningLimit: 512,
  },
  server: { proxy: { '/api/v1': 'http://127.0.0.1:8080' } },
  plugins: [
    {
      name: 'ana-server-browser-licenses',
      apply: 'build',
      generateBundle() {
        for (const [name, source] of Object.entries(licenses)) {
          this.emitFile({ type: 'asset', fileName: `assets/${name}`, source: readFileSync(source) });
        }
      },
    },
    frontendReceipt(process.env.ANA_SERVER_FRONTEND_METADATA_FILE, root),
  ],
});
