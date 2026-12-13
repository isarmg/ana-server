#!/usr/bin/env python3
from contextlib import redirect_stdout
import errno
import hashlib
import importlib.util
from io import BytesIO, StringIO
import json
import os
from pathlib import Path
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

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
host_tools = load_script("host_tools", INSTALLER_SCRIPTS / "host_tools.py")


class HostProcessTests(unittest.TestCase):
    def test_reads_both_output_pipes_while_sending_input(self):
        payload = b"credential-input" * 16_384
        command = [sys.executable, "-c", """
import hashlib
import signal
import sys

signal.alarm(10)
sys.stdout.buffer.write(b"o" * 262144)
sys.stdout.buffer.flush()
sys.stderr.buffer.write(b"e" * 262144)
sys.stderr.buffer.flush()
sys.stdout.write(hashlib.sha256(sys.stdin.buffer.read()).hexdigest())
"""]
        output = host_tools.process(command, input=payload, timeout=5)
        self.assertEqual(output, b"o" * 262_144 + hashlib.sha256(payload).hexdigest().encode())

    def test_timeout_also_applies_while_waiting_to_send_input(self):
        command = [sys.executable, "-c", "import signal; signal.alarm(5); signal.pause()"]
        with self.assertRaisesRegex(TimeoutError, "time bound"):
            host_tools.process(command, input=b"x" * 262_144, timeout=0.25)

    def test_each_output_pipe_has_a_byte_limit(self):
        for stream in ("stdout", "stderr"):
            with self.subTest(stream=stream):
                command = [sys.executable, "-c",
                           f"import sys; sys.{stream}.buffer.write(b'x' * {host_tools.MAX_OUTPUT + 1})"]
                with self.assertRaisesRegex(ValueError, "^maintenance output exceeds its byte bound$"):
                    host_tools.process(command, timeout=5)

    def test_failure_reports_no_subprocess_output(self):
        command = [sys.executable, "-c", "import sys; sys.exit('private credential')"]
        with self.assertRaisesRegex(ValueError, "^maintenance subprocess failed$"):
            host_tools.process(command)

    def test_sealed_setup_executes_the_verified_file(self):
        with tempfile.TemporaryDirectory() as temporary:
            executable = Path(temporary) / "setup"
            content = b'#!/bin/sh\nread -r value\nprintf "%s:%s" "$1" "$value"\n'
            executable.write_bytes(content)
            executable.chmod(0o755)
            digest = hashlib.sha256(content).hexdigest()
            self.assertEqual(
                host_tools.sealed_setup(executable, digest, ["setup"], None, input=b"ready\n"),
                b"setup:ready",
            )
            executable.write_bytes(content + b"# replaced\n")
            with self.assertRaisesRegex(ValueError, "digest mismatch"):
                host_tools.sealed_setup(executable, digest, [], None)


class HostFilesystemTests(unittest.TestCase):
    def test_exfat_detection_uses_the_device_and_kernel_filesystem_type(self):
        mounts = (b"42 1 8:1 / /mnt/exfat rw - ext4 /dev/exfat rw\n"
                  b"43 1 8:2 / /mnt/media rw - exfat /dev/sda2 rw\n")
        for minor, expected in [(1, False), (2, True), (3, False)]:
            with patch("builtins.open", return_value=BytesIO(mounts)):
                self.assertEqual(host_tools.kernel_exfat(os.makedev(8, minor)), expected)

    def test_only_declared_private_exfat_media_can_use_fixed_group_modes(self):
        with tempfile.TemporaryDirectory() as temporary:
            parent = Path(temporary)
            root = parent / "media"
            lock = parent / ".media.ana-server.lock"
            report = {"product": "ana-server", "data_dir": str(parent / "state"),
                      "business_paths": [str(root)], "runtime_locks": [{"kind": "file", "path": str(lock)}]}
            identity = (parent.stat().st_uid, parent.stat().st_gid)
            group = SimpleNamespace(gr_name="isarmg-ana-server", gr_mem=[])
            with (patch.object(host_tools, "kernel_exfat", return_value=True) as exfat,
                  patch.object(host_tools.grp, "getgrgid", return_value=group),
                  patch.object(host_tools.grp, "getgrall", return_value=[]) as groups,
                  patch.object(host_tools.pwd, "getpwall", return_value=[]) as users):
                with self.assertRaisesRegex(host_tools.ServiceIdentityError, "Pre-create"):
                    host_tools.verify_external_media(report, identity)
                self.assertFalse(root.exists())
                root.mkdir()
                root.chmod(0o770)
                other_device = SimpleNamespace(st_dev=parent.stat().st_dev + 1)
                with patch.object(host_tools.package, "private_chain", return_value=SimpleNamespace(lstat=lambda: other_device)):
                    with self.assertRaisesRegex(host_tools.ServiceIdentityError, "below the exFAT mount point"):
                        host_tools.verify_external_media(report, identity)
                self.assertEqual(host_tools.verify_external_media(report, identity), root)
                lock.touch()
                lock.chmod(0o660)
                self.assertEqual(host_tools.verify_external_media(report, identity, require_lock=True), root)
                with self.assertRaisesRegex(ValueError, "declared sibling"):
                    host_tools.verify_external_media({**report, "runtime_locks": []}, identity)
                group.gr_mem.append("another-user")
                with self.assertRaises(host_tools.ServiceIdentityError):
                    host_tools.verify_external_media(report, identity)
                group.gr_mem.clear()
                groups.return_value = [SimpleNamespace(gr_name="alias", gr_gid=identity[1], gr_mem=[])]
                with self.assertRaises(host_tools.ServiceIdentityError):
                    host_tools.verify_external_media(report, identity)
                groups.return_value = []
                users.return_value = [SimpleNamespace(pw_name="other", pw_uid=identity[0]+1, pw_gid=identity[1])]
                with self.assertRaises(host_tools.ServiceIdentityError):
                    host_tools.verify_external_media(report, identity)
                users.return_value = []
                lock.chmod(0o664)
                with self.assertRaisesRegex(host_tools.ServiceIdentityError, "0600 or 0660"):
                    host_tools.verify_external_media(report, identity)
                root.chmod(0o775)
                with self.assertRaisesRegex(host_tools.ServiceIdentityError, "0700 or 0770"):
                    host_tools.verify_external_media(report, identity)
                exfat.return_value = False
                self.assertIsNone(host_tools.verify_external_media(report, identity))

    def test_failed_atomic_publish_preserves_current_value_and_cleans_staging(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            destination = root / "journal.json"
            host_tools.atomic(destination, b"previous")
            with patch.object(host_tools.os, "replace", side_effect=OSError("publish failed")):
                with self.assertRaisesRegex(OSError, "publish failed"):
                    host_tools.atomic(destination, b"update")
            self.assertEqual(list(root.iterdir()), [destination])
            self.assertEqual(destination.read_bytes(), b"previous")
            host_tools.atomic(destination, b"update")
            self.assertEqual(destination.read_bytes(), b"update")
            self.assertEqual(stat.S_IMODE(destination.stat().st_mode), 0o600)


class PayloadTests(unittest.TestCase):
    def test_verified_payload_can_be_staged_and_retried_without_replacing_files(self):
        install = load_script("install", INSTALLER_SCRIPTS / "install.py")
        payload = install.package
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "source"
            stage = root / "stage"
            stage.mkdir()
            identity = root / "identity.json"
            identity.write_text(json.dumps({
                "product": payload.PRODUCT, "target": payload.TARGET, "version": "1.2.3",
                "source_revision": "a" * 40, "state_contract_sha256": "b" * 64,
            }))
            schema = root / "schema.json"
            schema.write_text(json.dumps({
                "application": payload.PRODUCT, "application_version": "current",
                "schema_revision": 1, "schema_sha256": "c" * 64,
            }))
            binary = f"bin/{payload.PRODUCT}"
            for name, content in (
                (binary, b"p" * (3 * 1024 * 1024)),
                ("libexec/setup", b"setup"),
                (payload.SERVICES[0]["path"], b"unit"),
            ):
                path = source / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(content)

            payload.finalize(source, identity, schema)
            manifest = payload.verify(source)
            install.materialize_payload(source, stage, manifest)
            self.assertEqual(payload.verify(stage), manifest)
            inode = (stage / binary).stat().st_ino
            install.materialize_payload(source, stage, manifest)
            self.assertEqual((stage / binary).stat().st_ino, inode)

            with (source / binary).open("r+b") as stream:
                stream.write(b"X")
            entry = next(entry for entry in manifest["files"] if entry["path"] == binary)
            with self.assertRaisesRegex(ValueError, "source payload changed"):
                install.copy_payload(source / binary, stage / binary, entry)
            self.assertEqual(payload.verify(stage), manifest)
            self.assertEqual((stage / binary).stat().st_ino, inode)
            self.assertEqual(list((stage / binary).parent.iterdir()), [stage / binary])

            changed = {**manifest, "identity": {**manifest["identity"], "version": "1.2.4"}}
            raw = json.dumps(changed).encode()
            (source / payload.MANIFEST).write_bytes(raw)
            (source / payload.CHECKSUM).write_text(hashlib.sha256(raw).hexdigest() + "\n")
            with self.assertRaisesRegex(ValueError, "authority differs"):
                install.materialize_payload(source, stage, manifest)
            self.assertEqual(payload.verify(stage), manifest)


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
            environments=[module.build_environment()]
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
            materials["frontend.json"] = b'{"replacement":true}'
            with self.assertRaisesRegex(ValueError, "Web metadata"):
                candidate.validate_build(binary, materials, product, version, revision)

    def test_bundled_installer_requires_the_reviewed_checkout(self):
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

    def test_integrated_styles_receipt_binds_checkout_revision_and_font_sources(self):
        frontend = load_script("frontend_receipt", ROOT / "tools/install/scripts/frontend_receipt.py")
        web = ROOT / "web"
        styles = web / "src/styles"
        revision = "b" * 40
        packages = frontend.Packages(web, ROOT, revision)
        owner = packages.owner("src/styles/web-fonts/fonts.css")
        self.assertEqual(owner, "src/styles")
        archive = packages.archive(owner)
        self.assertEqual(archive["package"]["name"], "@xcss/web")
        self.assertEqual(archive["package"]["license"], "Apache-2.0")
        self.assertEqual(archive["files"]["LICENSE"], (styles / "LICENSE").read_bytes())
        source = json.loads((styles / "SOURCE.json").read_text())
        self.assertEqual(archive["source"]["url"],
                         f"https://github.com/isarmg/ana-server/tree/{revision}/web/src/styles")
        for filename in ("provenance.json", "CJK-LICENSE.txt", "MapleMonoFull-Regular.woff2"):
            key = f"web-fonts/{filename}"
            self.assertEqual(hashlib.sha256(archive["files"][key]).hexdigest(), source["files"][key])
        with self.assertRaisesRegex(ValueError, "exact product source revision"):
            frontend.Packages(web, ROOT, "invalid").archive(owner)


class InstalledLifecycleTests(unittest.TestCase):
    def test_ana_upgrade_uses_publication_repository_and_product_archive_name(self):
        upgrade = load_script("upgrade", ROOT / "tools/install/scripts/upgrade.py")
        product, version = "ana-server", "1.0.2"
        name = f"{product}-{version}-linux-x86_64.tar.gz"
        asset = {"name": name, "size": 1, "digest": "sha256:" + "a" * 64,
                 "browser_download_url": f"https://github.com/isarmg/ana-server/releases/download/v{version}/{name}"}
        release = {"tag_name": f"v{version}", "draft": False, "prerelease": False, "assets": [asset]}
        self.assertEqual(upgrade.select_asset(release, product, version), asset)
        asset["browser_download_url"] = f"https://github.com/isarmg/ana/releases/download/v{version}/{name}"
        with self.assertRaisesRegex(ValueError, "outside the official product release"):
            upgrade.select_asset(release, product, version)

        root = Path("/fixture/ana-server")
        installed = {"identity": {"product": product, "version": "1.0.1"}}
        with (patch.object(upgrade.package, "verify", return_value=installed),
              patch.object(upgrade.material_store, "begin", return_value=(None, root)),
              patch.object(upgrade, "download", side_effect=RuntimeError("fixture download")) as download,
              self.assertRaisesRegex(RuntimeError, "fixture download")):
            upgrade.locked_run(SimpleNamespace(version=version), root)
        download.assert_called_once_with(f"https://api.github.com/repos/isarmg/ana-server/releases/tags/v{version}",
                                         root / "release-api.json", 1024 * 1024)

    def test_upgrade_recovers_only_a_failed_apply(self):
        upgrade = load_script("upgrade", ROOT / "tools/install/scripts/upgrade.py")
        product, version = "ana-server", "1.0.2"
        archive_name = f"{product}-{version}-linux-x86_64.tar.gz"
        archive_bytes = b"fixture archive"
        release = {"tag_name": f"v{version}", "assets": [{
            "name": archive_name, "size": len(archive_bytes),
            "digest": "sha256:" + hashlib.sha256(archive_bytes).hexdigest(),
            "browser_download_url": f"https://github.com/isarmg/{product}/releases/download/v{version}/{archive_name}",
        }]}
        setup_hash = "a" * 64
        manifest = {"server": "bin/ana-server", "setup": "libexec/setup", "schema_identity": {"schema_revision": 1},
                    "services": upgrade.package.SERVICES, "files": [
                        {"path": "libexec/setup", "sha256": setup_hash},
                        {"path": "share/systemd/ana-server.service", "sha256": "b" * 64},
                    ]}
        source = {**manifest, "identity": {"product": product, "version": "1.0.1"}}
        target = {**manifest, "identity": {"product": product, "version": version}}
        support = {"release_upgrade_protocol": "fixed-root-payload-v1", "compiled_target": "x86_64-unknown-linux-gnu",
                   "products": [{"product": product, "release_upgrade": True, "durable_recovery": True}]}
        xssc_bytes = b"fixture XSSC executable"
        xssc_hash = hashlib.sha256(xssc_bytes).hexdigest()

        for failure, has_journal, expected_events in (
            (None, True, ["apply", "complete"]),
            ("apply", True, ["apply", "recover", "complete"]),
            ("apply", False, ["apply"]),
            ("complete", True, ["apply", "complete"]),
            ("output", True, ["apply", "complete"]),
        ):
            with self.subTest(failure=failure, has_journal=has_journal), tempfile.TemporaryDirectory() as temporary:
                workspace = Path(temporary)
                root, work = workspace / "installed", workspace / "download"
                for path in (root / "state", root / "config", work):
                    path.mkdir(parents=True)
                unpacked = work / "unpacked" / archive_name.removesuffix(".tar.gz")
                material = work / "download-record.json"
                plan_path = work / "upgrade-plan.json"
                # Stub XSSC's root-owned installation authority without touching the host.
                xssc_parent = SimpleNamespace(lstat=lambda: SimpleNamespace(st_uid=0, st_mode=0o755))
                xssc = SimpleNamespace(parent=root, parents=(xssc_parent,), absolute=lambda: xssc)
                args = SimpleNamespace(xssc=xssc, version=version, timeout=17, operation_timeout=59, max_backup_bytes=4096)
                lock = 42
                events = []
                report = {"product": product, "root": str(root), "schema_identity": source["schema_identity"],
                          "data_dir": str(root / "state"), "state_paths": [str(root / "state"), str(root / "config")],
                          "bind": "127.0.0.1:8080"}

                def fingerprint(path, expected):
                    self.assertIs(path, xssc)
                    self.assertEqual(expected, (0o755, 0))
                    return len(xssc_bytes), xssc_hash

                def download(_url, destination, _maximum):
                    content = json.dumps(release).encode() if destination.name == "release-api.json" else archive_bytes
                    return destination.write_bytes(content)

                def sealed(executable, digest, command, identity, **options):
                    self.assertIsNone(identity)
                    if command[-1] == "config-validate":
                        self.assertEqual((executable, digest, options), (root / "libexec/setup", setup_hash, {"tool_lock_fd": lock}))
                        return json.dumps(report).encode()
                    self.assertIs(executable, xssc)
                    self.assertEqual(digest, xssc_hash)
                    if command == ["support", "--json"]:
                        self.assertEqual(options, {"timeout": args.timeout})
                        return json.dumps(support).encode()
                    self.assertEqual(options, {"timeout": args.operation_timeout, "tool_lock_fd": lock})
                    operation = Path(json.loads(plan_path.read_bytes())["work_directory"])
                    if command == ["--json", "apply-upgrade", "--plan", str(plan_path)]:
                        verify_unit.assert_called_once_with(root, source, report, args.timeout)
                        events.append("apply")
                        if has_journal:
                            operation.mkdir()
                            (operation / "upgrade.json").write_text("{}")
                        if failure == "apply":
                            raise RuntimeError("fixture apply failure")
                        return b"\xff" if failure == "output" else b'{"status":"applied"}'
                    self.assertEqual(command, ["--json", "recover-upgrade", "--work-directory", str(operation)])
                    self.assertTrue((operation / "upgrade.json").is_file())
                    events.append("recover")
                    return b'{"status":"recovered"}'

                def complete(actual_root, record, descriptor, files):
                    self.assertEqual((actual_root, record, descriptor), (root, material, lock))
                    expected = {"release-api.json", "release.tar.gz", "upgrade-plan.json"}
                    expected.update(str((unpacked / path).relative_to(work)) for path in (
                        upgrade.package.MANIFEST, upgrade.package.CHECKSUM, *[item["path"] for item in target["files"]],
                    ))
                    self.assertEqual(files, expected)
                    events.append("complete")
                    if failure == "complete":
                        raise RuntimeError("fixture complete failure")

                with (patch.object(upgrade.package, "verify", side_effect=[source, target]),
                      patch.object(upgrade.package, "fingerprint", side_effect=fingerprint),
                      patch.object(upgrade.material_store, "begin", return_value=(material, work)),
                      patch.object(upgrade.material_store, "complete", side_effect=complete),
                      patch.object(upgrade, "download", side_effect=download),
                      patch.object(upgrade, "extract", return_value=unpacked),
                      patch.object(upgrade, "service_identity", return_value=(1001, 1001)),
                      patch.object(upgrade, "verify_installed_units") as verify_unit,
                      patch.object(upgrade, "sealed_setup", side_effect=sealed), redirect_stdout(StringIO()) as stdout):
                    if failure == "output":
                        with self.assertRaises(UnicodeDecodeError):
                            upgrade.locked_run(args, root, lock)
                    elif failure:
                        with self.assertRaisesRegex(RuntimeError, f"fixture {failure} failure"):
                            upgrade.locked_run(args, root, lock)
                    else:
                        upgrade.locked_run(args, root, lock)
                    verify_unit.assert_called_once_with(root, source, report, args.timeout)
                    self.assertEqual(stdout.getvalue(), "" if failure else '{"status":"applied"}\n')
                self.assertEqual(events, expected_events)

    def test_offline_admin_reset_restores_writers_only_after_its_verified_report(self):
        maintenance = load_script("maintenance", ROOT / "tools/install/scripts/maintenance.py")
        root = Path("/fixture/ana-server")
        work = root / "maintenance/operations/reset"
        record = work / "startup-control.json"
        material = root / "maintenance/materials/reset.json"
        schema = {"application": "ana-server", "application_version": "current",
                  "schema_revision": 1, "schema_sha256": "a" * 64}
        manifest = {"identity": {"product": "ana-server"}, "setup": "libexec/setup",
                    "files": [{"path": "libexec/setup", "sha256": "b" * 64}],
                    "schema_identity": schema, "services": [{"name": "ana-server.service"}]}
        args = SimpleNamespace(root=root, config=None, operation="admin-reset", username="admin@example.test",
                               execute=False, operation_id=None, minimum_age_seconds=None, keep_completed=None)
        report = {"product": "ana-server", "root": str(root), "schema_identity": schema, "initialized": True}
        for actual, valid in [
            (report, True),
            ({**report, "initialized": 1}, False),
            ({**report, "product": "other"}, False),
            ({**report, "root": "/fixture/other"}, False),
            ({**report, "schema_identity": {**schema, "schema_sha256": "c" * 64}}, False),
            ({**report, "schema_identity": {**schema, "schema_revision": True}}, False),
            (b"incomplete JSON", False),
        ]:
            with self.subTest(report=actual):
                output = actual if isinstance(actual, bytes) else json.dumps(actual).encode()
                with (patch.object(maintenance.package, "private_chain", side_effect=lambda path: path),
                      patch.object(maintenance.package, "verify", return_value=manifest),
                      patch.object(maintenance, "require_root"), patch.object(maintenance, "controlled_chain"),
                      patch.object(maintenance, "coordinator_lock", return_value=42),
                      patch.object(maintenance, "os") as process,
                      patch.object(maintenance, "service_identity", return_value=(1001, 1001)),
                      patch.object(maintenance, "directory"),
                      patch.object(maintenance, "credential_input", return_value=b"fixture-password\n"),
                      patch.object(maintenance.material_store, "begin", return_value=(material, work)),
                      patch.object(maintenance.writer_control, "control_writers") as control,
                      patch.object(maintenance, "sealed_setup", return_value=output) as setup,
                      patch.object(maintenance.writer_control, "restore_startup") as restore,
                      patch.object(maintenance.material_store, "complete") as complete,
                      redirect_stdout(StringIO()) as stdout):
                    if valid:
                        maintenance.run(args)
                        restore.assert_called_once_with(record)
                        complete.assert_called_once_with(root, material, 42, {"startup-control.json"})
                        self.assertEqual(json.loads(stdout.getvalue()), report)
                    else:
                        with self.assertRaises(ValueError):
                            maintenance.run(args)
                        restore.assert_not_called()
                        complete.assert_not_called()
                        self.assertEqual(stdout.getvalue(), "")
                    control.assert_called_once_with(["ana-server.service"], record)
                    setup.assert_called_once()
                    self.assertEqual(setup.call_args.args[2][-3:], ["admin-reset", "--username", "admin@example.test"])
                    process.close.assert_called_once_with(42)

    def test_installation_checks_state_once_before_advancing_the_journal(self):
        install = load_script("install", ROOT / "tools/install/scripts/install.py")
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            config = root / "config.json"
            journal_path = root / "journal.json"
            journal = {"operation_id": "fixture-operation", "main_configuration": None}
            install.write_main_configuration(config, b"{}", journal, journal_path, replace=False)
            schema = {"application": "ana-server", "application_version": "current",
                      "schema_revision": 1, "schema_sha256": "a" * 64}
            data = root / "external-state"
            expected = {"product": "ana-server", "root": str(root), "data_dir": str(data),
                        "schema_identity": schema, "runtime_locks": [{"path": str(data / "lock"), "kind": "file"}],
                        "initialized": False}
            ready = {**expected, "initialized": True}
            password = b"fixture-credential\n"

            def verify(helper):
                def advance(value):
                    journal["phase"] = value
                    install.save_install_journal(journal_path, journal)
                install.verify_installation_state(helper, journal, advance, config, expected,
                                                  username="admin@example.test", password=password)

            for starting in ("configuration-validated", "initialize-intent", "initialized",
                             "publish-intent", "published", "units-intent", "units-installed"):
                with self.subTest(starting=starting):
                    journal["phase"] = starting
                    install.save_install_journal(journal_path, journal)

                    def report(*args, **kwargs):
                        durable = json.loads(journal_path.read_bytes())
                        self.assertEqual(durable["phase"], journal["phase"])
                        self.assertEqual(durable["phase"], "initialize-intent" if starting == "configuration-validated" else starting)
                        return ready

                    helper = Mock(side_effect=report)
                    verify(helper)
                    if starting in ("configuration-validated", "initialize-intent"):
                        helper.assert_called_once_with(["--operation-id", "fixture-operation", "initialize",
                                                        "--username", "admin@example.test"], credential=password)
                        self.assertEqual(json.loads(journal_path.read_bytes())["phase"], "initialized")
                    else:
                        helper.assert_called_once_with(["check"])
                        self.assertEqual(json.loads(journal_path.read_bytes())["phase"], starting)

            invalid = [None, [], {"error": {}}, {**ready, "initialized": False},
                       {**ready, "initialized": 1}, {**ready, "product": "other"},
                       {**ready, "root": str(root / "other")}, {**ready, "data_dir": str(root / "other")},
                       {**ready, "runtime_locks": []}, {**ready, "unexpected": None},
                       {**ready, "schema_identity": {**schema, "schema_sha256": "b" * 64}},
                       {**ready, "schema_identity": {**schema, "schema_revision": True}},
                       {**ready, "schema_identity": {**schema, "schema_revision": 1.0}}]
            for phase, stopped_at in (("configuration-validated", "initialize-intent"), ("published", "published")):
                for bad in invalid:
                    with self.subTest(phase=phase, report=bad):
                        journal["phase"] = phase
                        install.save_install_journal(journal_path, journal)
                        helper = Mock(return_value=bad)
                        with self.assertRaisesRegex(ValueError, "state report differs"):
                            verify(helper)
                        helper.assert_called_once()
                        self.assertEqual(json.loads(journal_path.read_bytes())["phase"], stopped_at)

            for failure in (ValueError("maintenance subprocess failed"), json.JSONDecodeError("invalid JSON", "", 0)):
                with self.subTest(failure=failure):
                    journal["phase"] = "configuration-validated"
                    helper = Mock(side_effect=failure)
                    with self.assertRaises(type(failure)):
                        verify(helper)
                    helper.assert_called_once()
                    self.assertEqual(json.loads(journal_path.read_bytes())["phase"], "initialize-intent")

    def test_installation_does_not_checkpoint_a_changed_configuration(self):
        install = load_script("install", ROOT / "tools/install/scripts/install.py")
        for change in ("missing", "replaced", "changed"):
            with self.subTest(change=change), tempfile.TemporaryDirectory() as temporary:
                config = Path(temporary) / "config.json"
                journal = {"phase": "initialize-intent", "operation_id": "fixture-operation",
                           "main_configuration": None}
                install.write_main_configuration(config, b"{}", journal, config.with_name("journal.json"), replace=False)
                report = {"schema_identity": {"schema_revision": 1}, "initialized": False}

                def initialize(*args, **kwargs):
                    if change == "missing":
                        config.unlink()
                    elif change == "replaced":
                        replacement = config.with_name("replacement.json")
                        replacement.write_bytes(b"{}")
                        replacement.chmod(0o600)
                        replacement.replace(config)
                    else:
                        config.write_bytes(b"[]")
                    return {**report, "initialized": True}

                phase = Mock()
                with self.assertRaises((FileNotFoundError, ValueError)):
                    install.verify_installation_state(initialize, journal, phase, config, report,
                                                      username="admin@example.test", password=b"fixture-credential\n")
                phase.assert_called_once_with("initialize-intent")

    def test_installation_accepts_disjoint_writable_paths_and_freezes_configuration(self):
        install = load_script("install", ROOT / "tools/install/scripts/install.py")
        with tempfile.TemporaryDirectory() as temporary:
            workspace = Path(temporary)
            root = workspace / "installed"
            config = root / "config"
            state = root / "state"
            media = workspace / "external-media"
            media_lock = workspace / ".external-media.ana-server.lock"
            main_config = config / "config.json"
            report = {"state_paths": [str(state), str(config), str(media)],
                      "writable_paths": [str(state), str(media), str(media_lock)], "readonly_paths": [str(main_config)],
                      "business_paths": [str(media)], "private_directories": [str(state)],
                      "business_directories": [str(media / "uploads"), str(media / "blobs")],
                      "private_files": [str(state / "ana-server.sqlite3"), str(media_lock)],
                      "shared_paths": [], "config_write_paths": []}
            self.assertEqual(install.validate_resource_paths(report, config), {state, media, media_lock})

            for field, value, message in (
                ("shared_paths", [str(media)], "no shared paths"),
                ("config_write_paths", [str(main_config)], "no configuration writes"),
                ("writable_paths", [str(config)], "cannot include configuration"),
                ("writable_paths", [str(main_config)], "cannot include configuration"),
                ("writable_paths", [str(media), str(root)], "cannot include configuration"),
                ("business_directories", [str(media)], "below declared media storage"),
                ("business_directories", [str(config)], "below declared media storage"),
                ("business_directories", [str(media_lock)], "below declared media storage"),
            ):
                with self.subTest(field=field, value=value), self.assertRaisesRegex(ValueError, message):
                    install.validate_resource_paths({**report, field: value}, config)

            config.mkdir(parents=True, mode=0o700)
            main_config.write_bytes(b"{}")
            main_config.chmod(0o600)
            install.freeze_configuration_permissions(root, os.getegid())
            for path, mode in ((config, 0o750), (main_config, 0o640)):
                info = path.lstat()
                self.assertEqual((info.st_uid, info.st_gid, stat.S_IMODE(info.st_mode)),
                                 (os.geteuid(), os.getegid(), mode))

    def test_installation_rejects_inherited_acl_before_widening_configuration(self):
        install = load_script("install", ROOT / "tools/install/scripts/install.py")
        access = "system.posix_acl_access"
        default = "system.posix_acl_default"
        # Linux ACL xattr v2. Use a named UID available in the test's user namespace.
        acl = struct.pack("<I", 2) + b"".join(struct.pack("<HHI", *entry) for entry in (
            (1, 7, 0xffffffff), (2, 5, os.geteuid()), (4, 0, 0xffffffff),
            (16, 5, 0xffffffff), (32, 0, 0xffffffff),
        ))
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / "installed"
            root.mkdir()
            media = Path(temporary) / "external-media"
            media.mkdir()
            try:
                os.setxattr(root, default, acl)
                os.setxattr(media, default, acl)
            except OSError as error:
                if error.errno == errno.ENOTSUP:
                    self.skipTest("filesystem does not support POSIX ACLs")
                raise

            config = root / "config"
            config.mkdir(mode=0o700)
            main_config = config / "config.json"
            fd = os.open(main_config, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            with os.fdopen(fd, "wb") as stream:
                stream.write(b"{}")
            paths = (config, main_config)
            initial = [path.lstat() for path in paths]
            self.assertEqual([stat.S_IMODE(info.st_mode) for info in initial], [0o700, 0o600])

            def require_unchanged_on_refusal():
                with self.assertRaisesRegex(ValueError, "additional POSIX ACL"):
                    install.freeze_configuration_permissions(root, os.getegid())
                for path, before in zip(paths, initial):
                    now = path.lstat()
                    self.assertTrue(os.path.samestat(before, now))
                    self.assertEqual((now.st_mode, now.st_uid, now.st_gid),
                                     (before.st_mode, before.st_uid, before.st_gid))
                self.assertEqual(main_config.read_bytes(), b"{}")

            file_acl = os.getxattr(main_config, access)
            directory_acl = os.getxattr(config, access)
            require_unchanged_on_refusal()
            self.assertEqual(os.getxattr(main_config, access), file_acl)
            os.removexattr(main_config, access)
            require_unchanged_on_refusal()
            self.assertEqual(os.getxattr(config, access), directory_acl)
            os.removexattr(config, access)
            require_unchanged_on_refusal()
            self.assertEqual(os.getxattr(config, default), acl)
            os.removexattr(config, default)

            install.freeze_configuration_permissions(root, os.getegid())
            self.assertEqual([stat.S_IMODE(path.lstat().st_mode) for path in paths], [0o750, 0o640])
            self.assertEqual(os.getxattr(media, default), acl)

    def test_media_permission_probe_requires_readable_writable_directories(self):
        install = load_script("install", ROOT / "tools/install/scripts/install.py")

        def probe(*paths):
            command = install.permission_probe_command((os.geteuid(), os.getegid()),
                                                       write_directories=[str(path) for path in paths])
            spec = json.loads(command[-1])
            spec['identity']['groups'] = os.getgroups()
            return subprocess.run([sys.executable, *command[1:-1], json.dumps(spec)],
                                  capture_output=True, check=False, timeout=10)

        with tempfile.TemporaryDirectory() as temporary:
            media = Path(temporary) / 'external-media'
            uploads, blobs = media / 'uploads', media / 'blobs'
            for path in (media, uploads, blobs):
                path.mkdir(mode=0o700)
            marker = uploads / 'preserved'
            marker.write_bytes(b'original bytes')
            modes = {path: path.stat().st_mode for path in (media, uploads, blobs)}
            result = probe(media, uploads, blobs)
            self.assertEqual(result.returncode, 0, result.stderr.decode())
            self.assertEqual(json.loads(result.stdout)['status'], 'permissions_verified')
            self.assertEqual({path: path.stat().st_mode for path in modes}, modes)
            self.assertEqual(set(media.iterdir()), {uploads, blobs})
            self.assertEqual(list(uploads.iterdir()), [marker])
            self.assertEqual(list(blobs.iterdir()), [])

            alias = media / 'alias'
            alias.symlink_to(blobs, target_is_directory=True)
            for path in (marker, alias):
                with self.subTest(path=path):
                    self.assertNotEqual(probe(path).returncode, 0)
            self.assertEqual(marker.read_bytes(), b'original bytes')

            if os.geteuid() != 0:
                for mode in (0o300, 0o500):
                    with self.subTest(mode=oct(mode)):
                        uploads.chmod(mode)
                        try:
                            result = probe(uploads)
                            self.assertNotEqual(result.returncode, 0)
                            self.assertIn(b'PermissionError', result.stderr)
                        finally:
                            uploads.chmod(0o700)
                        self.assertEqual(list(uploads.iterdir()), [marker])

    def test_current_upgrade_archive_extracts_verified_modes_under_private_umask(self):
        upgrade = load_script("upgrade", ROOT / "tools/install/scripts/upgrade.py")
        with tempfile.TemporaryDirectory() as temporary:
            workspace = Path(temporary)
            archive = workspace / "release.tar.gz"
            with tarfile.open(archive, "w:gz") as output:
                for name in ("release", "release/bin"):
                    directory = tarfile.TarInfo(name)
                    directory.type = tarfile.DIRTYPE
                    directory.mode = 0o755
                    output.addfile(directory)
                executable = tarfile.TarInfo("release/bin/ana-server")
                executable.mode = 0o755
                output.addfile(executable)
            destination = workspace / "target"
            destination.mkdir(mode=0o700)
            previous = os.umask(0o077)
            try:
                release = upgrade.extract(archive, destination)
            finally:
                os.umask(previous)
            for path in (release, release / "bin", release / "bin/ana-server"):
                self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o755)

if __name__=="__main__":unittest.main()
