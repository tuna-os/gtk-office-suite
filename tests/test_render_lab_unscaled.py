"""lo_render.unscaled_copy prints a Tables reference at its cells' own size:
an xlsx sheet's print scale and fit to page, and an ods page layout's
scale-to, come out of the copy LibreOffice prints."""

import importlib.util
import subprocess

import pytest
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def _lo_render():
    spec = importlib.util.spec_from_file_location("lo_render", ROOT / "tools/render-lab/lo_render.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _package(path, parts):
    with zipfile.ZipFile(path, "w") as z:
        for name, text in parts.items():
            z.writestr(name, text)
    return str(path)


def _read(path, name):
    with zipfile.ZipFile(path) as z:
        return z.read(name).decode()


def test_an_xlsx_sheets_print_scale_and_fit_go(tmp_path):
    src = _package(tmp_path / "s.xlsx", {
        "xl/worksheets/sheet1.xml": '<worksheet><sheetPr><pageSetUpPr fitToPage="1"/></sheetPr>'
        '<pageSetup paperSize="9" scale="46" fitToHeight="0" orientation="landscape"/></worksheet>',
    })
    out = _lo_render().unscaled_copy(src, str(tmp_path))
    sheet = _read(out, "xl/worksheets/sheet1.xml")
    assert "scale=" not in sheet and "fitTo" not in sheet
    assert 'orientation="landscape"' in sheet, "the rest of the page setup stays"


def test_an_ods_page_layouts_scale_goes(tmp_path):
    src = _package(tmp_path / "s.ods", {
        "mimetype": "application/vnd.oasis.opendocument.spreadsheet",
        "styles.xml": '<style:page-layout style:name="pm1"><style:page-layout-properties '
        'style:print-orientation="portrait" style:scale-to="80%"/></style:page-layout>'
        '<style:page-layout style:name="pm2"><style:page-layout-properties style:scale-to-X="1" style:scale-to-Y="2"/></style:page-layout>',
    })
    out = _lo_render().unscaled_copy(src, str(tmp_path))
    styles = _read(out, "styles.xml")
    assert "scale-to" not in styles
    assert 'style:print-orientation="portrait"' in styles


def test_a_workbook_that_prints_at_its_own_size_is_used_as_is(tmp_path):
    src = _package(tmp_path / "s.ods", {"styles.xml": "<style:page-layout-properties style:print-orientation=\"portrait\"/>"})
    assert _lo_render().unscaled_copy(src, str(tmp_path)) == src


def test_only_the_screen_tiers_print_unscaled(tmp_path, monkeypatch):
    """The screen tiers' reference is printed unscaled; the export lab's
    (`--keep-print-scale`, run-export.sh) keeps the file's print settings,
    as a printout does."""
    lo = _lo_render()
    printed = []
    monkeypatch.setattr(lo, "unscaled_copy", lambda src, tmp: printed.append(src) or src)
    monkeypatch.setattr(lo.subprocess, "run", lambda *a, **k: None)
    monkeypatch.setattr(lo, "soffice", lambda: "soffice")
    src = _package(tmp_path / "scaled.xlsx", {"xl/worksheets/sheet1.xml": '<worksheet><pageSetup scale="46"/></worksheet>'})
    # LibreOffice is not run, so no PDF comes out: to_pdf says so.
    with pytest.raises(RuntimeError):
        lo.to_pdf(src, str(tmp_path), str(tmp_path / "profile"), "tables")
    assert printed == [src], "the screen tiers' reference is unscaled"
    printed.clear()
    with pytest.raises(RuntimeError):
        lo.to_pdf(src, str(tmp_path), str(tmp_path / "profile"), "tables", unscale=False)
    assert printed == [], "the export lab's printout keeps its print scale"
    assert "--keep-print-scale" in (ROOT / "tools/render-lab/run-export.sh").read_text()


def _run_main(tmp_path, monkeypatch, version_run):
    mod = _lo_render()
    (tmp_path / "manifest.json").write_text("[]")
    monkeypatch.setattr(mod, "soffice", lambda: "soffice")
    monkeypatch.setattr(mod.subprocess, "run", version_run)
    monkeypatch.setattr("sys.argv", ["lo_render.py", str(tmp_path), str(tmp_path / "out")])
    with pytest.raises(SystemExit) as exit_:
        mod.main()
    assert exit_.value.code == 0


def test_the_log_says_which_libreoffice_drew_the_references(tmp_path, monkeypatch, capsys):
    def run(cmd, **kwargs):
        assert cmd == ["soffice", "--version"]
        return mod_result(cmd, "LibreOffice 1.2.3.4 abc\n")

    _run_main(tmp_path, monkeypatch, run)
    assert capsys.readouterr().out.count("LibreOffice 1.2.3.4 abc") == 1


def test_an_unreadable_version_is_noted_and_the_render_goes_on(tmp_path, monkeypatch, capsys):
    def run(cmd, **kwargs):
        raise OSError("boom")

    _run_main(tmp_path, monkeypatch, run)
    assert "version unknown" in capsys.readouterr().out


def mod_result(cmd, stdout):
    return subprocess.CompletedProcess(cmd, 0, stdout=stdout, stderr="")


def test_each_fixtures_directory_names_the_libreoffice_that_drew_it(tmp_path, monkeypatch, capsys):
    lo = _lo_render()
    fixtures, out = tmp_path / "fixtures", tmp_path / "out"
    fixtures.mkdir()
    (fixtures / "manifest.json").write_text('[{"app": "decks", "feature": "f", "file": "f.pptx"}]')
    monkeypatch.setattr(lo, "soffice", lambda: "soffice")
    monkeypatch.setattr(lo.subprocess, "run", lambda *a, **k: subprocess.CompletedProcess(a, 0, "LibreOffice 1.2\n", ""))
    monkeypatch.setattr(lo, "to_pdf", lambda *a, **k: "f.pdf")
    monkeypatch.setattr(lo, "rasterize", lambda pdf, dest: 1)
    monkeypatch.setattr(lo.sys, "argv", ["lo_render.py", str(fixtures), str(out)])
    with pytest.raises(SystemExit) as done:
        lo.main()
    assert done.value.code == 0
    assert (out / "decks/f/lo-version.log").read_text() == "LibreOffice 1.2\n"
    assert "lo  LibreOffice 1.2" in capsys.readouterr().out, "the job log still names it"
