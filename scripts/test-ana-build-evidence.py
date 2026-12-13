#!/usr/bin/env python3
"""Exercise the Ana release evidence boundary without a compiler or npm."""

import hashlib
import os
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))

from ana_build_evidence import parse_metadata, read_artifact, verify_embedding, write_receipt


class BuildEvidenceTest(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.root = Path(root.name).resolve()
        self.binary = self.root / 'ana-server'
        self.asset = self.root / 'app.js'
        self.asset.write_bytes(b'console.log("ana")')
        self.asset_hash = hashlib.sha256(self.asset.read_bytes()).hexdigest()
        self.inventory = b'{"app.js":"included"}'
        self.inventory_hash = hashlib.sha256(self.inventory).hexdigest()
        self.lifecycle = b'compiled install material'
        self.lifecycle_hash = hashlib.sha256(self.lifecycle).hexdigest()
        self.exe = (b'\x7fELF' + self.inventory + self.inventory_hash.encode()
                    + self.lifecycle + self.lifecycle_hash.encode() + self.asset.read_bytes())
        self.binary.write_bytes(self.exe)
        self.binary.chmod(0o755)

    def verify(self, output=None):
        return verify_embedding(self.binary, self.root,
                                output or {'app.js': self.asset_hash},
                                self.inventory, self.inventory_hash, self.lifecycle, self.lifecycle_hash)

    def test_receipt_requires_exact_assets_in_the_executable(self):
        self.assertEqual(self.verify(), hashlib.sha256(self.exe).hexdigest())
        self.asset.write_bytes(b'something else')
        with self.assertRaisesRegex(ValueError, 'omitted exact Web bytes'):
            self.verify()

    def test_receipt_requires_executable_with_compiled_inventory(self):
        self.binary.write_bytes(self.asset.read_bytes())
        with self.assertRaisesRegex(ValueError, 'omitted its compiled Web inventory'):
            self.verify()
        self.binary.chmod(0o600)
        with self.assertRaisesRegex(ValueError, 'invalid Ana build artifact'):
            self.verify()

    def test_receipt_requires_the_exact_compiled_lifecycle_digest(self):
        self.binary.write_bytes(self.exe.replace(self.lifecycle_hash.encode(), b'other install plan'))
        with self.assertRaisesRegex(ValueError, 'compiled lifecycle digest'):
            self.verify()

    def test_accepts_cargo_hardlinks_only_for_the_binary(self):
        os.link(self.binary, self.root / 'cargo-deps-link')
        self.assertEqual(self.verify(), hashlib.sha256(self.exe).hexdigest())
        os.link(self.asset, self.root / 'unexpected-asset-link')
        with self.assertRaisesRegex(ValueError, 'invalid Ana build artifact'):
            self.verify()

    def test_rejects_symlinked_artifacts_and_parent_directories(self):
        alias = self.root / 'alias'
        alias.symlink_to(self.asset)
        with self.assertRaises(OSError):
            read_artifact(alias)
        alias.unlink()
        alias.symlink_to(self.root, target_is_directory=True)
        with self.assertRaises(OSError):
            read_artifact(alias / self.asset.name)

    def test_rejects_ambiguous_json_and_out_of_scope_paths(self):
        for value in (b'{"foo":1,"foo":2}', b'{"foo":NaN}'):
            with self.subTest(value=value), self.assertRaises(ValueError):
                parse_metadata(value)
        with self.assertRaisesRegex(ValueError, 'invalid embedded Ana asset path'):
            self.verify({'../app.js': self.asset_hash})

    def test_receipt_replaces_alias_without_touching_its_referent(self):
        target = self.root / 'ana-server.web-build.json'
        target.symlink_to(self.asset)
        write_receipt(target, {'binary_sha256': 'example'})
        self.assertFalse(target.is_symlink())
        self.assertEqual(parse_metadata(read_artifact(target)), {'binary_sha256': 'example'})
        self.assertEqual(self.asset.read_bytes(), b'console.log("ana")')
        self.assertEqual(list(self.root.glob('.ana-build-*')), [])


if __name__ == '__main__':
    unittest.main()
