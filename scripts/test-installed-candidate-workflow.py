#!/usr/bin/env python3
"""Source gates for real candidate packaging, separate from installed tests."""
import importlib.util
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
CI = (ROOT / '.github/workflows/ci.yml').read_text()
SOURCE = CI.split('\n  rust:\n', 1)[1].split('\n  installed_candidate:\n', 1)[0]
INSTALLED = CI.split('\n  installed_candidate:\n', 1)[1]


class CandidateWorkflow(unittest.TestCase):
    def test_added_lane_is_parallel_and_preserves_existing_checks(self):
        self.assertNotIn('    needs:', INSTALLED)
        self.assertNotIn('needs: source', INSTALLED)
        for command in ('cargo fmt --all -- --check',
                        'cargo clippy --workspace --all-targets --locked -- -D warnings',
                        'cargo clippy --manifest-path tools/install/Cargo.toml --all-targets --locked -- -D warnings',
                        'cargo test --workspace --locked',
                        'npx playwright install --with-deps chromium firefox',
                        'node tests/browser-acceptance.mjs',
                        'python3 scripts/test-package-boundary.py',
                        'python3 -I -B scripts/test-installed-lifecycle-adapter.py'):
            with self.subTest(command=command):
                self.assertIn(command, SOURCE)

    def test_one_real_release_build_feeds_bundled_producer_and_lifecycle(self):
        self.assertEqual(INSTALLED.count('tools/web-build/Cargo.toml -- server --product-root . --config'), 1)
        self.assertIn('--mode release --source-revision "$GITHUB_SHA"', INSTALLED)
        self.assertIn('XSSI_BUILD_METADATA_DIR: ${{ runner.temp }}/install-metadata', INSTALLED)
        self.assertIn('XSSI_FRONTEND_METADATA_FILE: ${{ runner.temp }}/install-metadata/frontend.json', INSTALLED)
        self.assertIn('scripts/package-installed-candidate.sh', INSTALLED)
        self.assertIn('"$CARGO_TARGET_DIR/$SERVER_TARGET/release/ana-server"', INSTALLED)
        self.assertIn('installer="$GITHUB_WORKSPACE/tools/install"', INSTALLED)
        self.assertNotIn('https://github.com/isarmg/xssi.git', INSTALLED)
        self.assertIn('python3 -I -B "$installer/tests/installed_lifecycle.py"', INSTALLED)
        self.assertIn('--adapter "$GITHUB_WORKSPACE/scripts/installed-lifecycle-adapter.py" "${candidates[0]}" "$GITHUB_SHA"', INSTALLED)
        self.assertIn('sudo env GITHUB_ACTIONS="$GITHUB_ACTIONS" RUNNER_ENVIRONMENT="$RUNNER_ENVIRONMENT"', INSTALLED)
        self.assertNotIn('package-release.py', INSTALLED)
        self.assertNotIn('git tag', INSTALLED)

    def test_precise_branch_scoped_caches_do_not_replace_real_builds_or_audits(self):
        for lane, cache in ((SOURCE, 'source_cache'), (INSTALLED, 'release_cache')):
            self.assertIn('rust-1.99.0', lane)
            self.assertIn("'Cargo.lock'", lane)
            self.assertIn("'tools/web-build/Cargo.lock'", lane)
            self.assertIn("'web/rust-web.toml'", lane)
            self.assertIn("'tools/install/Cargo.lock'", lane)
            self.assertIn('fingerprint', lane)
            self.assertIn('cargo clean --package ana-server', lane)
            self.assertNotIn('restore-keys:', lane)
            self.assertIn("github.event_name == 'push' && github.ref == 'refs/heads/main'", lane)
            self.assertIn('steps.' + cache + '.outputs.cache-primary-key', lane)
        for version in ('cargo-audit --version 0.22.2', 'cargo-cyclonedx --version 0.5.9', 'node-version: 26.7.0'):
            self.assertIn(version, INSTALLED)
        self.assertIn("cargo audit --version | grep -Fx 'cargo-audit-audit 0.22.2'", INSTALLED)
        self.assertIn("cargo cyclonedx --version | grep -Fx 'cargo-cyclonedx-cyclonedx 0.5.9'", INSTALLED)
        self.assertIn('sha256sum --check SHA256SUMS', INSTALLED)
        self.assertIn('if: ${{ always() }}', INSTALLED)
        self.assertIn('path: ${{ runner.temp }}/install-diagnostics', INSTALLED)

    def test_formal_release_still_requires_current_annotated_tag(self):
        text = (ROOT / 'scripts/package-server-release.py').read_text()
        self.assertIn('run(["git","cat-file","-t",f"refs/tags/{tag}"])!="tag"', text)
        self.assertIn('official packages require the current annotated version tag at HEAD', text)

    def test_cache_actions_are_exact_allowlisted_references(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            workflows = root / '.github/workflows'
            workflows.mkdir(parents=True)
            ci = workflows / 'ci.yml'
            ci.write_text(CI)
            subprocess.run(['git', 'init', '--quiet', str(root)], check=True)
            subprocess.run(['git', '-C', str(root), 'add', '.github'], check=True)
            command = ['bash', str(ROOT / 'scripts/check-workflow-supply-chain.sh')]
            self.assertEqual(subprocess.run(command, cwd=root, capture_output=True).returncode, 0)
            for replacement in ('actions/cache/restore@v4', 'actions/cache/unknown@0400d5f644dc74513175e3cd8d07132dd4860809',
                                'actions/cache/restore@' + 'a' * 40):
                with self.subTest(replacement=replacement):
                    ci.write_text(CI.replace('actions/cache/restore@0400d5f644dc74513175e3cd8d07132dd4860809', replacement))
                    self.assertNotEqual(subprocess.run(command, cwd=root, capture_output=True).returncode, 0)

    def test_original_notices_are_shared_without_changing_bytes(self):
        spec = importlib.util.spec_from_file_location(
            'candidate', ROOT / 'tools/install/scripts/package-installed-candidate.py',
        )
        release = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(release)
        with tempfile.TemporaryDirectory() as directory:
            destination = Path(directory)
            release.stage_notices(ROOT, destination)
            self.assertEqual((destination / 'LICENSE').read_bytes(), (ROOT / 'LICENSE').read_bytes())
            self.assertEqual((destination / 'XCSS-LICENSE-APACHE').read_bytes(),
                             (ROOT / 'crates/server-foundation/LICENSE').read_bytes())
            self.assertEqual((destination / 'XCSC-LICENSE-APACHE').read_bytes(),
                             (ROOT / 'tools/install/foundation/LICENSE').read_bytes())
        self.assertIn('scripts/package-installed-candidate.sh',
                      (ROOT / 'scripts/package-server-release.py').read_text())

    def test_producer_rejects_foreign_or_dirty_installer(self):
        spec = importlib.util.spec_from_file_location(
            'candidate', ROOT / 'tools/install/scripts/package-installed-candidate.py',
        )
        candidate = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(candidate)
        with tempfile.TemporaryDirectory() as temporary:
            source = Path(temporary) / 'source'
            installer = source / 'tools/install'
            installer.mkdir(parents=True)
            manifest = installer / 'Cargo.toml'
            manifest.write_text('[package]\n')
            subprocess.run(['git', 'init', '--quiet', str(source)], check=True)
            subprocess.run(['git', '-C', str(source), 'add', '.'], check=True)
            subprocess.run(['git', '-C', str(source), '-c', 'user.name=Fixture', '-c',
                            'user.email=fixture@example.invalid', 'commit', '--quiet', '-m', 'Installer fixture'], check=True)
            revision = candidate.git(source, 'rev-parse', 'HEAD')
            candidate.verify_installer(source, installer, revision)
            with self.assertRaisesRegex(ValueError, 'must come from the product'):
                candidate.verify_installer(source, Path(temporary), revision)
            manifest.write_text('[workspace]\n')
            with self.assertRaisesRegex(ValueError, 'exact clean source revision'):
                candidate.verify_installer(source, installer, revision)


if __name__ == '__main__':
    unittest.main()
