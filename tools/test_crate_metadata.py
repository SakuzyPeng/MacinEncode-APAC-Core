"""Check that Cargo packages carry the project's notices and usable links."""
from pathlib import Path
import re
import tomllib
import unittest


ROOT = Path(__file__).resolve().parents[1]


class CrateMetadataTests(unittest.TestCase):
    def test_license_copies_match_the_workspace(self):
        for manifest in (ROOT / "crates").glob("*/Cargo.toml"):
            with self.subTest(crate=manifest.parent.name):
                self.assertEqual((manifest.parent / "LICENSE").read_bytes(),
                                 (ROOT / "LICENSE").read_bytes())
        core = ROOT / "crates" / "macinencode-apac-core"
        for name in ("LICENSES/Apache-2.0.txt", "THIRD_PARTY.md"):
            with self.subTest(notice=name):
                self.assertEqual((core / name).read_bytes(), (ROOT / name).read_bytes())

    def test_packaged_readme_does_not_depend_on_the_checkout(self):
        meta = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
        package = meta["workspace"]["package"]
        prefix = package["repository"] + "/blob/main/"
        readme = (ROOT / package["readme"]).read_text(encoding="utf-8")
        for link in re.findall(r"\]\(([^)]+)\)", readme):
            with self.subTest(link=link):
                self.assertTrue(link.startswith(("#", "https://")))
                if link.startswith(prefix):
                    path = link.removeprefix(prefix).split("#")[0]
                    self.assertTrue((ROOT / path).is_file())
