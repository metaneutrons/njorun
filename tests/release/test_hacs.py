# SPDX-FileCopyrightText: 2026 Fabian Schmieder
# SPDX-License-Identifier: GPL-3.0-or-later
"""HACS metadata and deterministic release archive tests."""

import hashlib
import importlib.util
import json
import pathlib
import tempfile
import unittest
import zipfile

ROOT = pathlib.Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("hacs_release", ROOT / "scripts/release/hacs.py")
hacs_release = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(hacs_release)


class HacsMetadataTests(unittest.TestCase):
    def test_hacs_manifest_selects_the_release_archive(self):
        manifest = json.loads((ROOT / "hacs.json").read_text())
        self.assertEqual(
            manifest,
            {
                "filename": "njorun.zip",
                "hide_default_branch": True,
                "homeassistant": "2026.11.0",
                "name": "Njörun",
                "zip_release": True,
            },
        )

    def test_integration_manifest_has_hacs_required_metadata(self):
        manifest = json.loads(
            (ROOT / "custom_components/njorun/manifest.json").read_text()
        )
        self.assertEqual(manifest["domain"], "njorun")
        self.assertEqual(manifest["codeowners"], ["@metaneutrons"])
        self.assertEqual(
            manifest["documentation"], "https://github.com/metaneutrons/njorun"
        )
        self.assertEqual(
            manifest["issue_tracker"], "https://github.com/metaneutrons/njorun/issues"
        )
        self.assertRegex(manifest["version"], r"^\d+\.\d+\.\d+$")

    def test_integration_manifest_allows_tablet_discovery_with_an_existing_entry(self):
        manifest = json.loads(
            (ROOT / "custom_components/njorun/manifest.json").read_text()
        )
        self.assertFalse(manifest.get("single_config_entry", False))

    def test_required_ci_runs_hacs_and_hassfest_without_ignores(self):
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        self.assertIn("hacs/action@1ebf01c408f29afcb6406bd431bc98fd8cbb15aa", workflow)
        self.assertIn(
            "home-assistant/actions/hassfest@86d4564712fa02543c808e3a693dd04f9d3f8361",
            workflow,
        )
        self.assertNotIn("ignore:", workflow)
        self.assertIn("needs: [quality, commit-hygiene, host, p4-build, hassfest, hacs]", workflow)

    def test_release_builds_and_reads_back_the_hacs_asset(self):
        workflow = (ROOT / ".github/workflows/release.yml").read_text()
        self.assertIn("scripts/release/hacs.py build", workflow)
        self.assertIn("--out \"$RUNNER_TEMP/release/njorun.zip\"", workflow)
        self.assertIn("gh release download \"v$VERSION\" --pattern njorun.zip", workflow)
        self.assertIn("cmp \"$RUNNER_TEMP/release/njorun.zip\"", workflow)
        self.assertIn("scripts/release/hacs.py verify", workflow)


class HacsArchiveTests(unittest.TestCase):
    VERSION = "1.2.3-beta.4"

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory = pathlib.Path(directory.name)

    def build(self, name="njorun.zip"):
        output = self.directory / name
        hacs_release.build_archive(self.VERSION, output)
        return output

    def test_archive_contains_only_tracked_integration_files_at_its_root(self):
        output = self.build()
        expected = [name for _, name in hacs_release.tracked_integration_files()]
        with zipfile.ZipFile(output) as archive:
            self.assertEqual(archive.namelist(), expected)
            manifest = json.loads(archive.read("manifest.json"))
        self.assertEqual(manifest["version"], self.VERSION)
        self.assertNotIn("custom_components/njorun", "\n".join(expected))

    def test_build_is_byte_reproducible(self):
        first = self.build("first.zip")
        second = self.build("second.zip")
        self.assertEqual(hashlib.sha256(first.read_bytes()).digest(),
                         hashlib.sha256(second.read_bytes()).digest())

    def test_source_manifest_is_not_modified(self):
        source = ROOT / "custom_components/njorun/manifest.json"
        before = source.read_bytes()
        self.build()
        self.assertEqual(source.read_bytes(), before)

    def test_bad_version_is_rejected_without_output(self):
        output = self.directory / "njorun.zip"
        with self.assertRaisesRegex(SystemExit, "version must be"):
            hacs_release.build_archive("v1.2.3", output)
        self.assertFalse(output.exists())

    def test_tampered_archive_is_rejected(self):
        output = self.build()
        with zipfile.ZipFile(output, "a") as archive:
            archive.writestr("unexpected.py", "pass\n")
        with self.assertRaisesRegex(SystemExit, "contents differ"):
            hacs_release.verify_archive(output, self.VERSION)

    def test_wrong_expected_version_is_rejected(self):
        output = self.build()
        with self.assertRaisesRegex(SystemExit, "version does not match"):
            hacs_release.verify_archive(output, "1.2.3")


if __name__ == "__main__":
    unittest.main()
