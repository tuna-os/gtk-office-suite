"""tools/release/check_unreleased_security_fixes.py fails when a merged
security fix has waited more than a week for a release.

A fix on the default branch that no published build carries protects nobody,
and nothing else says that a release is due. Each case here is a small git
repository made for the test, with commit dates set in the past."""

import os
import subprocess
import sys
import time

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TOOL = os.path.join(REPO, "tools", "release", "check_unreleased_security_fixes.py")


def git(repo, *args, days_ago=0):
    stamp = f"{int(time.time()) - days_ago * 86400} +0000"
    env = dict(
        os.environ,
        GIT_AUTHOR_NAME="test",
        GIT_AUTHOR_EMAIL="test@example.invalid",
        GIT_COMMITTER_NAME="test",
        GIT_COMMITTER_EMAIL="test@example.invalid",
        GIT_AUTHOR_DATE=stamp,
        GIT_COMMITTER_DATE=stamp,
        GIT_CONFIG_GLOBAL=os.devnull,
        GIT_CONFIG_SYSTEM=os.devnull,
    )
    subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True, env=env)


def commit(repo, subject, days_ago, path="app/file.txt"):
    target = repo / path
    target.parent.mkdir(parents=True, exist_ok=True)
    with open(target, "a", encoding="utf-8") as handle:
        handle.write(subject + "\n")
    git(repo, "add", "-A")
    git(repo, "commit", "-m", subject, days_ago=days_ago)


def released_repo(tmp_path, tag="v1.0.0"):
    """A repository with one commit and one release tag, both 30 days old."""
    repo = tmp_path / "repo"
    repo.mkdir()
    git(repo, "init", "-b", "main")
    commit(repo, "feat: first", 30)
    git(repo, "tag", tag)
    return repo


def check(repo, *args):
    return subprocess.run([sys.executable, TOOL, *args], cwd=repo, capture_output=True, text=True)


def test_nothing_after_the_release_passes(tmp_path):
    repo = released_repo(tmp_path)
    commit(repo, "feat: second", 20)
    result = check(repo)
    assert result.returncode == 0, result.stderr
    assert "no security fix is waiting" in result.stdout


def test_a_fresh_fix_passes_and_is_listed(tmp_path):
    repo = released_repo(tmp_path)
    commit(repo, "fix(security): refuse a path outside the document (#12)", 2)
    result = check(repo)
    assert result.returncode == 0, result.stderr
    assert "refuse a path outside the document" in result.stdout


def test_a_fix_that_waited_nine_days_fails(tmp_path):
    repo = released_repo(tmp_path)
    commit(repo, "fix(security): refuse a path outside the document (#12)", 9)
    commit(repo, "fix(security): a second one (#13)", 1)
    result = check(repo)
    assert result.returncode == 1
    assert "refuse a path outside the document" in result.stdout
    assert "a second one" in result.stdout
    assert "waited 9 days" in result.stderr


def test_the_limit_is_an_argument(tmp_path):
    repo = released_repo(tmp_path)
    commit(repo, "fix(security): refuse a path outside the document (#12)", 9)
    assert check(repo, "--max-age-days", "14").returncode == 0
    assert check(repo, "--max-age-days", "3").returncode == 1


def test_a_release_after_the_fix_passes(tmp_path):
    repo = released_repo(tmp_path)
    commit(repo, "fix(security): refuse a path outside the document (#12)", 9)
    git(repo, "tag", "v1.0.1")
    commit(repo, "feat: third", 1)
    result = check(repo)
    assert result.returncode == 0, result.stderr


def test_other_subjects_do_not_count(tmp_path):
    repo = released_repo(tmp_path)
    commit(repo, "fix: a crash on an empty table", 9)
    commit(repo, "docs: say what fix(security) means in a title", 9)
    assert check(repo).returncode == 0


def test_a_marked_commit_counts_whatever_its_subject(tmp_path):
    repo = released_repo(tmp_path)
    commit(repo, "contacts: keep a value on its own list (#93)", 9)
    assert check(repo).returncode == 0
    message = "mail: check the sender (#94)\n\n* mail: check the sender\n\nSecurity-Fix: yes\n\n* add a test"
    commit(repo, message, 8)
    result = check(repo)
    assert result.returncode == 1
    assert "check the sender" in result.stdout
    assert "contacts:" not in result.stdout


def test_a_message_that_only_mentions_the_marker_does_not_count(tmp_path):
    repo = released_repo(tmp_path)
    commit(repo, "docs: release check\n\nWrite Security-Fix: yes in the message.\nSecurity-Fix: no", 9)
    assert check(repo).returncode == 0


def test_a_named_commit_counts_whatever_its_subject(tmp_path):
    repo = released_repo(tmp_path)
    commit(repo, "contacts: keep a value on its own list (#93)", 9)
    sha = subprocess.run(["git", "-C", str(repo), "rev-parse", "HEAD"], capture_output=True, text=True).stdout.strip()
    commit(repo, "feat: later", 1)
    result = check(repo, "--commit", sha)
    assert result.returncode == 1
    assert "contacts:" in result.stdout
    # A commit that is released, or that this history does not have, is not listed.
    git(repo, "tag", "v1.0.1")
    assert check(repo, "--commit", sha, "--commit", "0" * 40).returncode == 0


def test_a_named_commit_must_be_a_full_hash(tmp_path):
    repo = released_repo(tmp_path)
    result = check(repo, "--commit", "abc123")
    assert result.returncode == 2
    assert "full commit hash" in result.stderr


def test_the_subject_pattern_is_an_argument(tmp_path):
    repo = released_repo(tmp_path)
    commit(repo, "fix: a crash on an empty table", 9)
    assert check(repo, "--subject", "^fix").returncode == 1


def test_a_tag_of_another_family_is_not_a_release(tmp_path):
    repo = released_repo(tmp_path)
    commit(repo, "fix(security): refuse a path outside the document (#12)", 9)
    git(repo, "tag", "other-v3.0.0")
    assert check(repo).returncode == 1
    assert check(repo, "--tag-pattern", "other-v*").returncode == 0


def test_a_path_limits_the_commits(tmp_path):
    repo = released_repo(tmp_path)
    commit(repo, "fix(security): in the other project", 9, path="other/file.txt")
    assert check(repo, "--path", "app").returncode == 0
    assert check(repo, "--path", "other").returncode == 1
    assert check(repo).returncode == 1


def test_a_tag_on_a_release_branch_that_contains_the_fix_is_a_release(tmp_path):
    repo = released_repo(tmp_path)
    commit(repo, "fix(security): refuse a path outside the document (#12)", 9)
    git(repo, "checkout", "-b", "release")
    commit(repo, "chore(release): 1.0.1", 8, path="VERSION")
    git(repo, "tag", "v1.0.1")
    git(repo, "checkout", "main")
    result = check(repo)
    assert result.returncode == 0, result.stderr


def test_no_tag_of_the_family_cannot_run(tmp_path):
    repo = released_repo(tmp_path, tag="other-v1.0.0")
    result = check(repo)
    assert result.returncode == 2
    assert "no tag" in result.stderr


def test_a_shallow_clone_cannot_run(tmp_path):
    repo = released_repo(tmp_path)
    commit(repo, "fix(security): refuse a path outside the document (#12)", 9)
    shallow = tmp_path / "shallow"
    subprocess.run(
        ["git", "clone", "--depth", "1", f"file://{repo}", str(shallow)],
        check=True,
        capture_output=True,
    )
    result = check(shallow)
    assert result.returncode == 2
    assert "shallow" in result.stderr
