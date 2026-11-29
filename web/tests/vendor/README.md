# Browser test dependencies

These npm archives provide the exact browser test packages. Each archive retains its upstream license and is verified against the original registry SHA-512 integrity. [npm lock file](../../package-lock.json)

- `@axe-core/playwright` 4.13.0 and `axe-core` 4.13.0 use MPL-2.0. [Playwright adapter](https://registry.npmjs.org/@axe-core/playwright/-/playwright-4.13.0.tgz) · [axe-core](https://registry.npmjs.org/axe-core/-/axe-core-4.13.0.tgz)
- `@playwright/test`, `playwright`, and `playwright-core` 1.63.0 use Apache-2.0. [Test runner](https://registry.npmjs.org/@playwright/test/-/test-1.63.0.tgz) · [Playwright](https://registry.npmjs.org/playwright/-/playwright-1.63.0.tgz) · [Playwright Core](https://registry.npmjs.org/playwright-core/-/playwright-core-1.63.0.tgz)

Run `npm ci --prefix web --offline --ignore-scripts --no-audit` at the repository root to install the local packages. Chromium and Firefox are provisioned separately by Playwright.

To update these dependencies, resolve the new versions against the npm registry, save the exact archives referenced by that lock, and set each `resolved` entry to its local `file:tests/vendor/` path while retaining the registry integrity. Remove superseded archives, update the provenance links above, and run `npm run check:dependencies --prefix web`.
