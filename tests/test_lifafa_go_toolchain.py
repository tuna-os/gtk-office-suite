"""Lifafa's Flatpak builds the Proton helper with a pinned Go toolchain (#3027).

Flathub's golang SDK extension decides its own Go version, and the build runs
with GOTOOLCHAIN=local and no network. So a Go security fix, or an SDK release
whose go.mod asks for a newer Go, waits for Flathub. The hylki-proton module
brings its own toolchain instead. No pull request check builds that module
(only lifafa-flatpak.yml does), so this reads the manifest.
"""

import os
import re
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MANIFEST = os.path.join(ROOT, "lifafa", "co.hyprlab.Hylki.yml")
GO_MOD = os.path.join(ROOT, "lifafa", "native", "proton-unofficial-sdk", "go.mod")

# The release that fixed GO-2026-7049, -7051 and -7052 in net/http.
FLOOR = (1, 27, 5)
ARCHES = {"x86_64": "amd64", "aarch64": "arm64"}


def proton_module():
    with open(MANIFEST, encoding="utf-8") as f:
        text = f.read()
    # Comments may name what the module no longer uses.
    text = re.sub(r"^\s*#.*\n", "", text, flags=re.M)
    modules = re.split(r"^  - name: ", text, flags=re.M)
    (module,) = [m for m in modules if m.startswith("hylki-proton\n")]
    return module


def toolchains():
    """The module's Go archives, as {flatpak arch: (version, go arch, dest)}."""
    found = {}
    for source in re.split(r"^      - ", proton_module(), flags=re.M):
        archive = re.match(
            r"type: archive\n"
            r"        only-arches: \[(\w+)\]\n"
            r"        url: https://go\.dev/dl/go([\d.]+)\.linux-(\w+)\.tar\.gz\n"
            r"        sha256: [0-9a-f]{64}\n"
            r"        dest: (\S+)\n",
            source,
        )
        if archive:
            arch, version, goarch, dest = archive.groups()
            found[arch] = (tuple(map(int, version.split("."))), goarch, dest)
    return found


class ProtonHelperGoToolchain(unittest.TestCase):
    def test_each_architecture_unpacks_its_own_pinned_go(self):
        found = toolchains()
        self.assertEqual(set(found), set(ARCHES), "one checksummed go.dev archive per architecture")
        for arch, (_, goarch, dest) in found.items():
            with self.subTest(arch):
                self.assertEqual(goarch, ARCHES[arch])
                self.assertEqual(dest, "go-toolchain")
        self.assertEqual(len({version for version, _, _ in found.values()}), 1, "both on one Go release")

    def test_the_build_runs_the_pinned_go_not_the_extension_one(self):
        module = proton_module()
        self.assertIn("      prepend-path: /run/build/hylki-proton/go-toolchain/bin\n", module)
        self.assertNotIn("/usr/lib/sdk/golang", module)

    def test_the_pinned_go_is_new_enough(self):
        required = FLOOR
        # The submodule is not checked out in every lane; where it is, its
        # go.mod can raise the floor.
        if os.path.exists(GO_MOD):
            with open(GO_MOD, encoding="utf-8") as f:
                line = re.search(r"^go ([\d.]+)$", f.read(), re.M)
            required = max(required, tuple(map(int, line.group(1).split("."))))
        found = toolchains()
        self.assertTrue(found, "the module pins no Go toolchain")
        for arch, (version, _, _) in found.items():
            with self.subTest(arch):
                self.assertGreaterEqual(version, required)


if __name__ == "__main__":
    unittest.main()
