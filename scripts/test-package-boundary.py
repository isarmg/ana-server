#!/usr/bin/env python3
import hashlib
import importlib.util
import json
import shutil
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

SCRIPT=Path(__file__).with_name("package-server-release.py")
ROOT=SCRIPT.resolve().parents[1]


def load_script(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    with patch.object(sys, "path", [str(path.parent), *sys.path]):
        spec.loader.exec_module(module)
    return module


module = load_script("packager", SCRIPT)
INSTALLER_SCRIPTS = ROOT / "tools/install/scripts"
candidate = load_script("candidate", INSTALLER_SCRIPTS / "package-installed-candidate.py")
package = candidate.package


class PayloadTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        self.stage = root / "release"
        self.identity = root / "identity.json"
        self.schema = root / "schema.json"
        state = b'{"format":"ana-state"}'
        identity = {"product": "ana-server", "version": "3.0.0", "target": candidate.TARGET,
                    "source_revision": "a" * 40, "state_contract_sha256": hashlib.sha256(state).hexdigest()}
        schema = {"application": "ana-server", "application_version": "ana-schema-v1",
                  "schema_revision": 1, "schema_sha256": "b" * 64}
        self.identity.write_text(json.dumps(identity))
        self.schema.write_text(json.dumps(schema))
        sql = b"CREATE TABLE t(a);"
        ddl = {"path": "share/contracts/current-schema.sql", "sha256": hashlib.sha256(sql).hexdigest()}
        contract = {"contract_version": 2, "identity": identity, "schema_identity": schema,
                    "databases": [{"name": "ana-server", "ddl": ddl}]}
        for path, data in (
            ("bin/ana-server", b"server"),
            ("share/state-contract.json", state),
            ("share/systemd/ana-server.service", b"ExecStart=ana-server serve"),
            ("share/config/config.json.example", b"{}"),
            (ddl["path"], sql),
            ("share/contracts/install.json", json.dumps(contract).encode()),
        ):
            candidate.write(self.stage / path, data)

    def seal(self):
        package.finalize(self.stage, self.identity, self.schema)
        return package.verify(self.stage)

    def test_single_executable_manifest_and_checksum_are_immutable(self):
        result = self.seal()
        self.assertEqual(result["manifest_version"], 2)
        self.assertNotIn("setup", result)
        self.assertEqual([f["path"] for f in result["files"] if f["mode"] == "0755"], ["bin/ana-server"])
        with self.assertRaisesRegex(ValueError, "refusing to replace"):
            self.seal()
        (self.stage / package.CHECKSUM).write_text("0" * 64 + "\n")
        with self.assertRaisesRegex(ValueError, "SHA256 differs"):
            package.verify(self.stage)

    def test_old_manifest_or_bridge_never_accepted_even_if_rehashed(self):
        manifest = self.seal()
        for changes in ({"manifest_version": 1}, {"setup": "libexec/setup"}):
            raw = json.dumps(manifest | changes).encode()
            (self.stage / package.MANIFEST).write_bytes(raw)
            (self.stage / package.CHECKSUM).write_text(hashlib.sha256(raw).hexdigest() + "\n")
            with self.assertRaisesRegex(ValueError, "unsupported package"):
                package.verify(self.stage)
        for path in ("install.sh", "upgrade.sh", "maintenance.sh", "libexec/setup", "bin/setup"):
            with self.subTest(path=path), self.assertRaises(ValueError):
                package.relative(path)

    def test_inventory_rejects_file_edits_extra_files_and_shared_inodes(self):
        self.seal()
        name = self.stage / "bin/ana-server"
        name.write_bytes(b"edited")
        with self.assertRaisesRegex(ValueError, "payload bytes"):
            package.verify(self.stage)
        name.write_bytes(b"server")
        extra = self.stage / "share/unlisted"
        extra.write_bytes(b"unlisted")
        with self.assertRaisesRegex(ValueError, "undeclared"):
            package.verify(self.stage)
        extra.unlink()
        extra.hardlink_to(name)
        with self.assertRaisesRegex(ValueError, "single-link"):
            package.verify(self.stage)
        extra.unlink()
        extra.symlink_to(name)
        with self.assertRaisesRegex(ValueError, "unsupported package entry"):
            package.verify(self.stage)

    def test_inventory_enforces_exact_file_modes(self):
        self.seal()
        sample = self.stage / "share/systemd/ana-server.service"
        sample.chmod(0o755)
        with self.assertRaisesRegex(ValueError, "exact mode"):
            package.verify(self.stage)
        sample.chmod(0o644)
        (self.stage / "bin/ana-server").chmod(0o644)
        with self.assertRaisesRegex(ValueError, "exact mode"):
            package.verify(self.stage)

    def test_mismatched_state_contract_is_not_sealable_as_a_verified_package(self):
        (self.stage / "share/state-contract.json").write_text("{}")
        with self.assertRaisesRegex(ValueError, "state contract differs"):
            self.seal()

    def test_sql_must_match_the_declared_ana_database(self):
        (self.stage / "share/contracts/current-schema.sql").write_text("CREATE TABLE t(b);")
        with self.assertRaisesRegex(ValueError, "database SQL differs"):
            self.seal()

    def test_mismatched_offline_schema_is_not_sealable_as_a_verified_package(self):
        path = self.stage / "share/contracts/install.json"
        contract = json.loads(path.read_bytes())
        contract["schema_identity"]["schema_revision"] += 1
        path.write_text(json.dumps(contract))
        with self.assertRaisesRegex(ValueError, "offline definitions differ"):
            self.seal()


class ReleaseSourceTests(unittest.TestCase):
    def create_source(self,parent:Path)->tuple[Path,str]:
        source=parent/"original";source.mkdir()
        subprocess.run(["git","init","--quiet",str(source)],check=True)
        (source/".gitignore").write_text("/web/dist/\n/web/node_modules/\n")
        (source/"web").mkdir()
        (source/"web/main.js").write_text("export const value = 'actual source';\n")
        executable=source/"build";executable.write_text("#!/bin/sh\nexit 0\n");executable.chmod(0o755)
        subprocess.run(["git","-C",str(source),"add","."],check=True)
        self.commit_source(source)
        return source,module.run(["git","rev-parse","HEAD"],cwd=source)

    def commit_source(self,source:Path)->None:
        subprocess.run(["git","-C",str(source),"-c","user.name=Package fixture",
                        "-c","user.email=fixture@example.invalid","commit","--quiet","-m","Own disposable source"],
                       check=True)

    def test_private_current_checkout_has_independent_files_and_local_web_output(self):
        with tempfile.TemporaryDirectory() as temporary:
            parent=Path(temporary);source,revision=self.create_source(parent)
            with patch.object(module,"SOURCE",source):
                private=module.private_source_checkout(parent/"private",revision)
            original=source/"web/main.js";copied=private/"web/main.js"
            self.assertEqual(copied.read_bytes(),original.read_bytes())
            self.assertNotEqual((copied.stat().st_dev,copied.stat().st_ino),
                                (original.stat().st_dev,original.stat().st_ino))
            self.assertEqual(copied.stat().st_nlink,1)
            self.assertTrue((private/"build").stat().st_mode & 0o100)
            distribution=private/"web/dist";distribution.mkdir()
            (distribution/"index.html").write_text("Owned rendered output\n")
            self.assertEqual(distribution.relative_to(private/"web").as_posix(),"dist")
            module.verify_source_checkout(private,revision)
            module.verify_source_checkout(source,revision)
            self.assertFalse((source/"web/dist").exists())
            copied.write_text("Changed private input\n")
            with self.assertRaisesRegex(ValueError,"source changed"):
                module.verify_source_checkout(private,revision)
            self.assertEqual(original.read_text(),"export const value = 'actual source';\n")

    def test_private_build_rejects_dirty_original_before_creating_checkout(self):
        with tempfile.TemporaryDirectory() as temporary:
            parent=Path(temporary);source,revision=self.create_source(parent)
            (source/"web/main.js").write_text("Uncommitted source\n")
            with patch.object(module,"SOURCE",source):
                with self.assertRaisesRegex(ValueError,"source changed"):
                    module.private_source_checkout(parent/"private",revision)
            self.assertFalse((parent/"private").exists())

    def test_private_build_requires_current_exact_source_revision(self):
        with tempfile.TemporaryDirectory() as temporary:
            parent=Path(temporary);source,revision=self.create_source(parent)
            (source/"web/main.js").write_text("New committed input\n")
            subprocess.run(["git","-C",str(source),"add","."],check=True);self.commit_source(source)
            with patch.object(module,"SOURCE",source):
                with self.assertRaisesRegex(ValueError,"source changed"):
                    module.private_source_checkout(parent/"private",revision)
                with self.assertRaisesRegex(ValueError,"exact current"):
                    module.private_source_checkout(parent/"private","main")
            self.assertFalse((parent/"private").exists())

    def test_formal_release_requires_matching_annotated_tag(self):
        with tempfile.TemporaryDirectory() as temporary:
            source, _ = self.create_source(Path(temporary))
            (source / "Cargo.toml").write_text('[workspace.package]\nversion = "1.2.3"\n')
            module.run(["git", "add", "Cargo.toml"], cwd=source)
            self.commit_source(source)
            revision = module.run(["git", "rev-parse", "HEAD"], cwd=source)
            module.run(["git", "tag", "v1.2.3"], cwd=source)
            with self.assertRaisesRegex(ValueError, "annotated"):
                module.release_version(source, revision, "v1.2.3")
            module.run(["git", "tag", "-d", "v1.2.3"], cwd=source)
            module.run(["git", "-c", "user.name=Package fixture", "-c", "user.email=fixture@example.invalid",
                        "tag", "-a", "v1.2.3", "-m", "Fixture"], cwd=source)
            self.assertEqual(module.release_version(source, revision, "v1.2.3"), "1.2.3")
            with self.assertRaisesRegex(ValueError, "Cargo version"):
                module.release_version(source, revision, "v1.2.4")

    def test_release_output_matches_the_staged_digest_and_survives_a_retry(self):
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary)
            delivery = output / "delivery"
            delivery.mkdir()
            archive = output / "ana-server.tar.gz"
            checksum = output / "ana-server.tar.gz.sha256"
            content = b"staged package"
            checksum_text = f"{hashlib.sha256(content).hexdigest()}  {archive.name}\n"
            (delivery / "SHA256SUMS").write_text(checksum_text)
            with self.assertRaises(FileNotFoundError):
                module.publish_package(delivery, archive, checksum)
            self.assertFalse(archive.exists())

            staged = delivery / archive.name
            staged.write_bytes(b"incomplete package")
            with self.assertRaisesRegex(ValueError, "bytes do not match"):
                module.publish_package(delivery, archive, checksum)
            self.assertFalse(archive.exists())
            self.assertFalse(checksum.exists())

            staged.write_bytes(content)
            module.publish_package(delivery, archive, checksum)
            self.assertEqual(archive.read_bytes(), content)
            self.assertEqual(checksum.read_text(), checksum_text)

    def test_private_build_rejects_committed_links_before_checkout(self):
        with tempfile.TemporaryDirectory() as temporary:
            parent=Path(temporary);source,_=self.create_source(parent)
            (source/"linked-input").symlink_to("web/main.js")
            subprocess.run(["git","-C",str(source),"add","linked-input"],check=True);self.commit_source(source)
            revision=module.run(["git","rev-parse","HEAD"],cwd=source)
            with patch.object(module,"SOURCE",source):
                with self.assertRaisesRegex(ValueError,"unsupported paths or links"):
                    module.private_source_checkout(parent/"private",revision)
            self.assertFalse((parent/"private").exists())

    def test_build_children_do_not_receive_signing_authority(self):
        secrets={"ANA_SERVER_SIGNING_KEY":"/private/fixture-signing.pem",
                 "UPGRADE_PRIVATE_KEY":"fixture-private-pem",
                 "SOURCE_REPOSITORY_TOKEN":"fixture-source-token",
                 "PACKAGE_SIGNING_KEY":"fixture-step-pem",
                 "RELEASE_PASSWORD":"fixture-password",
                 "CI_SECRET":"fixture-secret"}
        trust={"HTTPS_PROXY":"http://fixture-proxy.invalid",
               "SSL_CERT_FILE":"/fixture/trust.pem",
               "REQUESTS_CA_BUNDLE":"/fixture/requests.pem",
               "NODE_EXTRA_CA_CERTS":"/fixture/node.pem"}
        with patch.dict(module.os.environ,{**secrets,**trust},clear=True):
            environments=[module.build_environment(), candidate.environment()]
            with patch.object(module.subprocess,"run") as child:
                child.return_value.stdout="fixture build output"
                module.run(["cargo","build"])
                environments.append(child.call_args.kwargs["env"])
            for environment in environments:
                self.assertTrue(set(secrets).isdisjoint(environment))
                self.assertEqual({name:environment[name] for name in trust},trust)

    def test_staged_server_rejects_replaced_build_bytes_or_a_foreign_receipt(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            binary, staged = root / "server", root / "staged"
            reviewed = b"\x7fELF-reviewed-build"
            binary.write_bytes(reviewed)
            product, version, revision = candidate.PRODUCT, "1.0.1", "a" * 40
            identity = {"product": product, "version": version, "source_revision": revision, "target": candidate.TARGET}
            inventory = b'{"format":"web-assets-v1","files":[]}'
            inventory_hash = hashlib.sha256(inventory).hexdigest()
            build_identity = {**identity, "format": "ana-server-build-v1", "web_assets_sha256": inventory_hash}
            build_identity_bytes = json.dumps(build_identity).encode()
            receipt = {"format": "ana-server-web-build-receipt-v1",
                       "binary_sha256": hashlib.sha256(reviewed).hexdigest(),
                       "identity": build_identity.copy(), "inventory": json.loads(inventory),
                       "inventory_sha256": inventory_hash,
                       "installation_sha256": hashlib.sha256(b"{}").hexdigest(),
                       "identity_sha256": hashlib.sha256(build_identity_bytes).hexdigest(),
                       "frontend_sha256": hashlib.sha256(b"{}").hexdigest()}
            path = Path(str(binary) + ".web-build.json")
            path.write_text(json.dumps(receipt))
            materials = {name: b"{}" for name in (
                f"{product}-schema.json", f"{product}-state-contract.json",
                "contracts/install.json", "frontend.json",
            )}
            materials[f"{product}-identity.json"] = json.dumps(identity).encode()
            materials[f"{product}-build-identity.json"] = build_identity_bytes
            materials[f"{product}-web-assets.json"] = inventory
            digest, _ = candidate.validate_build(binary, materials, product, version, revision)
            candidate.stage_server(binary, staged, digest)
            self.assertEqual(staged.read_bytes(), reviewed)
            self.assertEqual(staged.stat().st_mode & 0o777, 0o755)
            with self.assertRaises(FileExistsError):
                candidate.stage_server(binary, staged, digest)
            self.assertEqual(staged.read_bytes(), reviewed)
            staged.unlink()
            binary.write_bytes(b"\x7fELF-replaced-build")
            with self.assertRaisesRegex(ValueError, "staged Server"):
                candidate.stage_server(binary, staged, digest)
            self.assertFalse(staged.exists())
            for field, wrong in (("target", "foreign-platform"), ("product", "foreign-server")):
                receipt["identity"][field] = wrong
                path.write_text(json.dumps(receipt))
                with self.assertRaisesRegex(ValueError, "identities differ"):
                    candidate.validate_build(binary, materials, product, version, revision)
                receipt["identity"][field] = identity[field]
            path.write_text(json.dumps(receipt))
            altered = materials | {"contracts/install.json": b'{"replacement":true}'}
            with self.assertRaisesRegex(ValueError, "installation contract"):
                candidate.validate_build(binary, altered, product, version, revision)
            materials["frontend.json"] = b'{"replacement":true}'
            with self.assertRaisesRegex(ValueError, "Web metadata"):
                candidate.validate_build(binary, materials, product, version, revision)

    def test_release_tools_require_the_reviewed_checkout(self):
        with tempfile.TemporaryDirectory() as temporary:
            source, _ = self.create_source(Path(temporary))
            installer = source / "tools/install"
            installer.mkdir(parents=True)
            manifest = installer / "Cargo.toml"
            manifest.write_text("[package]\n")
            module.run(["git", "add", "tools/install"], cwd=source)
            self.commit_source(source)
            revision = candidate.git(source, "rev-parse", "HEAD")
            candidate.verify_installer(source, installer, revision)
            with self.assertRaisesRegex(ValueError, "must come from the product"):
                candidate.verify_installer(source, Path(temporary), revision)
            manifest.write_text("[workspace]\n")
            with self.assertRaisesRegex(ValueError, "exact clean source revision"):
                candidate.verify_installer(source, installer, revision)

    def test_redistributed_notices_preserve_the_original_bytes(self):
        with tempfile.TemporaryDirectory() as temporary:
            destination = Path(temporary)
            candidate.stage_notices(ROOT, destination)
            for relative, filename in (
                ("LICENSE", "LICENSE"),
                ("crates/server/src/platform/LICENSE", "XCSS-LICENSE-APACHE"),
                ("tools/install/src/support/LICENSE", "XCSC-LICENSE-APACHE"),
                ("tools/install/LICENSE-APACHE", "XSSI-LICENSE-APACHE"),
                ("tools/install/ORIGIN.md", "ANA-LIFECYCLE-ORIGIN.md"),
            ):
                self.assertEqual((destination / filename).read_bytes(), (ROOT / relative).read_bytes())

    def test_workflow_gate_rejects_unreviewed_cache_action_references(self):
        reviewed = "actions/cache/restore@0400d5f644dc74513175e3cd8d07132dd4860809"
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        self.assertIn(reviewed, workflow)
        with tempfile.TemporaryDirectory() as temporary:
            source = Path(temporary)
            module.run(["git", "init", "--quiet"], cwd=source)
            file = source / ".github/workflows/ci.yml"
            file.parent.mkdir(parents=True)
            file.write_text(workflow)
            module.run(["git", "add", ".github"], cwd=source)
            command = ["bash", str(ROOT / "scripts/check-workflow-supply-chain.sh")]
            subprocess.run(command, cwd=source, capture_output=True, check=True)
            for reference in ("actions/cache/restore@v4", reviewed.replace("/restore@", "/unknown@"),
                              "actions/cache/restore@" + "a" * 40):
                with self.subTest(reference=reference):
                    file.write_text(workflow.replace(reviewed, reference))
                    self.assertNotEqual(subprocess.run(command, cwd=source, capture_output=True).returncode, 0)

    def test_font_receipt_binds_both_rendered_files_and_all_license_bytes(self):
        frontend = candidate.frontend_receipt
        with tempfile.TemporaryDirectory() as temporary:
            web = Path(temporary)
            source = ROOT / "web" / frontend.FONT_ROOT
            destination = web / frontend.FONT_ROOT
            shutil.copytree(source, destination)
            files = {name: hashlib.sha256((source / name).read_bytes()).hexdigest()
                     for name in frontend.FONT_BINARIES}
            provenance, raw = frontend.font_snapshot(web, files)
            self.assertEqual(raw, (source / "provenance.json").read_bytes())
            self.assertEqual(set(provenance["assets"]), {*files, *frontend.FONT_NOTICES})
            with self.assertRaisesRegex(ValueError, "compiled font"):
                frontend.font_snapshot(web, dict(files, **{"extra.woff2": "a" * 64}))
            extra = destination / "theme.css"
            extra.write_text("body{}")
            with self.assertRaisesRegex(ValueError, "unexpected"):
                frontend.font_snapshot(web, files)
            extra.unlink()
            for name in (*frontend.FONT_BINARIES, *frontend.FONT_NOTICES, "provenance.json"):
                with self.subTest(name=name):
                    path = destination / name
                    path.write_text("modified")
                    with self.assertRaisesRegex(ValueError, "differs"):
                        frontend.font_snapshot(web, files)
                    shutil.copyfile(source / name, path)


if __name__ == "__main__":
    unittest.main()
