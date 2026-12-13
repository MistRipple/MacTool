"""Offline policy tests. There is no GitHub, keychain or notary access here."""
import unittest

from workspace import LOCAL_SIGNER, SOURCE, Product, check_origin, check_signing, inventory


class WorkspaceTests(unittest.TestCase):
    def test_inventory_and_entrypoints(self):
        apps, _ = inventory()
        self.assertIn("MistHub", apps)
        for name, app in apps.items():
            self.assertEqual(app.path.name, name)
            for script, action in (("bundle_app", "bundle"), ("package_release", "package"),
                                   ("verify_local", "verify"), ("release", "release")):
                wrapper = app.path / "scripts" / (script + ".sh")
                self.assertIn(f'../MistKit/scripts/distribute.py {action} {name} "$@"',
                              wrapper.read_text(), str(wrapper))

    def test_equal_versions_have_distinct_source_tags(self):
        a, b = (Product(n, "1.2.3", {}) for n in ("Pano", "Tido"))
        self.assertEqual(a.source_tag, "pano-v1.2.3")
        self.assertNotEqual(a.source_tag, b.source_tag)
        self.assertEqual(a.public_tag, b.public_tag)
        self.assertEqual(b.public_tag, "v1.2.3")
        self.assertEqual(b.public_repo, "MistRipple/tido-releases")

    def test_no_cross_product_signing_or_notary(self):
        dev = "Developer ID Application: Example"
        check_signing("Tido", "package", LOCAL_SIGNER, False)
        check_signing("MistHub", "package", dev, True)
        for name in ("Tido", "MistHub"):
            check_signing(name, "bundle", "-", False)
            with self.assertRaises(SystemExit):
                check_signing(name, "package", "-", False)
        for name, identity, notarize in (("MistHub", LOCAL_SIGNER, False),
                                          ("Tido", dev, False), ("Tido", dev, True),
                                          ("Tido", LOCAL_SIGNER, True)):
            with self.assertRaises(SystemExit):
                check_signing(name, "package", identity, notarize)

    def test_origin_rejects_alternative_push_destination(self):
        good = f"https://github.com/{SOURCE}.git"
        check_origin(good, f"git@github.com:{SOURCE}.git")
        for bad in (good + "-other", good + "\n" + good,
                    good.replace("MacTool", "Tido"), good.replace("github.", "othergithub.")):
            with self.assertRaises(SystemExit):
                check_origin(good, bad)
            with self.assertRaises(SystemExit):
                check_origin(bad, good)


if __name__ == "__main__":
    unittest.main()
