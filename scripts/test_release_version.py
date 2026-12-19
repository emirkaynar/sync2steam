import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import release_version as release


class ReleaseChecks(unittest.TestCase):
    def test_workspace_versions(self):
        release.check_workspace("0.0.1", [{"name": "app", "version": "0.0.1"}])
        with self.assertRaisesRegex(ValueError, "core"):
            release.check_workspace("0.0.1", [{"name": "core", "version": "0.1.0"}])
        for bad in ["01.2.3", "1.0", "1.0.0-rc.1", "0.0.65536"]:
            with self.subTest(version=bad), self.assertRaises(ValueError):
                release.check_workspace(bad, [])

    def test_changelog(self):
        current = "## 0.0.2\n\n### Fixed\n\nLaunch\n"
        old = "## 0.0.1\nFirst release\n"
        self.assertEqual(release.release_notes("0.0.2", current + old), "### Fixed\n\nLaunch\n")
        for bad in ["", old, current * 2, "## 0.0.2\n\n", old + current]:
            with self.subTest(notes=bad), self.assertRaises(ValueError):
                release.release_notes("0.0.2", bad)

    def test_tag_and_history(self):
        with tempfile.TemporaryDirectory() as temp, patch.object(release, "ROOT", Path(temp)):
            git = release.git
            git("init", "--quiet", "--initial-branch=master")
            git("config", "user.name", "Release fixture")
            git("config", "user.email", "fixture@example.invalid")
            git("config", "commit.gpgsign", "false")
            git("config", "tag.gpgsign", "false")
            git("commit", "--allow-empty", "-m", "first")
            git("update-ref", "refs/remotes/origin/master", "HEAD")
            git("tag", "v0.0.8")
            git("tag", "-a", "v0.0.9", "-m", "previous")
            git("commit", "--allow-empty", "-m", "second")
            git("tag", "-a", "v0.0.10", "-m", "current")
            for tag in ["0.0.10", "v0.0.010", "v0.0.9", "v0.0.10-beta", "v0.0.10/other"]:
                with self.subTest(tag=tag), self.assertRaisesRegex(ValueError, "Expected tag"):
                    release.check_tag("0.0.10", tag)
            for version in ["0.0.8", "0.0.9"]:
                with self.assertRaisesRegex(ValueError, "annotated tag"):
                    release.check_tag(version, f"v{version}")
            with self.assertRaisesRegex(ValueError, "outside master"):
                release.check_tag("0.0.10", "v0.0.10")
            git("update-ref", "refs/remotes/origin/master", "HEAD")
            release.check_tag("0.0.10", "v0.0.10")
            git("tag", "v0.1.0")
            with self.assertRaisesRegex(ValueError, "newer"):
                release.check_tag("0.0.10", "v0.0.10")


if __name__ == "__main__":
    unittest.main()
