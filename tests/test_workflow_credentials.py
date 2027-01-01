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
                if "github.event.client_payload" in line and not line.startswith("run-name:")
            ]
        self.assertEqual(
            [line.strip() for line in uses],
            [
                "REQUESTED: ${{ github.event.client_payload.tag }}",
                "EXPECTED: ${{ github.event.client_payload.sha }}",
            ],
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
        """It names the tag hours after `tag` checked it."""
        steps = self.wf["jobs"]["release"]["steps"]
        scripts = [str(step.get("run", "")) for step in steps]
        uses_tag = [i for i, script in enumerate(scripts) if '"$TAG"' in script]
        self.assertTrue(uses_tag)
        for index in uses_tag:
            with self.subTest(step=steps[index]["name"]):
                guard = scripts[index].find(TAG_LOOKUP)
                self.assertNotEqual(guard, -1)
                self.assertLess(guard, scripts[index].index('"$TAG"'))
                self.assertIn('= "$SHA" ]', scripts[index])
        self.assertEqual(
            self.wf["jobs"]["release"]["env"]["SHA"], "${{ needs.tag.outputs.sha }}"
        )

    def test_the_release_job_starts_no_workflow_on_the_tag(self):
        """`gh workflow run --ref "$TAG"` runs whatever the tag names when
        GitHub resolves it, which no check before it can pin."""
        release = self.wf["jobs"]["release"]
        scripts = "\n".join(str(step.get("run", "")) for step in release["steps"])
        self.assertNotIn("gh workflow run", scripts)
        self.assertEqual(writes(release["permissions"]), {"contents"})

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


# Write jobs in workflows a user with write access can start on a branch or
# tag of their choosing (#1690). There are none left, and none may be added.
DISPATCH_WRITE_KNOWN = set()
ISSUES_WRITE = WRITE_SCOPES | {"issues"}


def triggers(wf):
    # PyYAML reads the bare key `on` as the boolean True.
    on = wf.get(True, wf.get("on"))
    if isinstance(on, dict):
        return set(on)
    return set(on) if isinstance(on, list) else {on}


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


def dispatch_write_jobs(workflows):
    """Every write job a run on a chosen ref can reach, whatever its `if:`
    says."""
    return {
        (name, jname)
        for name in dispatchable(workflows)
        for jname, job in (workflows[name].get("jobs") or {}).items()
        if job_writes(workflows[name], job)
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


# Workflows that write for a tag they are asked to by name. The tag is data:
# main's copy of the workflow runs, and main's release_ref.py decides.
REQUESTED = {
    "overview-videos.yml": "v",
    "publish-flatpak.yml": "v",
    "publish-mandelbrot.yml": "mandelbrot-v",
    "release-evidence.yml": "v",
}
# Workflows that only make sense on main, and the request a person sends by
# hand to start each. No workflow sends these.
MAIN_ONLY = {
    "autorelease.yml": "cut-release",
    "gui-container.yml": "build-gui-test-image",
    "lifafa-upstream-sync.yml": "sync-lifafa-upstream",
    "render-parity.yml": "render-parity",
    "render-real.yml": "render-real",
}
# The API's commit for a tag, annotated or not. `commits/tags/$TAG` answered 422
# for the annotated v2.1.65, which would stop every release at its guard.
TAG_LOOKUP = '"repos/$GITHUB_REPOSITORY/commits/$TAG"'
DISPATCH_EVENT = re.compile(r"event_type=(\S+)")
WORKFLOW_RUN = re.compile(r"gh workflow run (\S+)")


def run_scripts(wf):
    for jname, job in (wf.get("jobs") or {}).items():
        for step in job.get("steps") or []:
            for line in str(step.get("run", "")).splitlines():
                if not line.lstrip().startswith("#"):
                    yield jname, line


class DefaultBranchPublishers(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.workflows = load_all()

    def test_every_workflow_a_request_starts_is_covered(self):
        requested = {
            name for name, wf in self.workflows.items()
            if "repository_dispatch" in triggers(wf)
        }
        self.assertEqual(requested, set(REQUESTED) | set(MAIN_ONLY))

    def test_a_main_only_workflow_is_started_by_hand_only_on_main(self):
        for name, kind in MAIN_ONLY.items():
            wf = self.workflows[name]
            with self.subTest(workflow=name):
                self.assertNotIn("workflow_dispatch", triggers(wf))
                self.assertFalse(runs_a_chosen_ref(wf))
                on = wf.get(True, wf.get("on"))
                self.assertEqual(on["repository_dispatch"], {"types": [kind]})
        self.assertEqual(
            self.workflows["gui-container.yml"]["jobs"]["publish"]["if"],
            "github.event_name != 'pull_request'",
        )

    def test_a_render_parity_request_can_ask_for_the_vm_tier(self):
        jobs = self.workflows["render-parity.yml"]["jobs"]
        for name in ("flatpak", "flatpak-prior"):
            with self.subTest(job=name):
                self.assertEqual(
                    jobs[name]["if"],
                    "github.event_name == 'schedule' || github.event.client_payload.vm",
                )

    def test_only_main_s_copy_ever_runs(self):
        for name in [*REQUESTED, "lifafa-release.yml"]:
            with self.subTest(workflow=name):
                self.assertLessEqual(
                    triggers(self.workflows[name]),
                    {"repository_dispatch", "workflow_run", "schedule"},
                )

    def test_the_tag_is_resolved_by_main_s_checker(self):
        for name, prefix in REQUESTED.items():
            tag = self.workflows[name]["jobs"]["tag"]
            with self.subTest(workflow=name):
                self.assertEqual(writes(tag.get("permissions")), set())
                self.assertNotIn("ref", tag["steps"][0]["with"])
                step = tag["steps"][-1]
                self.assertIn("release_ref.py", step["run"])
                self.assertIn('--main "$GITHUB_SHA"', step["run"])
                self.assertEqual(
                    re.findall(r"--prefix (\S+)", step["run"]) or ["v"], [prefix]
                )
                self.assertEqual(step["run"].count("GITHUB_OUTPUT"), 1)
                self.assertEqual(
                    step["env"]["REQUESTED"], "${{ github.event.client_payload.tag }}"
                )

    def test_nothing_else_reads_the_payload(self):
        """The jobs take the checked `tag` outputs. The payload may only say
        whether there is a tag, and name the run."""
        for name in REQUESTED:
            jobs = {
                jname: job for jname, job in self.workflows[name]["jobs"].items()
                if jname != "tag"
            }
            with self.subTest(workflow=name):
                self.assertNotIn("event.client_payload", yaml.safe_dump(jobs))

    def test_a_job_that_writes_runs_nothing_from_the_tag(self):
        seen = 0
        for name in [*REQUESTED, "lifafa-release.yml"]:
            wf = self.workflows[name]
            for jname, job in wf["jobs"].items():
                if not job_writes(wf, job):
                    continue
                seen += 1
                with self.subTest(workflow=name, job=jname):
                    self.assertNotIn("uses", job)
                    self.assertNotIn("container", job)
                    for step in job["steps"]:
                        if str(step.get("uses", "")).startswith("actions/checkout@"):
                            self.assertNotIn("ref", step["with"])
                            self.assertIs(step["with"]["persist-credentials"], False)
        self.assertGreaterEqual(seen, 7)

    def test_every_step_that_writes_a_release_checks_the_tag_has_not_moved(self):
        guarded = set()
        for name in [*REQUESTED, "lifafa-release.yml"]:
            for jname, job in self.workflows[name]["jobs"].items():
                for step in job.get("steps") or []:
                    script = str(step.get("run", ""))
                    write = re.search(r"gh release (upload|create|edit)", script)
                    if not write:
                        continue
                    with self.subTest(workflow=name, job=jname, step=step["name"]):
                        guard = script.find(f'[ "$(gh api {TAG_LOOKUP} --jq .sha)" = "$SHA" ]')
                        self.assertNotEqual(guard, -1)
                        self.assertLess(guard, write.start())
                        guarded.add(name)
        self.assertEqual(guarded, {*REQUESTED, "lifafa-release.yml"})

    def test_a_job_that_builds_takes_the_checked_commit(self):
        sha = "${{ needs.tag.outputs.sha }}"
        for name, job in (
            ("overview-videos.yml", "record"),
            ("publish-mandelbrot.yml", "build"),
            ("release-evidence.yml", "readers"),
        ):
            wf = self.workflows[name]
            with self.subTest(workflow=name):
                self.assertEqual(job_writes(wf, wf["jobs"][job]), set())
                ref = wf["jobs"][job]["steps"][0]["with"]["ref"]
                # A scheduled recording has no tag, and records main.
                self.assertIn(ref, (sha, sha.replace(" }}", " || github.sha }}")))
        evidence = self.workflows["release-evidence.yml"]["jobs"]
        for job in ("tests", "visual"):
            self.assertEqual(evidence[job]["with"], {"revision": sha}, job)

    def test_no_workflow_starts_a_write_job_on_a_ref_it_names(self):
        """`gh workflow run --ref` runs that ref's copy of the workflow."""
        started = 0
        for name, wf in self.workflows.items():
            for jname, line in run_scripts(wf):
                for target in WORKFLOW_RUN.findall(line):
                    started += 1
                    with self.subTest(workflow=name, job=jname, starts=target):
                        # Named literally, so this can look it up.
                        self.assertIn(target, self.workflows)
                        reached = dispatch_write_jobs(
                            {**self.workflows, target: {
                                **self.workflows[target], "on": {"workflow_dispatch": None},
                                True: {"workflow_dispatch": None},
                            }}
                        )
                        self.assertEqual(
                            [job for job in reached if job[0] == target], []
                        )
        self.assertTrue(started)

    def test_every_request_a_workflow_sends_is_received(self):
        received = {}
        for name, wf in self.workflows.items():
            if "repository_dispatch" in triggers(wf):
                on = wf.get(True, wf.get("on"))
                for kind in on["repository_dispatch"]["types"]:
                    self.assertNotIn(kind, received)
                    received[kind] = name
        sent = {
            kind for wf in self.workflows.values()
            for _, line in run_scripts(wf) for kind in DISPATCH_EVENT.findall(line)
            # An error message naming the command sends nothing.
            if not line.lstrip().startswith('echo "::error::')
        }
        self.assertLessEqual(sent, set(received))
        self.assertEqual(set(received) - sent, set(MAIN_ONLY.values()))


class LifafaRelease(unittest.TestCase):
    """lifafa-flatpak.yml runs the tag's copy, so it only builds. This one
    runs main's, and publishes a build only of a commit that is on main."""

    def setUp(self):
        self.wf = workflow(os.path.join(WORKFLOWS, "lifafa-release.yml"))

    def test_the_build_workflow_holds_no_writes(self):
        build = workflow(os.path.join(WORKFLOWS, "lifafa-flatpak.yml"))
        for name, job in build["jobs"].items():
            self.assertEqual(job_writes(build, job), set(), name)

    def test_the_run_s_commit_is_checked_before_anything_writes(self):
        check = self.wf["jobs"]["check"]
        self.assertEqual(writes(check["permissions"]), set())
        script = "\n".join(str(step.get("run", "")) for step in check["steps"])
        self.assertIn(
            'release_ref.py "$TAG" --prefix lifafa-v --main "$GITHUB_SHA" --expect "$HEAD_SHA"',
            script,
        )
        for name, job in self.wf["jobs"].items():
            if name != "check":
                self.assertIn("check", job["needs"], name)
                self.assertEqual(
                    job.get("if"),
                    "needs.check.outputs.proceed == 'true'",
                    name,
                )

    def test_each_job_holds_one_write(self):
        self.assertEqual(writes(self.wf["jobs"]["publish"]["permissions"]), {"packages"})
        self.assertEqual(writes(self.wf["jobs"]["release"]["permissions"]), {"contents"})

    def test_the_sweep_runs_after_autorelease_and_several_times_daily(self):
        on = self.wf.get(True, self.wf.get("on", {}))
        self.assertEqual(
            set(on["schedule"][0]["cron"].split()),
            {"17", "12,16,20", "*", "*", "*"},
        )

    def test_both_triggers_share_one_concurrency_group(self):
        on = self.wf.get(True, self.wf.get("on", {}))
        self.assertEqual(self.wf["concurrency"]["group"], "lifafa-release")
        self.assertFalse(self.wf["concurrency"]["cancel-in-progress"])
        self.assertEqual(set(on), {"workflow_run", "schedule"})

    def test_artifacts_are_downloaded_from_the_checked_run(self):
        checked_run = "${{ needs.check.outputs.run_id }}"
        for name in ("publish", "release"):
            with self.subTest(job=name):
                self.assertTrue(
                    all(
                        step["with"].get("run-id") == checked_run
                        for step in self.wf["jobs"][name]["steps"]
                        if step.get("uses", "").startswith("actions/download-artifact@")
                    )
                )

    def test_only_a_non_skipped_checked_run_can_publish(self):
        for name in ("publish", "release"):
            with self.subTest(job=name):
                self.assertEqual(
                    self.wf["jobs"][name]["if"],
                    "needs.check.outputs.proceed == 'true'",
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

    def test_a_condition_on_the_tag_s_name_does_not_exempt_a_write_job(self):
        workflows = {
            "w.yml": {
                "on": {"workflow_dispatch": None, "push": {"tags": ["x-v*"]}},
                "jobs": {"publish": {
                    "if": "startsWith(github.ref, 'refs/tags/x-v')",
                    "permissions": {"contents": "write"},
                }},
            },
        }
        self.assertEqual(dispatch_write_jobs(workflows), {("w.yml", "publish")})


if __name__ == "__main__":
    unittest.main()
