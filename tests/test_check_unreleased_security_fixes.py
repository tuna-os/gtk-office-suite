"""tools/release/check_unreleased_security_fixes.py fails when a merged
security fix has waited more than a week for a release.

A fix on the default branch that no published build carries protects nobody,
and nothing else says that a release is due. Each case here is a small git
repository made for the test, with commit dates set in the past."""

import json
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


# A subprocess running the tool imports this first: it stands in for the GitHub
# API, so the tests read a recorded answer instead of the network.
GITHUB_STUB = """\
import io
import json
import os
import urllib.request


class Recorded(io.BytesIO):
    def __enter__(self):
        return self

    def __exit__(self, *args):
        return False


def urlopen(request, timeout=None):
    with open(os.environ["RECORDED_GITHUB_ANSWER"], encoding="utf-8") as handle:
        return Recorded(json.dumps(json.load(handle)).encode())


urllib.request.urlopen = urlopen
"""


def head(repo):
    return subprocess.run(
        ["git", "-C", str(repo), "rev-parse", "HEAD"], check=True, capture_output=True, text=True
    ).stdout.strip()


def merged_pull_request(repo, subject, days_ago, path="app/file.txt"):
    """A pull request branch merged with --no-ff; returns the merge commit."""
    branch = f"pull-{head(repo)[:8]}"
    git(repo, "checkout", "-b", branch)
    commit(repo, subject, days_ago, path=path)
    git(repo, "checkout", "main")
    git(repo, "merge", "--no-ff", "-m", f"Merge pull request {branch}: {subject}", branch, days_ago=days_ago)
    return head(repo)


def github_answer(*pulls):
    """The GraphQL answer for pull requests of (merge commit, labels, closed issue labels)."""
    nodes = []
    for merge, labels, issue_labels in pulls:
        nodes.append(
            {
                "mergeCommit": {"oid": merge},
                "labels": {"nodes": [{"name": name} for name in labels]},
                "closingIssuesReferences": {
                    "nodes": [{"labels": {"nodes": [{"name": name} for name in issue_labels]}}]
                },
            }
        )
    return {
        "data": {
            "search": {
                "pageInfo": {"hasNextPage": False, "endCursor": None},
                "nodes": nodes,
            }
        }
    }


def check(repo, *args, answer=None):
    env = dict(os.environ)
    if answer is not None:
        stub = repo.parent / "github-stub"
        stub.mkdir(exist_ok=True)
        (stub / "sitecustomize.py").write_text(GITHUB_STUB, encoding="utf-8")
        recorded = repo.parent / "recorded-github.json"
        recorded.write_text(json.dumps(answer), encoding="utf-8")
        env["PYTHONPATH"] = str(stub)
        env["RECORDED_GITHUB_ANSWER"] = str(recorded)
        env["GH_TOKEN"] = "test-token"
    return subprocess.run([sys.executable, TOOL, *args], cwd=repo, capture_output=True, text=True, env=env)


def with_label(repo, answer, *args):
    return check(repo, "--github-label", "security", "--github-repo", "tuna-os/gtk-office-suite", *args, answer=answer)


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


def test_a_plain_titled_fix_that_closed_a_labelled_issue_is_listed(tmp_path):
    repo = released_repo(tmp_path)
    merge = merged_pull_request(repo, "fix: keep the header guard when a proxy rewrites it", 9)
    answer = github_answer((merge, [], ["security"]))
    result = with_label(repo, answer, "--path", "app")
    assert result.returncode == 1, result.stderr
    assert "Merge pull request" in result.stdout


def test_a_labelled_pull_request_with_no_issue_is_listed(tmp_path):
    repo = released_repo(tmp_path)
    merge = merged_pull_request(repo, "harden: check the peer before trusting its frames", 9)
    answer = github_answer((merge, ["security"], []))
    result = with_label(repo, answer)
    assert result.returncode == 1, result.stderr
    assert "harden: check the peer" in result.stdout


def test_a_labelled_docs_only_change_outside_the_paths_is_not(tmp_path):
    repo = released_repo(tmp_path)
    merge = merged_pull_request(repo, "docs: describe the guard", 9, path="docs/guard.md")
    answer = github_answer((merge, ["security"], []))
    assert with_label(repo, answer, "--path", "app").returncode == 0
    assert with_label(repo, answer).returncode == 1


def test_a_failed_query_exits_2(tmp_path):
    repo = released_repo(tmp_path)
    merged_pull_request(repo, "harden: check the peer before trusting its frames", 9)
    result = with_label(repo, {"errors": [{"message": "the token may not read pull requests"}]})
    assert result.returncode == 2
    assert "could not answer" in result.stderr


def test_the_run_without_the_option_is_unchanged(tmp_path):
    repo = released_repo(tmp_path)
    merge = merged_pull_request(repo, "harden: check the peer before trusting its frames", 9)
    answer = github_answer((merge, ["security"], ["security"]))
    assert with_label(repo, answer).returncode == 1
    result = check(repo)
    assert result.returncode == 0, result.stderr
    assert "no security fix is waiting" in result.stdout
    assert "Merge pull request" not in result.stdout
