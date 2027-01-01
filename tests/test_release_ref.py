"""tools/release/release_ref.py decides which commit a workflow that was asked
to by name may release (#1690): a tag can name any commit, so a requested tag
must hold only main's code, plus release metadata for a suite release."""

import os
import subprocess
import sys

import pytest

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TOOL = os.path.join(REPO, "tools", "release", "release_ref.py")


def git(repo, *args):
    return subprocess.run(
        ["git", "-c", "user.name=t", "-c", "user.email=t@example.org",
         "-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false", *args],
        cwd=repo, check=True, capture_output=True, text=True,
    ).stdout.strip()


def commit(repo, path, text):
    target = repo / path
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(text)
    git(repo, "add", "-A")
    git(repo, "commit", "-q", "-m", path)
    return git(repo, "rev-parse", "HEAD")


@pytest.fixture
def repo(tmp_path):
    git(tmp_path, "init", "-q", "-b", "main")
    commit(tmp_path, "src/main.rs", "one")
    commit(tmp_path, "conformance/capabilities.json", "{}")
    return tmp_path


def run(repo, tag, *options, main="main"):
    return subprocess.run([sys.executable, TOOL, tag, "--main", main, *options],
                          cwd=repo, capture_output=True, text=True)


def release_commit(repo, tag="v1.2.3"):
    """As autorelease.yml makes it: metadata on top of main, tagged, unmerged."""
    git(repo, "checkout", "-q", "--detach")
    commit(repo, "conformance/capabilities.json", '{"a": 1}')
    sha = commit_amend(repo, "flatpak/org.tunaos.letters.metainfo.xml", "<x/>")
    git(repo, "tag", "-a", tag, "-m", tag)
    git(repo, "checkout", "-q", "main")
    return sha


def commit_amend(repo, path, text):
    (repo / path).parent.mkdir(parents=True, exist_ok=True)
    (repo / path).write_text(text)
    git(repo, "add", "-A")
    git(repo, "commit", "-q", "--amend", "-m", "release")
    return git(repo, "rev-parse", "HEAD")


def test_a_release_commit_on_main_is_accepted(repo):
    sha = release_commit(repo)
    commit(repo, "src/main.rs", "main moved on")
    result = run(repo, "v1.2.3")
    assert result.returncode == 0, result.stderr
    assert result.stdout == f"tag=v1.2.3\nsha={sha}\n"


def test_a_tag_on_main_is_accepted(repo):
    git(repo, "tag", "v1.2.3")
    result = run(repo, "v1.2.3")
    assert result.returncode == 0, result.stderr
    assert f"sha={git(repo, 'rev-parse', 'main')}\n" in result.stdout


def test_a_tag_on_unmerged_code_is_refused(repo):
    git(repo, "checkout", "-q", "-b", "evil")
    commit(repo, "src/main.rs", "evil")
    git(repo, "tag", "v1.2.3")
    result = run(repo, "v1.2.3")
    assert result.returncode == 1
    assert "src/main.rs" in result.stderr
    assert result.stdout == ""


def test_metadata_on_top_of_unmerged_code_is_refused(repo):
    git(repo, "checkout", "-q", "-b", "evil")
    commit(repo, "src/main.rs", "evil")
    commit(repo, "conformance/capabilities.json", '{"a": 1}')
    git(repo, "tag", "v1.2.3")
    result = run(repo, "v1.2.3")
    assert result.returncode == 1
    assert result.stdout == ""


def test_a_merge_that_brings_its_own_change_is_refused(repo):
    first = git(repo, "rev-parse", "main~1")
    tree_source = commit(repo, "src/main.rs", "two")
    git(repo, "checkout", "-q", "--detach")
    commit(repo, "src/main.rs", "evil")
    evil_tree = git(repo, "rev-parse", "HEAD^{tree}")
    merge = git(repo, "commit-tree", evil_tree, "-p", tree_source, "-p", first, "-m", "m")
    git(repo, "tag", "v1.2.3", merge)
    assert run(repo, "v1.2.3").returncode == 1


def test_an_unrelated_history_is_refused(repo):
    git(repo, "checkout", "-q", "--orphan", "other")
    commit(repo, "src/main.rs", "evil")
    git(repo, "tag", "v1.2.3")
    result = run(repo, "v1.2.3")
    assert result.returncode == 1
    assert result.stderr.startswith("::error::")


@pytest.mark.parametrize("tag", [
    "", "main", "refs/tags/v1.2.3", "v", "lifafa-v1.2.3", "v1.2.3\nsha=0", "v1.2.3 x", "v1.2.3\n",
    "--main", "v9.9.9",
])
def test_anything_but_an_existing_v_tag_is_refused(repo, tag):
    git(repo, "tag", "v1.2.3")
    git(repo, "branch", "v9.9.9")  # a branch is not a tag
    result = run(repo, tag)
    assert result.returncode != 0
    assert result.stdout == ""


@pytest.mark.parametrize("prefix", ["lifafa-v", "mandelbrot-v"])
def test_an_app_s_own_tag_is_accepted_on_main(repo, prefix):
    git(repo, "tag", f"{prefix}1.2.3-tuna1")
    result = run(repo, f"{prefix}1.2.3-tuna1", "--prefix", prefix)
    assert result.returncode == 0, result.stderr
    assert f"tag={prefix}1.2.3-tuna1\n" in result.stdout


def test_a_tag_of_another_prefix_is_refused(repo):
    git(repo, "tag", "v1.2.3")
    git(repo, "tag", "lifafa-v1.2.3")
    assert run(repo, "v1.2.3", "--prefix", "mandelbrot-v").returncode == 1
    assert run(repo, "lifafa-v1.2.3", "--prefix", "mandelbrot-v").returncode == 1


def test_only_a_suite_release_may_hold_an_unmerged_metadata_commit(repo):
    release_commit(repo, "mandelbrot-v1.2.3")
    result = run(repo, "mandelbrot-v1.2.3", "--prefix", "mandelbrot-v")
    assert result.returncode == 1
    assert "not on main" in result.stderr


def test_a_tag_that_moved_off_the_expected_commit_is_refused(repo):
    old = git(repo, "rev-parse", "main~1")
    git(repo, "tag", "v1.2.3")
    sha = git(repo, "rev-parse", "main")
    assert run(repo, "v1.2.3", "--expect", sha).returncode == 0
    # A request made by hand names no commit.
    assert run(repo, "v1.2.3", "--expect", "").returncode == 0
    result = run(repo, "v1.2.3", "--expect", old)
    assert result.returncode == 1
    assert old in result.stderr
    assert result.stdout == ""
