"""lifafa/fork/with-suite-common.py: a copy of lifafa/ that builds on its own.

Lifafa links ../suite-common, which a Flatpak build does not copy into the
sandbox; the script brings the shared crates into the tree. These check that
it does so on a copy of the real files, and that it refuses a tree it does not
recognise rather than half-rewriting it.
"""

import configparser
import os
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "lifafa" / "fork" / "with-suite-common.py"


class WithSuiteCommonTest(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir)
        shutil.copy(ROOT / "Cargo.toml", self.dir / "Cargo.toml")
        (self.dir / "lifafa").mkdir()
        shutil.copy(ROOT / "lifafa" / "Cargo.toml", self.dir / "lifafa" / "Cargo.toml")
        shutil.copy(ROOT / "lifafa" / "co.hyprlab.Hylki.yml", self.dir / "lifafa" / "co.hyprlab.Hylki.yml")
        for crate in ("suite-common", "suite-common-core"):
            shutil.copytree(ROOT / crate, self.dir / crate, ignore=shutil.ignore_patterns("target"))
        shutil.copytree(ROOT / "flatpak", self.dir / "flatpak")
        # suite-common's About embeds Mandelbrot's metainfo too (#2848).
        mandelbrot_metainfo = Path("mandelbrot/data/org.tunaos.mandelbrot.metainfo.xml.in.in")
        (self.dir / mandelbrot_metainfo.parent).mkdir(parents=True)
        shutil.copy(ROOT / mandelbrot_metainfo, self.dir / mandelbrot_metainfo)
        self.tree = self.dir / "lifafa"

    def run_script(self):
        return subprocess.run([sys.executable, str(SCRIPT), str(self.tree)], capture_output=True, text=True)

    def test_brings_the_crates_in_and_points_lifafa_at_them(self):
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stderr)
        manifest = tomllib.loads((self.tree / "Cargo.toml").read_text())
        self.assertEqual(manifest["dependencies"]["suite-common"], {"path": "suite-common"})
        self.assertEqual(manifest["workspace"]["exclude"], ["suite-common", "suite-common-core"])
        for crate in ("suite-common", "suite-common-core"):
            self.assertTrue((self.tree / crate / "src" / "lib.rs").is_file(), crate)
        # suite-common's own path to the core crate now resolves inside the tree.
        common = tomllib.loads((self.tree / "suite-common" / "Cargo.toml").read_text())
        self.assertEqual(common["dependencies"]["suite-common-core"], {"path": "../suite-common-core"})

    def test_writes_out_what_the_crates_inherit_from_the_root_workspace(self):
        self.assertEqual(self.run_script().returncode, 0)
        root_deps = tomllib.loads((self.dir / "Cargo.toml").read_text())["workspace"]["dependencies"]
        for crate in ("suite-common", "suite-common-core"):
            text = (self.tree / crate / "Cargo.toml").read_text()
            self.assertNotIn("workspace = true", text, crate)
            for name, spec in tomllib.loads(text).get("dependencies", {}).items():
                if name in root_deps and isinstance(spec, dict) and "path" not in spec:
                    self.assertEqual(spec, root_deps[name], f"{crate}: {name}")

    def test_writes_out_the_lints_the_crates_inherit(self):
        self.assertEqual(self.run_script().returncode, 0)
        root_lints = tomllib.loads((self.dir / "Cargo.toml").read_text())["workspace"].get("lints", {})
        for crate in ("suite-common", "suite-common-core"):
            lints = tomllib.loads((self.tree / crate / "Cargo.toml").read_text()).get("lints", {})
            self.assertEqual(lints, root_lints, crate)

    def test_points_a_direct_suite_common_core_dependency_at_its_copy_too(self):
        manifest = self.tree / "Cargo.toml"
        text = manifest.read_text()
        # Lifafa has had this line since #2200; add it where it does not.
        if 'suite-common-core = { path = "../suite-common-core" }' not in text:
            text = text.replace(
                'suite-common = { path = "../suite-common" }\n',
                'suite-common = { path = "../suite-common" }\nsuite-common-core = { path = "../suite-common-core" }\n')
            manifest.write_text(text)
        self.assertEqual(self.run_script().returncode, 0)
        deps = tomllib.loads(manifest.read_text())["dependencies"]
        self.assertEqual(deps["suite-common"], {"path": "suite-common"})
        self.assertEqual(deps["suite-common-core"], {"path": "suite-common-core"})

    def test_brings_what_the_crates_embed_from_outside_themselves(self):
        # suite-common's About embeds the office apps' metainfo from
        # ../../flatpak/; without a copy, Lifafa's Flatpak build stops at
        # "couldn't read suite-common/src/../../flatpak/..." (#2254).
        self.assertEqual(self.run_script().returncode, 0)
        include = re.compile(r'include_(?:str|bytes)!\(\s*"([^"]+)"\s*\)')
        found = 0
        for crate in ("suite-common", "suite-common-core"):
            for source in (self.tree / crate).rglob("*.rs"):
                for literal in include.findall(source.read_text()):
                    found += 1
                    self.assertTrue((source.parent / literal).resolve().is_file(),
                                    f"{source.relative_to(self.tree)}: {literal}")
        self.assertGreater(found, 0)
        for app in ("letters", "tables", "decks"):
            name = f"org.tunaos.{app}.metainfo.xml"
            self.assertEqual((self.tree / "flatpak" / name).read_bytes(),
                             (ROOT / "flatpak" / name).read_bytes())

    def test_the_flatpak_installs_the_suite_schema(self):
        """The welcome Lifafa calls reads org.tunaos.suite; without the schema
        it is silent (#2848)."""
        self.assertEqual(self.run_script().returncode, 0)
        schema = "flatpak/org.tunaos.suite.gschema.xml"
        self.assertEqual((self.tree / schema).read_bytes(), (ROOT / schema).read_bytes())
        text = (self.tree / "co.hyprlab.Hylki.yml").read_text()
        app = text.split("  - name: hylki\n", 1)[1].split("\n  - name: ", 1)[0]
        self.assertIn(f"- install -Dm644 {schema} /app/share/glib-2.0/schemas/org.tunaos.suite.gschema.xml", app)
        self.assertIn("- glib-compile-schemas /app/share/glib-2.0/schemas/", app)
        # A second run (a rebuilt checkout) does not add the lines twice.
        self.assertEqual(self.run_script().returncode, 0)
        self.assertEqual((self.tree / "co.hyprlab.Hylki.yml").read_text(), text)

    def test_the_schema_is_installed_after_the_app_binary(self):
        """After the line fork/rebrand.sh rewrites to its CARGO_TARGET_DIR
        form, so its anchor (the line's start) is unchanged."""
        self.assertEqual(self.run_script().returncode, 0)
        text = (self.tree / "co.hyprlab.Hylki.yml").read_text()
        install = text.index("- install -Dm755 target/release/hylki /app/bin/hylki")
        self.assertLess(install, text.index("org.tunaos.suite.gschema.xml /app/share/glib-2.0"))

    def test_refuses_a_manifest_it_cannot_place_the_schema_in(self):
        manifest = self.tree / "co.hyprlab.Hylki.yml"
        manifest.write_text(manifest.read_text().replace("target/release/hylki /app/bin/hylki", "elsewhere"))
        result = self.run_script()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("co.hyprlab.Hylki.yml", result.stderr)

    def test_refuses_an_embedded_file_that_is_missing(self):
        (self.dir / "flatpak" / "org.tunaos.tables.metainfo.xml").unlink()
        result = self.run_script()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("org.tunaos.tables.metainfo.xml", result.stderr)

    def test_refuses_a_tree_that_does_not_link_suite_common_as_expected(self):
        manifest = self.tree / "Cargo.toml"
        manifest.write_text(manifest.read_text().replace('path = "../suite-common"', 'path = "elsewhere"'))
        result = self.run_script()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("suite-common", result.stderr)

    def test_refuses_a_tree_outside_the_suite(self):
        (self.dir / "Cargo.toml").unlink()
        self.assertNotEqual(self.run_script().returncode, 0)


class RebrandInstallPathsTest(unittest.TestCase):
    """fork/rebrand.sh moves the Rust modules' cargo target directory, so
    every binary it builds has to be installed from there."""

    def test_no_binary_is_installed_from_the_default_target_directory(self):
        tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, tmp)
        tree = tmp / "lifafa"
        shutil.copytree(ROOT / "lifafa", tree, ignore=shutil.ignore_patterns("target", "native"))
        result = subprocess.run(
            ["bash", str(tree / "fork" / "rebrand.sh"), str(tree)],
            capture_output=True, text=True, env={**os.environ, "HYLKI_REBRAND_IN_PLACE": "1"},
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        manifest = (tree / "fork" / "org.tunaos.lifafa.yml").read_text()
        self.assertIn('"$CARGO_TARGET_DIR"/release/hylki-flatpak-spawn /app/bin/flatpak-spawn', manifest)
        self.assertNotRegex(manifest, r"(?m)^ *- install .* target/release/")


if __name__ == "__main__":
    unittest.main()


class RebrandedBusIdentityTest(unittest.TestCase):
    """lifafa/fork/rebrand.sh gives the built app the suite's D-Bus identity
    (#2538): the bus name, the activation service, the desktop file and GNOME
    Shell's search provider are all `org.tunaos.lifafa`, and the provider's
    object path the code registers is the one its .ini names."""

    @classmethod
    def setUpClass(cls):
        cls.dir = Path(tempfile.mkdtemp())
        tree = cls.dir / "lifafa"
        shutil.copytree(ROOT / "lifafa", tree, ignore=shutil.ignore_patterns("target", ".rebranded"))
        result = subprocess.run(["bash", str(ROOT / "lifafa" / "fork" / "rebrand.sh"), str(tree)], capture_output=True, text=True)
        if result.returncode != 0:
            shutil.rmtree(cls.dir)
            raise AssertionError(f"rebrand.sh failed:\n{result.stdout}\n{result.stderr}")
        cls.data = tree / "data"
        cls.src = tree / "src"

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.dir)

    def ini(self, name):
        return dict(
            line.split("=", 1) for line in (self.data / name).read_text().splitlines() if "=" in line and not line.startswith("#")
        )

    def test_the_bus_activation_service_owns_the_suite_name(self):
        self.assertEqual(self.ini("org.tunaos.lifafa.service")["Name"], "org.tunaos.lifafa")
        self.assertEqual(self.ini("org.tunaos.lifafa.Restart.service")["Name"], "org.tunaos.lifafa.Restart")

    def test_the_search_provider_is_reached_on_the_suite_name_and_path(self):
        provider = self.ini("org.tunaos.lifafa.search-provider.ini")
        self.assertEqual(provider["DesktopId"], "org.tunaos.lifafa.desktop")
        self.assertEqual(provider["BusName"], "org.tunaos.lifafa")
        self.assertEqual(provider["ObjectPath"], "/org/tunaos/lifafa/SearchProvider")
        code = (self.src / "desktop" / "shell_search.rs").read_text()
        registered = re.search(r'OBJECT_PATH: &str = "([^"]+)";', code).group(1)
        self.assertEqual(registered, provider["ObjectPath"], "the Shell calls the path the app registers")

    def test_the_desktop_file_and_app_id_are_the_suite_name(self):
        desktop = self.ini("org.tunaos.lifafa.desktop")
        self.assertEqual(desktop["StartupWMClass"], "org.tunaos.lifafa")
        self.assertEqual(desktop["Icon"], "org.tunaos.lifafa")
        self.assertIn('"org.tunaos.lifafa"', (self.src / "main.rs").read_text())

    def test_calendar_desktop_file_uses_the_suite_name(self):
        desktop = self.ini("org.tunaos.lifafa.Calendar.desktop")
        self.assertEqual(desktop["Name"], "Lifafa")
        self.assertEqual(desktop["Icon"], "org.tunaos.lifafa")

    def test_rebrand_sweep_rejects_an_upstream_calendar_name(self):
        path = self.data / "org.tunaos.lifafa.Calendar.desktop"
        original = path.read_text()
        path.write_text(original.replace("Name=Lifafa\n", "Name=Hylki\n", 1))
        try:
            result = subprocess.run(
                ["bash", str(ROOT / "lifafa" / "fork" / "rebrand.sh"), str(path.parents[1])],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("Name=Hylki", result.stderr)
        finally:
            path.write_text(original)

    def test_nothing_installed_keeps_the_old_name(self):
        for path in self.data.rglob("*"):
            self.assertNotIn("co.hyprlab.Hylki", path.name, path)

    def test_metainfo_matches_suite_provides_licence_branding_and_developer(self):
        desktop = configparser.ConfigParser(interpolation=None, strict=False)
        desktop.read_string((self.data / "org.tunaos.lifafa.desktop").read_text())
        desktop_types = {
            m for m in desktop["Desktop Entry"].get("MimeType", "").split(";") if m
        }
        self.assertTrue(desktop_types)

        root = ET.fromstring((self.data / "org.tunaos.lifafa.metainfo.xml").read_text())
        self.assertEqual(root.findtext("id"), "org.tunaos.lifafa")
        launchable = root.find("launchable")
        self.assertIsNotNone(launchable)
        self.assertEqual(launchable.get("type"), "desktop-id")
        self.assertEqual(launchable.text, "org.tunaos.lifafa.desktop")
        self.assertEqual(root.findtext("project_license"), "AGPL-3.0-or-later")
        self.assertEqual(root.findtext("metadata_license"), "CC0-1.0")
        provided = {node.text for node in root.findall("provides/mediatype")}
        self.assertEqual(provided, desktop_types)
        schemes = {
            c.get("scheme_preference")
            for c in root.findall("branding/color[@type='primary']")
        }
        self.assertLessEqual({"light", "dark"}, schemes)
        oars = root.find("content_rating")
        self.assertIsNotNone(oars)
        self.assertEqual(oars.get("type"), "oars-1.1")
        self.assertIsNone(root.find("developer_name"))
        dev = root.find("developer")
        self.assertIsNotNone(dev)
        self.assertEqual(dev.get("id"), "org.tunaos")
        self.assertEqual((dev.findtext("name") or "").strip(), "TunaOS")


class LifafaBuildDependenciesTest(unittest.TestCase):
    """Sequoia's OpenSSL bindings are generated with libclang while Lifafa
    builds (#3387), so every dnf job that compiles it must install it."""

    def test_every_fedora_job_that_builds_lifafa_installs_clang_devel(self):
        builders, missing = [], []
        for path in sorted((ROOT / ".github" / "workflows").glob("*.yml")):
            jobs = yaml.safe_load(path.read_text(encoding="utf-8")).get("jobs") or {}
            for job_id, job in jobs.items():
                steps = job.get("steps") or []
                script = "\n".join(step.get("run", "") for step in steps)
                builds = any(
                    step.get("working-directory") == "lifafa"
                    and re.search(r"\bcargo (build|check|clippy|test|run)\b", step.get("run", ""))
                    for step in steps
                )
                if not builds or "dnf install" not in script:
                    continue
                name = f"{path.name}: {job_id}"
                builders.append(name)
                if not re.search(r"(?<![\w-])clang-devel(?![\w-])", script):
                    missing.append(name)
        self.assertGreaterEqual(len(builders), 2, builders)
        self.assertEqual(missing, [])
