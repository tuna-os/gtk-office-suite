"""Write credentials in CI go only where they are used, and only to code that
was reviewed.

Two workflows held more than they needed (#286, #1007, #1008):

- `publish-flatpak.yml` granted `contents: write` and `packages: write` to
  every job, passed `secrets: inherit` (every secret the repository can see),
  and called the shared publish workflow at `@main`, so whatever that branch
  held at publish time ran with all of it.
- `feature-verification.yml` runs on pull requests. Its `image` job could
  build the pull request's Containerfile and push it to the shared
  `gui-test:main` tag, and its `publish` job ran the pull request's own
  scripts while holding `contents: write` and `pull-requests: write`.

Each of these is a one-line regression away from coming back, so they are
asserted here rather than remembered.
"""

import os
import re
import unittest

import yaml

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WORKFLOWS = os.path.join(REPO_ROOT, ".github", "workflows")
PUBLISH = os.path.join(WORKFLOWS, "publish-flatpak.yml")
FEATURE = os.path.join(WORKFLOWS, "feature-verification.yml")
WRITE_SCOPES = {"contents", "packages", "pull-requests", "actions", "id-token"}


def workflow(path):
    with open(path, encoding="utf-8") as handle:
        return yaml.safe_load(handle)


def writes(permissions):
    """The write scopes a `permissions:` block grants."""
    if permissions == "write-all":
        return set(WRITE_SCOPES)
    if not isinstance(permissions, dict):
        return set()
    return {scope for scope, level in permissions.items() if level == "write"}


class PublishFlatpakCredentials(unittest.TestCase):
    def setUp(self):
        self.wf = workflow(PUBLISH)
        self.publish = self.wf["jobs"]["publish"]

    def test_workflow_default_is_read_only(self):
        self.assertEqual(
            writes(self.wf.get("permissions")), set(),
            "workflow-level permissions reach every job, including the "
            "evidence gate and build-only dispatches; grant writes per job",
        )

    def test_publish_job_has_exactly_the_scopes_it_uses(self):
        self.assertEqual(writes(self.publish.get("permissions")), {"packages"})

    def test_build_job_holds_no_writes(self):
        self.assertEqual(writes(self.wf["jobs"]["build"].get("permissions")), set())

    def test_nobody_can_run_it_from_a_branch_or_tag_of_their_choosing(self):
        """`workflow_dispatch` runs the selected ref's copy of the workflow,
        and a tag push the tagged commit's, so no condition or check in it can
        be trusted. `repository_dispatch` always runs the default branch's
        (#1690)."""
        self.assertEqual(triggers(self.wf), {"repository_dispatch"})

    def test_a_requested_tag_is_checked_before_anything_uses_it(self):
        jobs = self.wf["jobs"]
        tag = jobs["tag"]
        self.assertEqual(writes(tag.get("permissions")), set())
        # No `ref:`: the checker comes from the workflow's own commit.
        self.assertNotIn("ref", tag["steps"][0]["with"])
        script = tag["steps"][-1]["run"]
        self.assertIn("release_ref.py", script)
        # No way round it: nothing else may supply the outputs.
        self.assertEqual(script.count("GITHUB_OUTPUT"), 1)
        self.assertNotIn("GITHUB_REF", script)
        for name, job in jobs.items():
            if name != "tag":
                with self.subTest(job=name):
                    self.assertIn("tag", job["needs"])
                    # A condition could run the job past a refused tag.
                    self.assertNotIn("if", job)
        # The payload is read once, there; the rest take its checked outputs.
        with open(PUBLISH, encoding="utf-8") as handle:
            uses = [
                line for line in handle
                if "client_payload" in line and not line.startswith("run-name:")
            ]
        self.assertEqual(
            [line.strip() for line in uses],
            ["REQUESTED: ${{ github.event.client_payload.tag }}"],
        )
        # On a dispatch the ref is main, not the release.
        text = yaml.safe_dump({n: j for n, j in jobs.items() if n != "tag"})
        self.assertNotRegex(text, r"(?i)github[._]ref|github[._]sha")

    def test_the_gates_and_the_build_take_the_checked_commit(self):
        sha = "${{ needs.tag.outputs.sha }}"
        jobs = self.wf["jobs"]
        for gate in ("evidence", "soak"):
            self.assertEqual(jobs[gate]["with"], {"revision": sha}, gate)
        self.assertEqual(jobs["build"]["steps"][0]["with"]["ref"], sha)

    def test_called_gates_check_out_the_revision_they_are_given(self):
        for name in ("release-revision.yml", "release-soak.yml"):
            wf = workflow(os.path.join(WORKFLOWS, name))
            on = wf.get(True, wf.get("on"))
            self.assertIn("revision", on["workflow_call"]["inputs"], name)
            for jname, job in wf["jobs"].items():
                for step in job["steps"]:
                    if str(step.get("uses", "")).startswith("actions/checkout@"):
                        with self.subTest(workflow=name, job=jname):
                            self.assertEqual(
                                step["with"].get("ref"),
                                "${{ inputs.revision || github.sha }}",
                            )

    def test_jobs_that_write_run_nothing_from_the_release(self):
        for name in ("publish", "release"):
            for step in self.wf["jobs"][name]["steps"]:
                if str(step.get("uses", "")).startswith("actions/checkout@"):
                    self.assertNotIn("ref", step["with"], name)

    def test_the_release_job_refuses_a_tag_that_moved_since_the_check(self):
        """It names the tag hours after `tag` checked it, and dispatches
        workflows on it that hold writes."""
        steps = self.wf["jobs"]["release"]["steps"]
        scripts = [str(step.get("run", "")) for step in steps]
        uses_tag = [i for i, script in enumerate(scripts) if '"$TAG"' in script]
        self.assertTrue(uses_tag)
        for index in uses_tag:
            with self.subTest(step=steps[index]["name"]):
                guard = scripts[index].find("commits/tags/$TAG")
                self.assertNotEqual(guard, -1)
                self.assertLess(guard, scripts[index].index('"$TAG"'))
                self.assertIn('= "$SHA" ]', scripts[index])
        self.assertEqual(
            self.wf["jobs"]["release"]["env"]["SHA"], "${{ needs.tag.outputs.sha }}"
        )

    def test_publish_does_not_update_the_retired_tuna_os_index(self):
        """The tuna-os Flatpak remote (tunaos.org/flatpak) is retired: no
        publish job writes its index in tuna-os/docs or holds its key."""
        for name in ("publish-flatpak.yml", "lifafa-flatpak.yml", "publish-mandelbrot.yml"):
            with open(os.path.join(WORKFLOWS, name), encoding="utf-8") as handle:
                text = handle.read()
            with self.subTest(workflow=name):
                self.assertNotIn("publish-flatpak-index", text)
                self.assertNotIn("FLATPAK_INDEX_DEPLOY_KEY", text)
                self.assertNotIn("repository: tuna-os/.github", text)

    def test_secrets_are_named_not_inherited(self):
        text = yaml.safe_dump(self.publish)
        self.assertEqual(set(re.findall(r"secrets\.([A-Z_]+)", text)), set())


class FeatureVerificationCredentials(unittest.TestCase):
    def setUp(self):
        self.jobs = workflow(FEATURE)["jobs"]

    def test_image_job_cannot_publish_the_shared_image(self):
        image = self.jobs["image"]
        self.assertNotIn("packages", writes(image.get("permissions")))
        script = "\n".join(str(step.get("run", "")) for step in image["steps"])
        self.assertNotIn("docker push", script)
        self.assertNotIn("docker build", script)

    def test_jobs_that_run_pull_request_code_hold_no_writes(self):
        for name in ("image", "record"):
            self.assertEqual(writes(self.jobs[name].get("permissions")), set(), name)

    def test_publish_job_runs_base_branch_scripts(self):
        publish = self.jobs["publish"]
        self.assertTrue(writes(publish.get("permissions")), "precondition: publish writes")
        checkouts = [
            step for step in publish["steps"]
            if str(step.get("uses", "")).startswith("actions/checkout@")
        ]
        self.assertTrue(checkouts)
        for step in checkouts:
            ref = str((step.get("with") or {}).get("ref", ""))
            self.assertIn(
                "pull_request.base.sha", ref,
                "the job holding write scopes must not check out the pull "
                "request's head and run its scripts",
            )
            self.assertIs((step.get("with") or {}).get("persist-credentials"), False)


# Every job below predates the gate: it holds a write scope in a workflow a
# user with write access can start on a branch or tag of their choosing, by
# hand or by pushing a tag (#1690). The set may only shrink. A new workflow,
# or a new job, that grants write there fails the test; so does an entry whose job
# no longer needs it, so a fix has to delete its line here.
DISPATCH_WRITE_KNOWN = {
    ("autorelease.yml", "release"),
    ("feature-verification.yml", "publish"),
    ("gui-container.yml", "publish"),
    ("lifafa-flatpak.yml", "publish"),
    ("lifafa-upstream-sync.yml", "sync"),
    ("overview-videos.yml", "record"),
    ("publish-mandelbrot.yml", "github-release"),
    ("publish-mandelbrot.yml", "publish"),
    ("release-evidence.yml", "publish"),
    ("render-parity.yml", "report-post"),
    ("render-parity.yml", "export-report-post"),
    ("render-real.yml", "publish"),
}
ISSUES_WRITE = WRITE_SCOPES | {"issues"}


def triggers(wf):
    # PyYAML reads the bare key `on` as the boolean True.
    on = wf.get(True, wf.get("on"))
    if isinstance(on, dict):
        return set(on)
    return set(on) if isinstance(on, list) else {on}


def pushed_tags(wf):
    """The tag patterns whose push starts the workflow."""
    on = wf.get(True, wf.get("on"))
    push = on.get("push") if isinstance(on, dict) else None
    return (push or {}).get("tags") or []


def load_all():
    out = {}
    for name in sorted(os.listdir(WORKFLOWS)):
        if name.endswith((".yml", ".yaml")):
            out[name] = workflow(os.path.join(WORKFLOWS, name))
    return out


# Events that run the workflow file of the ref they name. (A pull request's
# runs its own copy too; that boundary is #1678's.)
CHOSEN_REF_EVENTS = {"workflow_dispatch", "release", "create"}


def runs_a_chosen_ref(wf):
    """Whether someone with write access can start the workflow's copy on a
    branch or tag of their choosing. A push does, unless it is limited to
    main: a `tags` filter admits a tag on any commit."""
    if triggers(wf) & CHOSEN_REF_EVENTS:
        return True
    if "push" not in triggers(wf):
        return False
    on = wf.get(True, wf.get("on"))
    push = (on.get("push") if isinstance(on, dict) else None) or {}
    return push.get("branches") != ["main"] or bool({"tags", "tags-ignore"} & set(push))


def dispatchable(workflows):
    """Workflows that can run on a chosen ref, and the local reusable
    workflows they call."""
    reach = {n for n, wf in workflows.items() if runs_a_chosen_ref(wf)}
    changed = True
    while changed:
        changed = False
        for name in list(reach):
            for job in (workflows[name].get("jobs") or {}).values():
                uses = str(job.get("uses", ""))
                if uses.startswith(("./.github/workflows/", "$/.github/workflows/")):
                    callee = uses.rsplit("/", 1)[1]
                    if callee in workflows and callee not in reach:
                        reach.add(callee)
                        changed = True
    return reach


def job_writes(wf, job):
    perms = job["permissions"] if "permissions" in job else wf.get("permissions")
    if perms == "write-all":
        return set(ISSUES_WRITE)
    if not isinstance(perms, dict):
        return set()
    return {scope for scope, level in perms.items() if level == "write"} & ISSUES_WRITE


TAG_PREFIX = re.compile(r"startsWith\(\s*github\.ref\s*,\s*'refs/tags/([^']+)'\s*\)")


def conjuncts(condition):
    """The operands of the `&&`s that join a whole `if:` condition, or none
    when it is not such a conjunction: a `||` outside every bracket, an
    unbalanced bracket, or a `${{ }}` that is not around all of it. GitHub
    reads text outside `${{ }}`, even a final newline, as a string, and a
    non-empty string is true on every ref."""
    if "${{" in condition or "}}" in condition:
        whole = re.fullmatch(r"\$\{\{(.*)\}\}", condition, re.DOTALL)
        condition = whole.group(1) if whole else ""
        if "${{" in condition or "}}" in condition:
            return []
    parts = []
    start = depth = 0
    quoted = False
    for index, char in enumerate(condition):
        if char == "'":
            quoted = not quoted  # `''` inside a string toggles twice
        elif quoted:
            continue
        elif char in "([":
            depth += 1
        elif char in ")]":
            depth -= 1
            if depth < 0:
                return []
        elif depth == 0 and condition.startswith("||", index):
            return []
        elif depth == 0 and condition.startswith("&&", index):
            parts.append(condition[start:index].strip())
            start = index + 2
    if depth or quoted:
        return []
    return [*parts, condition[start:].strip()]


def tag_pinned(wf, job):
    """Whether the job's `if:` lets it run only on tags of a prefix whose
    push starts the workflow anyway. Anything this cannot read as that
    counts as not pinned."""
    condition = job.get("if")
    if not isinstance(condition, str):
        return False
    pinned = filter(None, map(TAG_PREFIX.fullmatch, conjuncts(condition)))
    return any(match.group(1) + "*" in pushed_tags(wf) for match in pinned)


def dispatch_write_jobs(workflows):
    """Every write job a run on a chosen ref can reach, whatever its `if:`
    says."""
    return {
        (name, jname)
        for name in dispatchable(workflows)
        for jname, job in (workflows[name].get("jobs") or {}).items()
        if job_writes(workflows[name], job)
    }


def tag_pinned_jobs(workflows):
    return {
        (name, jname)
        for name, wf in workflows.items()
        for jname, job in (wf.get("jobs") or {}).items()
        if tag_pinned(wf, job)
    }


class DispatchableWorkflowsHoldNoWrites(unittest.TestCase):
    """A manual run can select any branch, and a pushed tag can name any
    commit, so workflow code selected that way must not run with repository
    write authority (#1690). Write authority belongs in a default-branch
    publisher that consumes artifacts.

    No `if:` exempts a job, not even one that admits only tags: a tag can
    name any commit."""

    @classmethod
    def setUpClass(cls):
        cls.workflows = load_all()
        cls.found = dispatch_write_jobs(cls.workflows)

    def test_no_new_write_job_in_a_dispatchable_workflow(self):
        new = sorted(self.found - DISPATCH_WRITE_KNOWN)
        self.assertEqual(
            new, [],
            "these jobs hold a write scope in a workflow that can be run "
            "on any branch or tag, by hand or by a push; move the write "
            "steps into a default-branch publisher (workflow_run or "
            "repository_dispatch) that only downloads artifacts (do not add "
            "them to DISPATCH_WRITE_KNOWN)",
        )

    def test_known_list_has_no_stale_entries(self):
        stale = sorted(DISPATCH_WRITE_KNOWN - self.found)
        self.assertEqual(
            stale, [],
            "these jobs no longer hold writes in a dispatchable workflow; "
            "delete them from DISPATCH_WRITE_KNOWN so the gate tightens",
        )

    def test_app_publishers_stay_tag_pinned(self):
        """Not an exemption: these are in DISPATCH_WRITE_KNOWN like any other.
        Until they are split (#1677), an honest branch run must not publish."""
        publishers = {
            entry for entry in DISPATCH_WRITE_KNOWN
            if entry[0] in ("lifafa-flatpak.yml", "publish-mandelbrot.yml")
        }
        loose = sorted(publishers - tag_pinned_jobs(self.workflows))
        self.assertEqual(
            loose, [],
            "these jobs must run only on a tag of their app; a manual run "
            "on a branch can now reach their write steps",
        )


class ReusableWorkflowsOfADispatchableCaller(unittest.TestCase):
    def test_a_write_job_in_a_called_workflow_is_reported(self):
        for prefix in ("./", "$/"):
            workflows = {
                "manual.yml": {
                    "on": {"workflow_dispatch": {}},
                    "jobs": {"call": {"uses": prefix + ".github/workflows/callee.yml"}},
                },
                "callee.yml": {
                    "on": {"workflow_call": {}},
                    "jobs": {"publish": {"permissions": {"contents": "write"}}},
                },
            }
            with self.subTest(prefix=prefix):
                self.assertEqual(
                    dispatch_write_jobs(workflows), {("callee.yml", "publish")}
                )


class RunsAChosenRef(unittest.TestCase):
    def found(self, on):
        workflows = {
            "w.yml": {
                "on": on,
                "jobs": {"publish": {"permissions": {"contents": "write"}}},
            },
        }
        return dispatch_write_jobs(workflows)

    def test_a_write_job_a_chosen_ref_can_start_is_reported(self):
        for on in (
            {"workflow_dispatch": None},
            {"push": {"tags": ["v*"]}},
            {"push": {"branches": ["main"], "tags": ["v*"]}},
            {"push": {"branches": ["main"], "tags-ignore": ["x"]}},
            {"push": {"tags": ["v*"]}, "repository_dispatch": {"types": ["x"]}},
            {"push": {"branches": ["main", "release/*"]}},
            {"push": {"branches-ignore": ["x"]}},
            {"push": None},
            ["push"],
            "push",
            {"release": {"types": ["published"]}},
            "create",
        ):
            with self.subTest(on=on):
                self.assertEqual(self.found(on), {("w.yml", "publish")})

    def test_a_default_branch_trigger_is_not_reported(self):
        for on in (
            {"push": {"branches": ["main"]}},
            {"push": {"branches": ["main"], "paths": ["src/**"]}},
            {"schedule": [{"cron": "0 0 * * *"}]},
            {"repository_dispatch": {"types": ["x"]}},
            {"workflow_run": {"workflows": ["CI"]}},
        ):
            with self.subTest(on=on):
                self.assertEqual(self.found(on), set())


class TagPinnedDispatchJobs(unittest.TestCase):
    def workflows(self, condition=None, tags=("x-v*",)):
        job = {"permissions": {"contents": "write"}}
        if condition is not None:
            job["if"] = condition
        return {
            "manual.yml": {
                "on": {"workflow_dispatch": {}, "push": {"tags": list(tags)}},
                "jobs": {"publish": job},
            },
        }

    def findings(self, condition=None, tags=("x-v*",)):
        """The write jobs that are not tag-pinned."""
        workflows = self.workflows(condition, tags)
        return dispatch_write_jobs(workflows) - tag_pinned_jobs(workflows)

    def test_the_gate_reports_a_tag_pinned_write_job(self):
        self.assertEqual(
            dispatch_write_jobs(
                self.workflows("startsWith(github.ref, 'refs/tags/x-v')")
            ),
            {("manual.yml", "publish")},
        )

    def test_tag_prefix_guards_a_write_job(self):
        self.assertEqual(
            self.findings("startsWith(github.ref, 'refs/tags/x-v')"), set()
        )

    def test_tag_prefix_in_an_and_conjunction_guards_a_write_job(self):
        self.assertEqual(
            self.findings(
                "${{ !cancelled() && startsWith(github.ref, 'refs/tags/x-v') }}"
            ),
            set(),
        )

    def test_tag_prefix_guards_a_nested_manual_publish_choice(self):
        self.assertEqual(
            self.findings(
                "${{ startsWith(github.ref, 'refs/tags/x-v') && "
                "(github.event_name != 'workflow_dispatch' || inputs.publish) }}"
            ),
            set(),
        )

    def test_tag_prefix_or_another_condition_does_not_guard_a_write_job(self):
        self.assertEqual(
            self.findings(
                "startsWith(github.ref, 'refs/tags/x-v') || inputs.publish"
            ),
            {("manual.yml", "publish")},
        )

    def test_missing_condition_does_not_guard_a_write_job(self):
        self.assertEqual(
            self.findings(), {("manual.yml", "publish")}
        )

    def test_branch_prefix_does_not_guard_a_write_job(self):
        self.assertEqual(
            self.findings("startsWith(github.ref, 'refs/heads/main')"),
            {("manual.yml", "publish")},
        )

    def test_conditions_that_do_not_restrict_the_run_to_a_tag_are_refused(self):
        tag = "startsWith(github.ref, 'refs/tags/x-v')"
        for condition in (
            # The tag test is an operand of a group, not of the condition.
            f"!(inputs.x && {tag} && inputs.y)",
            f"(inputs.publish || github.actor == 'a' && {tag} && true)",
            f"always() && (inputs.publish || inputs.a && {tag} && inputs.b)",
            f"github.event.inputs[inputs.a && {tag} && inputs.b]",
            # Quoted text is a string, not an operator or a bracket.
            f"inputs.x != ' && {tag.replace(chr(39), chr(39) * 2)} && '",
            f"inputs.x != ')' || (true && {tag} && true)",
            # Negated or compared, the test accepts other refs.
            f"!{tag}",
            f"{tag} == false && inputs.publish",
            # GitHub reads text around `${{ }}` as a string, which is truthy.
            f"${{{{ {tag} }}}} && foo",
            f"foo && ${{{{ {tag} }}}}",
            f"${{{{ {tag} }}}} && ${{{{ inputs.publish }}}}",
            f"${{{{ inputs.publish }}}} && {tag} && ${{{{ inputs.a }}}}",
            f"${{{{ {tag} }}}}\n",
            # Not a valid expression.
            f"true) && {tag} && (true",
            f"{tag} && (true",
        ):
            with self.subTest(condition=condition):
                self.assertEqual(
                    self.findings(condition), {("manual.yml", "publish")}
                )

    def test_a_tag_whose_push_does_not_start_the_workflow_guards_nothing(self):
        for tags in ((), ("y-v*",)):
            with self.subTest(tags=tags):
                self.assertEqual(
                    self.findings("startsWith(github.ref, 'refs/tags/x-v')", tags),
                    {("manual.yml", "publish")},
                )

    def test_a_block_scalar_without_delimiters_guards_a_write_job(self):
        self.assertEqual(
            self.findings(
                "inputs.publish &&\nstartsWith(github.ref, 'refs/tags/x-v')\n"
            ),
            set(),
        )


if __name__ == "__main__":
    unittest.main()
