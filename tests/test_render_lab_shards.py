"""render-parity.yml's speed-up (#3121): the labs run in two shards per app,
and compare.py and pixel_diff.py score fixtures in a process pool. Neither may
change what is judged: the shards partition the fixtures, `report` fails on a
fixture no shard captured, and a parallel run writes what a one-worker run does.
"""

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parent.parent
LAB = REPO_ROOT / "tools" / "render-lab"
sys.path.insert(0, str(LAB))

APPS = ("letters", "tables", "decks")


def tool(name, *args, jobs=None):
    env = dict(os.environ)
    env.pop("GITHUB_ACTIONS", None)
    if jobs is not None:
        env["RENDER_LAB_JOBS"] = str(jobs)
    return subprocess.run([sys.executable, str(LAB / name), *map(str, args)],
                          capture_output=True, text=True, env=env, timeout=300)


# ── shards ────────────────────────────────────────────────────────────────
def full_fixtures():
    """Every baselined fixture, as fixtures.py lists them: without the edit
    journeys, which edit_journeys.py adds."""
    import edit_journeys

    keys = json.loads((LAB / "baseline.json").read_text())
    return [{"app": app, "feature": feature, "file": f"{app}/{feature}", "expect": "", "needs": None}
            for app, feature in (k.split("/") for k in sorted(keys))
            if feature not in edit_journeys.FEATURES]


def test_the_shards_partition_the_fixtures_and_the_edit_journeys(tmp_path):
    import edit_journeys
    import shards

    full = full_fixtures()
    seen = []
    per_shard = []
    for index in (1, 2):
        mine = shards.fixture_shard(full, index, 2)
        assert mine == shards.fixture_shard(full, index, 2)
        d = tmp_path / str(index)
        d.mkdir()
        (d / "manifest.json").write_text(json.dumps(mine))
        run = tool("edit_journeys.py", d, "--manifest-only", "--shard", f"{index}/2")
        assert run.returncode == 0, run.stderr
        listed = [f"{fx['app']}/{fx['feature']}" for fx in json.loads((d / "manifest.json").read_text())]
        per_shard.append(listed)
        seen += listed
    expected = [f"{fx['app']}/{fx['feature']}" for fx in full]
    expected += [f"{app}/{feature}" for app, feature, *_ in edit_journeys.JOURNEYS]
    assert sorted(seen) == sorted(expected)
    for app in APPS:
        sizes = [sum(k.startswith(app + "/") for k in part) for part in per_shard]
        assert abs(sizes[0] - sizes[1]) <= 1, f"{app}: {sizes}"


def test_an_app_splits_the_same_whatever_else_is_listed():
    import shards

    full = full_fixtures()
    for app in APPS:
        alone = shards.fixture_shard([fx for fx in full if fx["app"] == app], 2, 2)
        assert alone == [fx for fx in shards.fixture_shard(full, 2, 2) if fx["app"] == app]


def test_run_sh_passes_the_shard_to_the_fixtures_and_the_journeys():
    script = (LAB / "run.sh").read_text()
    for line in ('python3 "$LAB/fixtures.py"', 'python3 "$LAB/edit_journeys.py"'):
        call = next(row for row in script.splitlines() if row.strip().startswith(line))
        assert '${RENDER_LAB_SHARD:+--shard "$RENDER_LAB_SHARD"}' in call, call


def test_parity_shards_each_lab_and_the_report_downloads_every_shard():
    yaml = pytest.importorskip("yaml")
    jobs = yaml.safe_load((REPO_ROOT / ".github/workflows/render-parity.yml").read_text())["jobs"]
    lab = jobs["lab"]
    assert lab["strategy"]["matrix"]["shard"] == [1, 2]
    steps = {s.get("name"): s for s in lab["steps"]}
    assert steps["Run render lab"]["env"]["RENDER_LAB_SHARD"] == "${{ matrix.shard }}/2"
    assert steps["Upload captures"]["with"]["name"] == "render-lab-${{ matrix.app }}-${{ matrix.shard }}"
    assert steps["Save cargo cache"]["if"].startswith("matrix.shard == 1 && ")

    report = jobs["report"]
    assert report["name"] == "Tiers A+B vs LibreOffice"
    downloads = [s for s in report["steps"] if "download-artifact" in str(s.get("uses"))]
    assert all("pattern" not in s["with"] for s in downloads)
    assert sorted((s["with"]["name"], s["with"]["path"], s["if"]) for s in downloads) == sorted(
        (f"render-lab-{app}-{i}", f"render-lab-out/{app}", f"steps.inscope.outputs.{app} == 'true'")
        for app in APPS for i in (1, 2))
    compare = next(s["run"] for s in report["steps"] if s.get("id") == "compare")
    assert "--require-captures" in compare
    assert "--shard" not in compare, "the report judges the whole manifest"


# ── compare.py and pixel_diff.py ──────────────────────────────────────────
FIXTURES = [("letters", "a"), ("letters", "b"), ("letters", "c"), ("decks", "a"), ("decks", "b"),
            ("tables", "a"), ("tables", "blank")]


def make_run(root):
    """Captures for a few fixtures, unlike enough that order shows."""
    Image = pytest.importorskip("PIL.Image")
    ImageDraw = pytest.importorskip("PIL.ImageDraw")
    pytest.importorskip("numpy")
    fixtures, out = root / "fixtures", root / "out"
    fixtures.mkdir(parents=True)
    (fixtures / "manifest.json").write_text(json.dumps(
        [{"app": a, "feature": f, "file": f"{a}/{f}", "expect": f, "needs": None} for a, f in FIXTURES]))
    for n, (app, feature) in enumerate(FIXTURES):
        d = out / app / feature
        d.mkdir(parents=True)
        for stem, shift in (("lo-1", 0), ("A-1", n), ("B-1", 2 * n)):
            image = Image.new("RGB", (200, 150), "white")
            if feature != "blank" or stem == "lo-1":
                ImageDraw.Draw(image).rectangle((20 + shift, 30, 120 + shift, 90), outline="black", width=3)
            image.save(d / f"{stem}.png")
    return fixtures, out


def written(out, *patterns):
    return {str(p.relative_to(out)): p.read_bytes() for pattern in patterns for p in out.glob(pattern)}


def test_a_parallel_compare_writes_what_a_one_worker_compare_does(tmp_path):
    results = []
    for jobs in (1, 4):
        fixtures, out = make_run(tmp_path / str(jobs))
        baseline = tmp_path / "baseline.json"
        baseline.write_text(json.dumps({"letters/a": {"A": "green"}}))
        run = tool("compare.py", fixtures, out, "--baseline", baseline, jobs=jobs)
        assert "Traceback" not in run.stderr
        files = written(out, "*.json", "report.html", "summary.md", "*.txt", "*/*/diff-*.png")
        seconds = json.loads(files.pop("seconds.json"))
        assert sorted(seconds) == sorted(f"{a}/{f}" for a, f in FIXTURES), "no worker's seconds lost"
        results.append((run.returncode, run.stdout, run.stderr, files))
    assert results[0] == results[1]
    printed = [line.split()[0] for line in results[0][1].splitlines() if line.split()[0].count("/") == 1]
    assert printed == [f"{a}/{f}" for a, f in FIXTURES]


def test_a_parallel_pixel_diff_writes_what_a_one_worker_one_does(tmp_path):
    results = []
    for jobs in (1, 4):
        _, out = make_run(tmp_path / str(jobs))
        run = tool("pixel_diff.py", out, "--overlay", "--scoreboard", out / "board.md", jobs=jobs)
        assert run.returncode == 0, run.stderr
        results.append((run.stdout, run.stderr, written(out, "*.json", "*.md", "*/*/pixel-*.png")))
    assert results[0] == results[1]
    assert results[0][2]


def test_report_fails_on_a_fixture_no_shard_captured_even_without_a_baseline(tmp_path):
    fixtures, out = make_run(tmp_path)
    for png in (out / "letters" / "b").glob("[AB]-*.png"):
        png.unlink()
    baseline = tmp_path / "baseline.json"
    baseline.write_text("{}")
    args = ("compare.py", fixtures, out, "--baseline", baseline)
    assert tool(*args).returncode == 0
    run = tool(*args, "--require-captures")
    assert run.returncode == 1
    assert "no shard captured: letters/b" in run.stderr
    assert (out / "summary.json").exists(), "the report is still written"
    assert tool(*args, "--app", "decks", "--require-captures").returncode == 0, "out of scope"


def test_the_pool_runs_in_other_processes_and_keeps_order():
    import parallel

    assert list(parallel.ordered_map(abs, [-3, 1, -2], jobs=3)) == [3, 1, 2]
    pids = list(parallel.ordered_map(_pid, [None] * 3, jobs=2))
    assert os.getpid() not in pids
    assert set(parallel.ordered_map(_threads, [None] * 3, jobs=2)) == {"1"}


def _pid(_):
    return os.getpid()


def _threads(_):
    return os.environ.get("OMP_THREAD_LIMIT")
