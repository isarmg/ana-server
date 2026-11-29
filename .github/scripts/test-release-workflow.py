import hashlib
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
PUBLISH = ROOT / ".github/scripts/publish-tested-release.sh"
GATE = ROOT / "scripts/check-workflow-supply-chain.sh"
TAG = "v1.2.3"


class ReleaseWorkflowTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.source = Path(work.name)
        self.git("init", "--quiet")
        self.git("config", "user.name", "Release test")
        self.git("config", "user.email", "release@example.invalid")
        self.notes = Path("docs/releases/1.2.3.md")
        (self.source / self.notes.parent).mkdir(parents=True)
        (self.source / self.notes).write_text("Release notes\n")
        self.git("add", ".")
        self.git("commit", "--quiet", "-m", "Release source")
        self.git("tag", "-a", TAG, "-m", "Tested tag")

        self.delivery = self.source / "delivery"
        self.delivery.mkdir()
        self.archive = self.delivery / "ana-server-1.2.3-linux-x86_64.tar.gz"
        self.checksums = self.delivery / "SHA256SUMS"
        self.archive.write_bytes(b"tested archive bytes")
        digest = self.write_checksums()

        bin_dir = self.source / "bin"
        bin_dir.mkdir()
        gh = bin_dir / "gh"
        gh.write_text(
            '#!/bin/bash\n'
            'if [[ "$1 $2" == "release view" ]]; then exit 1; fi\n'
            'printf "%s\\n" "$@" > "$PUBLISH_LOG"\n'
        )
        gh.chmod(0o755)
        self.log = self.source / "publish.log"
        self.environment = os.environ | {
            "PATH": f"{bin_dir}:{os.environ['PATH']}",
            "PUBLISH_LOG": str(self.log),
            "RELEASE_TAG": TAG,
            "TESTED_REVISION": self.git("rev-parse", "HEAD"),
            "TESTED_TAG_OBJECT": self.git("rev-parse", f"refs/tags/{TAG}"),
            "TESTED_ARCHIVE_SHA256": digest,
        }

    def git(self, *arguments):
        return subprocess.check_output(
            ["git", *arguments], cwd=self.source, text=True
        ).strip()

    def write_checksums(self):
        digest = hashlib.sha256(self.archive.read_bytes()).hexdigest()
        self.checksums.write_text(f"{digest}  {self.archive.name}\n")
        return digest

    def publish(self):
        return subprocess.run(
            ["bash", str(PUBLISH), str(self.delivery)], cwd=self.source,
            env=self.environment, capture_output=True, text=True,
        )

    def test_publishes_the_tested_files_without_rewriting_checksums(self):
        original = self.checksums.read_bytes()
        result = self.publish()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.checksums.read_bytes(), original)
        self.assertEqual(self.log.read_text().splitlines(), [
            "release", "create", TAG, str(self.archive), str(self.checksums),
            "--verify-tag", "--notes-file", str(self.notes), "--title", TAG,
        ])

    def test_refuses_modified_bytes_even_if_the_checksum_is_replaced(self):
        self.archive.write_bytes(b"replacement archive bytes")
        self.assertNotEqual(self.publish().returncode, 0)
        self.write_checksums()
        self.assertNotEqual(self.publish().returncode, 0)
        self.assertFalse(self.log.exists())

    def test_refuses_modified_checksum_file_with_the_original_digest(self):
        self.checksums.write_bytes(self.checksums.read_bytes() + b"\n")
        self.assertNotEqual(self.publish().returncode, 0)
        self.assertFalse(self.log.exists())

    def test_refuses_a_recreated_tag_at_the_same_commit(self):
        self.git("tag", "-fa", TAG, "-m", "Replacement annotation")
        self.assertNotEqual(self.publish().returncode, 0)
        self.assertFalse(self.log.exists())

    def test_write_permission_remains_scoped_to_verified_tag_pushes(self):
        relative = Path(".github/workflows/ci.yml")
        workflow = (ROOT / relative).read_text()
        path = self.source / relative
        path.parent.mkdir(parents=True)
        path.write_text(workflow)
        self.git("add", str(relative))

        def gate():
            return subprocess.run(["bash", str(GATE)], cwd=self.source,
                                  capture_output=True, text=True)

        baseline = gate()
        self.assertEqual(baseline.returncode, 0, baseline.stderr)
        for before, after, error in [
            ("needs: installed_candidate", "needs: rust", "depend on the installed candidate"),
            ("github.ref_type == 'tag' && !github.event.deleted", "always()", "only for a tag push"),
            ("contents: read", "contents: write", "must use contents: read"),
        ]:
            with self.subTest(change=before):
                changed = workflow.replace(before, after, 1)
                self.assertNotEqual(changed, workflow)
                path.write_text(changed)
                result = gate()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(error, result.stderr)


if __name__ == "__main__":
    unittest.main()
