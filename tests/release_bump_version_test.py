"""Tests for release/bump_version.py."""
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location(
    'bump_version', Path(__file__).resolve().parents[1] / 'release/bump_version.py'
)
bump = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bump)


class BumpVersionTest(unittest.TestCase):
    def make_repo(self, root, version='0.5.28'):
        (root / 'Cargo.toml').write_text(
            f'[package]\nname = "live-archive-core"\nversion = "{version}"\n',
            encoding='utf-8',
        )
        tauri = root / 'crates' / 'live-archive-tauri'
        tauri.mkdir(parents=True)
        (tauri / 'Cargo.toml').write_text(
            f'[package]\nname = "live-archive-tauri"\nversion = "{version}"\n',
            encoding='utf-8',
        )
        (tauri / 'tauri.conf.json').write_text(
            json.dumps({'productName': '直播助手', 'version': version}),
            encoding='utf-8',
        )
        gui = root / 'crates' / 'live-archive-gui'
        gui.mkdir(parents=True)
        (gui / 'Cargo.toml').write_text(
            f'[package]\nname = "live-archive-gui"\nversion = "{version}"\n',
            encoding='utf-8',
        )

    def test_bumps_all_manifests_and_scaffolds_release_notes(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            self.make_repo(repo, '0.5.28')
            current, changed = bump.bump_version(repo, '0.5.29')
            self.assertEqual(current, '0.5.28')
            self.assertEqual(len(changed), 5)
            self.assertIn('version = "0.5.29"', (repo / 'Cargo.toml').read_text(encoding='utf-8'))
            self.assertIn(
                'version = "0.5.29"',
                (repo / 'crates/live-archive-tauri/Cargo.toml').read_text(encoding='utf-8'),
            )
            self.assertEqual(
                json.loads((repo / 'crates/live-archive-tauri/tauri.conf.json').read_text(encoding='utf-8'))['version'],
                '0.5.29',
            )
            self.assertIn(
                'version = "0.5.29"',
                (repo / 'crates/live-archive-gui/Cargo.toml').read_text(encoding='utf-8'),
            )
            notes = repo / 'docs/releases/moderation-release-0.5.29.md'
            self.assertTrue(notes.is_file())
            self.assertIn('v0.5.29', notes.read_text(encoding='utf-8'))

    def test_rejects_non_increasing_or_invalid_versions(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            self.make_repo(repo, '0.5.28')
            with self.assertRaises(ValueError):
                bump.bump_version(repo, '0.5.28')
            with self.assertRaises(ValueError):
                bump.bump_version(repo, '0.5.27')
            with self.assertRaises(ValueError):
                bump.bump_version(repo, 'v0.5.29')

    def test_dry_run_makes_no_disk_changes(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            self.make_repo(repo, '0.5.28')
            _, changed = bump.bump_version(repo, '0.5.29', dry_run=True)
            self.assertEqual(len(changed), 5)
            self.assertIn('version = "0.5.28"', (repo / 'Cargo.toml').read_text(encoding='utf-8'))
            self.assertFalse((repo / 'docs/releases/moderation-release-0.5.29.md').exists())


if __name__ == '__main__':
    unittest.main()
