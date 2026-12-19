"""Unit tests for scripts/release_gate.py — the release contract validator.

check_app validates the five release assets (manifest, desktop, schema,
metainfo, icon) for each of the three Flatpaks against a fixed contract.
Tests build a minimal fake flatpak/ tree in a temp dir and assert the
contract checks fire — no real Flatpak build needed.
"""

import configparser
import json
import os
import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

import pytest

sys.path.insert(0, os.path.join(os.path.dirname(__file__), '..', 'scripts'))

import release_gate as rg  # noqa: E402


def _make_app_dir(root, app, cargo=True):
    """Create a valid flatpak/ asset set for one app under root."""
    app_id = f"org.tunaos.{app}"
    d = root / "flatpak"
    d.mkdir(parents=True, exist_ok=True)
    icons = d / "icons"
    icons.mkdir(exist_ok=True)

    manifest = {
        "app-id": app_id,
        "runtime": "org.gnome.Platform",
        "runtime-version": "50",
        "sdk": "org.gnome.Sdk",
        "command": app,
        "modules": [
            {"name": app, "buildsystem": "simple", "sources": [
                {"type": "dir", "path": ".."},
            ], "build-commands": [
                f"install -Dm644 flatpak/icons/{app_id}-symbolic.svg "
                f"/app/share/icons/hicolor/symbolic/apps/{app_id}-symbolic.svg",
            ]},
        ],
    }
    if cargo:
        manifest["modules"].append({
            "name": f"{app}-rs", "buildsystem": "simple",
            "build-commands": ["cargo build --locked"],
            "sources": [],
        })
    (d / f"{app_id}.json").write_text(json.dumps(manifest))

    desktop = f"[Desktop Entry]\nExec={app} %U\nIcon={app_id}\nMimeType=text/plain;\n"
    (d / f"{app_id}.desktop").write_text(desktop)

    schema = ('<schemalist><schema id="%s" path="/org/tunaos/%s/">'
              '<key name="recent-files" type="b"><default>true</default></key>'
              '</schema></schemalist>') % (app_id, app)
    (d / f"{app_id}.gschema.xml").write_text(schema)

    metainfo = ('<component type="desktop-application"><id>%s</id>'
                '<launchable type="desktop-id">%s.desktop</launchable>'
                '<provides><mediatype>text/plain</mediatype></provides>'
                '<screenshots><screenshot type="default"></screenshot></screenshots>'
                '<releases><release version="1.0" date="2026-08-01"/></releases>'
                '</component>') % (app_id, app)
    (d / f"{app_id}.metainfo.xml").write_text(metainfo)

    (icons / f"{app_id}.svg").write_text("<svg></svg>")
    (icons / f"{app_id}-symbolic.svg").write_text("<svg></svg>")
    return d


def _install(monkeypatch, tmp_path):
    """Point ROOT at tmp_path and return the flatpak dir."""
    monkeypatch.setattr(rg, "ROOT", tmp_path)
    return tmp_path / "flatpak"


def test_check_app_valid(tmp_path, monkeypatch):
    _install(monkeypatch, tmp_path)
    _make_app_dir(tmp_path, "letters")
    assets = rg.check_app("letters")
    assert len(assets) == 6


def test_check_app_missing_asset(tmp_path, monkeypatch):
    _install(monkeypatch, tmp_path)
    _make_app_dir(tmp_path, "letters")
    (tmp_path / "flatpak" / "icons" / "org.tunaos.letters.svg").unlink()
    with pytest.raises(AssertionError, match="missing release asset"):
        rg.check_app("letters")


def test_check_app_manifest_key_missing(tmp_path, monkeypatch):
    _install(monkeypatch, tmp_path)
    _make_app_dir(tmp_path, "letters")
    manifest_path = tmp_path / "flatpak" / "org.tunaos.letters.json"
    manifest = json.loads(manifest_path.read_text())
    del manifest["sdk"]
    manifest_path.write_text(json.dumps(manifest))
    with pytest.raises(AssertionError, match="manifest lacks sdk"):
        rg.check_app("letters")


def test_check_app_command_mismatch(tmp_path, monkeypatch):
    _install(monkeypatch, tmp_path)
    _make_app_dir(tmp_path, "letters")
    manifest_path = tmp_path / "flatpak" / "org.tunaos.letters.json"
    manifest = json.loads(manifest_path.read_text())
    manifest["command"] = "other"
    manifest_path.write_text(json.dumps(manifest))
    with pytest.raises(AssertionError, match="app-id/command mismatch"):
        rg.check_app("letters")


def test_check_app_cargo_without_locked(tmp_path, monkeypatch):
    _install(monkeypatch, tmp_path)
    _make_app_dir(tmp_path, "letters", cargo=False)
    manifest_path = tmp_path / "flatpak" / "org.tunaos.letters.json"
    manifest = json.loads(manifest_path.read_text())
    manifest["modules"].append({
        "name": "rust", "buildsystem": "simple",
        "build-commands": ["cargo build"],  # NOT --locked
        "sources": [],
    })
    manifest_path.write_text(json.dumps(manifest))
    with pytest.raises(AssertionError, match="--locked"):
        rg.check_app("letters")


def test_check_app_desktop_exec_mismatch(tmp_path, monkeypatch):
    _install(monkeypatch, tmp_path)
    _make_app_dir(tmp_path, "letters")
    desktop_path = tmp_path / "flatpak" / "org.tunaos.letters.desktop"
    desktop_path.write_text("[Desktop Entry]\nExec=wrong\nIcon=org.tunaos.letters\nMimeType=text/plain;\n")
    with pytest.raises(AssertionError, match="Exec/Icon mismatch"):
        rg.check_app("letters")


def test_check_app_desktop_exec_takes_no_files(tmp_path, monkeypatch):
    # An entry that claims document types must take the files it is opened
    # with: without a field code GLib launches it with none, so opening a
    # document from the file manager showed an empty window.
    _install(monkeypatch, tmp_path)
    _make_app_dir(tmp_path, "letters")
    desktop_path = tmp_path / "flatpak" / "org.tunaos.letters.desktop"
    desktop_path.write_text("[Desktop Entry]\nExec=letters\nIcon=org.tunaos.letters\nMimeType=text/plain;\n")
    with pytest.raises(AssertionError, match="%U"):
        rg.check_app("letters")


def test_the_shipped_desktop_entries_take_the_files_they_open():
    for app in ("letters", "tables", "decks"):
        path = Path(__file__).resolve().parent.parent / "flatpak" / f"org.tunaos.{app}.desktop"
        exec_line = next(line for line in path.read_text().splitlines() if line.startswith("Exec="))
        assert exec_line == f"Exec={app} %U", f"{path.name}: {exec_line}"


def test_check_app_desktop_no_mime(tmp_path, monkeypatch):
    _install(monkeypatch, tmp_path)
    _make_app_dir(tmp_path, "letters")
    desktop_path = tmp_path / "flatpak" / "org.tunaos.letters.desktop"
    desktop_path.write_text("[Desktop Entry]\nExec=letters %U\nIcon=org.tunaos.letters\n")
    with pytest.raises(AssertionError, match="MIME"):
        rg.check_app("letters")


def test_check_app_schema_id_mismatch(tmp_path, monkeypatch):
    _install(monkeypatch, tmp_path)
    _make_app_dir(tmp_path, "letters")
    schema_path = tmp_path / "flatpak" / "org.tunaos.letters.gschema.xml"
    schema_path.write_text('<schemalist><schema id="org.tunaos.wrong"></schema></schemalist>')
    with pytest.raises(AssertionError, match="schema id mismatch"):
        rg.check_app("letters")


def test_check_app_metainfo_no_launchable(tmp_path, monkeypatch):
    _install(monkeypatch, tmp_path)
    _make_app_dir(tmp_path, "letters")
    meta_path = tmp_path / "flatpak" / "org.tunaos.letters.metainfo.xml"
    meta_path.write_text('<component type="desktop-application"><id>org.tunaos.letters</id></component>')
    with pytest.raises(AssertionError, match="launchable"):
        rg.check_app("letters")


def test_check_app_metainfo_no_release(tmp_path, monkeypatch):
    _install(monkeypatch, tmp_path)
    _make_app_dir(tmp_path, "letters")
    meta_path = tmp_path / "flatpak" / "org.tunaos.letters.metainfo.xml"
    meta_path.write_text(
        '<component type="desktop-application"><id>org.tunaos.letters</id>'
        '<launchable type="desktop-id">org.tunaos.letters.desktop</launchable>'
        '<screenshots><screenshot type="default"></screenshot></screenshots>'
        '</component>')
    with pytest.raises(AssertionError, match="screenshot or release"):
        rg.check_app("letters")


def test_module_size_ceiling_exceeded(tmp_path, monkeypatch):
    _install(monkeypatch, tmp_path)
    for app in rg.APPS:
        _make_app_dir(tmp_path, app)
    (tmp_path / "po").mkdir(exist_ok=True)
    (tmp_path / "po" / "POTFILES").write_text("")
    (tmp_path / "po" / "gtk-office-suite.pot").write_text("")
    (tmp_path / "Cargo.lock").write_text("")

    letters_win = tmp_path / "letters" / "src" / "window.rs"
    letters_win.parent.mkdir(parents=True, exist_ok=True)
    letters_win.write_text("\n" * 1900)

    with pytest.raises(AssertionError, match="exceeds maximum line ceiling"):
        rg.main()



# ── The gate's trigger must cover the files it polices ──────────────────
#
# This is the third instance of one defect: a hand-written path filter in
# YAML that omits the code it exists to check. The oracle's filter left out
# suite-common-core (tests/test_oracle_triggers.py); the journey selector
# could pick too few apps (tests/test_journey_selection.py); and this gate
# enforces per-module line ceilings while `release-gate.yml` triggers on
# flatpak/, flathub/, po/, Cargo.lock and itself — none of which are the
# files whose lines it counts.
#
# That is not hypothetical. `tables/src/window.rs` crossed its 2300-line
# ceiling at 5c7f436 and sat over it on main until #594 brought it back to
# 2226, because no pull request that touched it ever ran the gate. Fixing
# the count without fixing the trigger leaves the next breach just as
# silent, so the required list is derived from the ceilings themselves
# rather than copied alongside them.

WORKFLOW = Path(__file__).resolve().parent.parent / ".github" / "workflows" / "release-gate.yml"
# `module_ceilings` is a local in main(), so it is read from the source
# rather than imported. Strict on purpose: a parse that found nothing would
# make every assertion below hold vacuously, which is the failure this
# whole area keeps producing.
CEILING_ENTRY = re.compile(r'^\s*"([^"]+)":\s*(\d+),', re.M)
PATTERN_LINE = re.compile(r"^\s*-\s*'([^']+)'\s*$", re.M)


def ceiling_paths():
    """The repository paths whose line counts the gate enforces."""
    source = Path(rg.__file__).read_text()
    block = source.split("module_ceilings = {", 1)
    assert len(block) == 2, "release_gate.py no longer declares module_ceilings"
    body = block[1].split("}", 1)[0]
    found = CEILING_ENTRY.findall(body)
    assert found, "module_ceilings parsed as empty, so this test would check nothing"
    return {path for path, _limit in found}


def trigger_paths():
    """The `paths:` filter under the workflow's pull_request trigger."""
    text = WORKFLOW.read_text()
    head, _, _rest = text.partition("\n  push:")
    assert "pull_request:" in head, f"{WORKFLOW} has no pull_request trigger to read"
    found = PATTERN_LINE.findall(head)
    assert found, f"{WORKFLOW}'s pull_request trigger declares no paths"
    return found


def _covered(path: str, patterns: list) -> bool:
    """Whether any filter pattern would select this path.

    Only the glob forms the filter actually uses are honoured — an exact
    name, or a `dir/**` prefix. Matching more loosely here would let a
    pattern appear to cover a file it does not.
    """
    for pattern in patterns:
        if pattern == path:
            return True
        if pattern.endswith("/**") and path.startswith(pattern[:-2]):
            return True
    return False


def test_every_ceiling_file_triggers_the_gate():
    patterns = trigger_paths()
    missing = sorted(path for path in ceiling_paths() if not _covered(path, patterns))
    assert not missing, (
        "release-gate.yml does not run when these files change, yet the gate "
        f"enforces a line ceiling on each: {', '.join(missing)}. A ceiling "
        "nothing triggers on is how tables/src/window.rs sat 43 lines over "
        "its limit on main without anything noticing."
    )


def test_the_filter_is_actually_read():
    """A parser that silently found nothing would pass the test above."""
    patterns = trigger_paths()
    assert len(patterns) > 3, patterns
    assert any(p.startswith("flatpak") for p in patterns), patterns


def test_the_ceilings_are_actually_read():
    paths = ceiling_paths()
    assert "tables/src/window.rs" in paths, paths
    assert len(paths) >= 4, paths


def release_inputs():
    """RELEASE_INPUTS of the contract job's scope step: the git pathspecs whose
    change starts the release builds on a pull request."""
    import yaml
    steps = yaml.safe_load(WORKFLOW.read_text())["jobs"]["contract"]["steps"]
    scope = next(step for step in steps if step.get("id") == "scope")
    found = scope["env"]["RELEASE_INPUTS"].split()
    assert found, "RELEASE_INPUTS parsed as empty, so this test would check nothing"
    return found


def test_the_release_builds_run_for_every_trigger_but_the_ceilings():
    """A ceiling-only change runs the contract and nothing else; any other
    path the workflow triggers on is a release input and runs the builds.
    Two lists in one file drift, so they are held to each other here."""
    triggers = {pattern.removesuffix("/**") for pattern in trigger_paths()}
    assert set(release_inputs()) == triggers - ceiling_paths(), (
        "release-gate.yml's RELEASE_INPUTS must be its pull_request paths "
        "without the module-ceiling files"
    )


def test_the_release_builds_wait_for_the_scope():
    import yaml
    jobs = yaml.safe_load(WORKFLOW.read_text())["jobs"]
    for name in ("reproducible-build", "source-archive", "aarch64-tests"):
        assert jobs[name]["needs"] == "contract", name
        assert "needs.contract.outputs.release == 'true'" in jobs[name]["if"], name
    assert jobs["contract"]["outputs"]["release"] == "${{ steps.scope.outputs.release }}"


def test_the_built_flatpaks_grant_what_flathub_grants():
    # CI, the Tier C VM and the TunaOS repository ship flatpak/*.json; the
    # sandbox they test must be the one Flathub users get. flatpak/ granted
    # --filesystem=host:ro where Flathub grants xdg-documents read-write,
    # and with host:ro a document opened from the file manager reached the
    # app as a read-only path that no Save could write (#1209).
    root = Path(__file__).resolve().parent.parent
    for app in ("letters", "tables", "decks"):
        built = json.loads((root / "flatpak" / f"org.tunaos.{app}.json").read_text())["finish-args"]
        flathub = json.loads((root / "flathub" / f"org.tunaos.{app}.json").read_text())["finish-args"]
        assert sorted(built) == sorted(flathub), f"{app}: {sorted(set(built) ^ set(flathub))}"


def test_no_flatpak_grants_the_whole_session_runtime_dir():
    # /run/user/<uid> holds the session bus socket and every other session
    # service's socket. Letters granted all of it to reach one subtree, the
    # GVfs FUSE mounts at /run/user/<uid>/gvfs, from an app that opens
    # untrusted documents (#1996). Grant the subtree, never the directory.
    root = Path(__file__).resolve().parent.parent
    broad = {"--filesystem=/run/user", "--filesystem=xdg-run", "--filesystem=host", "--filesystem=host-os"}
    for manifest in sorted((root / "flatpak").glob("org.tunaos.*.json")) + sorted((root / "flathub").glob("org.tunaos.*.json")):
        args = json.loads(manifest.read_text())["finish-args"]
        too_broad = [a for a in args if a.split(":")[0].rstrip("/") in broad or a.startswith("--filesystem=/run/user/")]
        assert not too_broad, f"{manifest.relative_to(root)}: {too_broad}"


def test_check_app_metainfo_provides_must_match_desktop(tmp_path, monkeypatch):
    _install(monkeypatch, tmp_path)
    _make_app_dir(tmp_path, "letters")
    meta_path = tmp_path / "flatpak" / "org.tunaos.letters.metainfo.xml"
    meta_path.write_text(meta_path.read_text().replace(
        "<mediatype>text/plain</mediatype>", "<mediatype>text/html</mediatype>"))
    with pytest.raises(AssertionError, match="provides"):
        rg.check_app("letters")


def test_check_app_requires_the_symbolic_icon(tmp_path, monkeypatch):
    _install(monkeypatch, tmp_path)
    _make_app_dir(tmp_path, "letters")
    (tmp_path / "flatpak" / "icons" / "org.tunaos.letters-symbolic.svg").unlink()
    with pytest.raises(AssertionError, match="symbolic"):
        rg.check_app("letters")


def test_check_app_requires_the_symbolic_icon_installed(tmp_path, monkeypatch):
    _install(monkeypatch, tmp_path)
    _make_app_dir(tmp_path, "letters")
    manifest = tmp_path / "flatpak" / "org.tunaos.letters.json"
    data = json.loads(manifest.read_text())
    data["modules"][0]["build-commands"] = []
    manifest.write_text(json.dumps(data))
    with pytest.raises(AssertionError, match="symbolic icon"):
        rg.check_app("letters")


def test_every_app_has_its_icon_and_a_symbolic_one_in_flatpak_icons():
    """All five apps keep their suite-template icon and its symbolic
    variant in `flatpak/icons/`, so docs, Bazaar and the dock draw from
    one set (#2849)."""
    icons = Path(__file__).resolve().parents[1] / "flatpak" / "icons"
    for app in ("letters", "tables", "decks", "lifafa", "mandelbrot"):
        for name in (f"org.tunaos.{app}.svg", f"org.tunaos.{app}-symbolic.svg"):
            assert (icons / name).is_file(), f"flatpak/icons/{name} is missing"


def test_lifafa_and_mandelbrot_icons_have_one_source_of_truth():
    """Lifafa's and Mandelbrot's icons sit in `flatpak/icons/` beside the
    trio's, and again where each app's own build installs them from:
    `lifafa/fork/icons/` (rebrand.sh) and Mandelbrot's `data/icons/` and
    resource bundle. The app's copy is the source; every other copy must
    stay identical to it (#2849)."""
    repo = Path(__file__).resolve().parents[1]
    copies = {
        "lifafa/fork/icons/org.tunaos.lifafa.svg": ["flatpak/icons/org.tunaos.lifafa.svg"],
        "lifafa/fork/icons/org.tunaos.lifafa-symbolic.svg": ["flatpak/icons/org.tunaos.lifafa-symbolic.svg"],
        "mandelbrot/data/icons/org.tunaos.mandelbrot.svg": [
            "flatpak/icons/org.tunaos.mandelbrot.svg",
            "mandelbrot/data/resources/icons/scalable/apps/org.tunaos.mandelbrot.svg",
        ],
        "mandelbrot/data/icons/org.tunaos.mandelbrot-symbolic.svg": ["flatpak/icons/org.tunaos.mandelbrot-symbolic.svg"],
    }
    for source, others in copies.items():
        for other in others:
            assert (repo / other).read_bytes() == (repo / source).read_bytes(), (
                f"{other} differs from {source}; copy {source} over it")


def test_office_and_mandelbrot_metainfo_align_provides_licence_and_branding():
    """Letters, Tables, Decks and Mandelbrot share canonical SPDX licence
    spelling, desktop-matched <provides> mediatypes, light/dark <branding>,
    OARS content rating and AppStream 1.0 <developer id="org.tunaos"> (#2842)."""
    repo = Path(__file__).resolve().parents[1]
    apps = [
        (
            "flatpak/org.tunaos.letters.desktop",
            "flatpak/org.tunaos.letters.metainfo.xml",
        ),
        (
            "flatpak/org.tunaos.tables.desktop",
            "flatpak/org.tunaos.tables.metainfo.xml",
        ),
        (
            "flatpak/org.tunaos.decks.desktop",
            "flatpak/org.tunaos.decks.metainfo.xml",
        ),
        (
            "mandelbrot/data/org.tunaos.mandelbrot.desktop.in.in",
            "mandelbrot/data/org.tunaos.mandelbrot.metainfo.xml.in.in",
        ),
    ]
    for desktop_rel, meta_rel in apps:
        desktop = configparser.ConfigParser(interpolation=None, strict=False)
        desktop.read_string((repo / desktop_rel).read_text())
        desktop_types = {
            m for m in desktop["Desktop Entry"].get("MimeType", "").split(";") if m
        }
        assert desktop_types, f"{desktop_rel} has no MimeType"

        root = ET.fromstring((repo / meta_rel).read_text())
        assert root.findtext("project_license") == "GPL-3.0-or-later", meta_rel
        assert root.findtext("metadata_license") == "CC0-1.0", meta_rel
        provided = {node.text for node in root.findall("provides/mediatype")}
        assert provided == desktop_types, f"{meta_rel}: provides {provided} != {desktop_types}"
        schemes = {
            c.get("scheme_preference")
            for c in root.findall("branding/color[@type='primary']")
        }
        assert {"light", "dark"} <= schemes, f"{meta_rel}: missing light/dark branding"
        oars = root.find("content_rating")
        assert oars is not None and oars.get("type") == "oars-1.1", meta_rel
        assert root.find("developer_name") is None, f"{meta_rel}: deprecated <developer_name>"
        dev = root.find("developer")
        assert dev is not None and dev.get("id") == "org.tunaos", meta_rel
        assert (dev.findtext("name") or "").strip() == "TunaOS", (
            f"{meta_rel}: developer name must be TunaOS (#2842)")
        # Mandelbrot credits Fractal in its description instead of pointing
        # users at Fractal's donation, translation and contact pages (#2842).
        for kind in ("donation", "translate", "contact"):
            for url in root.findall(f"url[@type='{kind}']"):
                assert "gnome.org" not in (url.text or ""), (
                    f"{meta_rel}: {kind} URL points at upstream: {url.text}")
