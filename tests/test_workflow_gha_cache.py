"""Every GitHub Actions cache export in a workflow tolerates a failed write.

When the org's Actions cache reaches its budget it turns read-only, and
buildx treats a failed `cache-to: type=gha` export as a failed build. That
stopped every Render parity lab job before it compared anything (#1553).
`ignore-error=true` keeps the image build going without the export.

`test_buildx_cache_export.py` pins the exports that exist today; this scans
every workflow, so an export added to a new file is held to the same rule.

The render labs are also what filled that budget: every pull request saved a
cargo target per app and lab, which only that pull request could restore.
Their jobs now restore main's caches and save only from main (#3208).
"""

import unittest
from pathlib import Path

import yaml

REPO_ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = REPO_ROOT / ".github" / "workflows"

# The render lab jobs a pull request starts.
LAB_JOBS = {
    "render-parity.yml": ("lab", "report", "export-lab", "export-report"),
    "render-real.yml": ("shard", "lab"),
}
ON_MAIN = "github.ref == 'refs/heads/main'"

# Workflows whose Rust caches are saved only from main (#3117).
MAIN_ONLY_RUST_CACHES = (
    "collab-apps.yml",
    "collab-spike.yml",
    "file-corpus.yml",
    "lifafa.yml",
    "mandelbrot.yml",
    "nightly.yml",
)


def saves_off_main(step):
    """Whether `step` can write an Actions cache from a ref other than main."""
    action = str(step.get("uses", "")).partition("@")[0]
    if action == "actions/cache":  # its post step saves, on any ref
        return True
    if action == "actions/cache/save":
        return ON_MAIN not in str(step.get("if", ""))
    export = str((step.get("with") or {}).get("cache-to", ""))
    return "type=gha" in export and not export.startswith("${{ " + ON_MAIN + " && ")


def steps_using(workflow, action):
    """(job id, step) of every step of the parsed `workflow` that runs `action`."""
    return [
        (job_id, step)
        for job_id, job in workflow["jobs"].items()
        for step in job.get("steps", [])
        if str(step.get("uses", "")).partition("@")[0] == action
    ]


def saves_per_commit(step):
    """Whether a flatpak-builder step saves a cache no later commit can restore."""
    inputs = step.get("with") or {}
    # `cache` defaults to true, and any expression may turn it on.
    return "github.sha" in str(inputs.get("cache-key", "")) and str(inputs.get("cache", True)).lower() != "false"


def intolerant_exports(text):
    """(line number, line) of each GHA cache export a failed write would break."""
    return [
        (number, line.strip())
        for number, line in enumerate(text.splitlines(), start=1)
        if "cache-to:" in line and "type=gha" in line and "ignore-error=true" not in line
    ]


class GhaCacheExports(unittest.TestCase):
    def test_every_export_ignores_write_errors(self):
        paths = sorted(p for p in WORKFLOWS.iterdir() if p.suffix in (".yml", ".yaml"))
        self.assertTrue(paths, f"{WORKFLOWS} holds no workflows, so this check is vacuous")
        bad = [
            f"{path.relative_to(REPO_ROOT)}:{number}: {line}"
            for path in paths
            for number, line in intolerant_exports(path.read_text(encoding="utf-8"))
        ]
        self.assertEqual(bad, [], "add ignore-error=true to:\n" + "\n".join(bad))

    def test_the_scanner_flags_only_an_intolerant_export(self):
        text = (
            "cache-from: type=gha\n"
            "cache-to: type=gha,mode=max\n"
            "cache-to: type=gha,mode=max,ignore-error=true\n"
            "cache-to: type=inline\n"
        )
        self.assertEqual(intolerant_exports(text), [(2, "cache-to: type=gha,mode=max")])

    def test_render_labs_save_caches_only_from_main(self):
        for workflow, jobs in LAB_JOBS.items():
            parsed = yaml.safe_load((WORKFLOWS / workflow).read_text(encoding="utf-8"))
            for job in jobs:
                bad = [step["name"] for step in parsed["jobs"][job]["steps"] if saves_off_main(step)]
                with self.subTest(workflow=workflow, job=job):
                    self.assertEqual(bad, [], "restore here, and save only on main")

    def test_the_save_rule_tells_main_only_saves_apart(self):
        export = "type=gha,mode=max,ignore-error=true"
        for step, expected in (
            ({"uses": "actions/cache@v6"}, True),
            ({"uses": "actions/cache/restore@v6"}, False),
            ({"uses": "actions/cache/save@v6"}, True),
            ({"uses": "actions/cache/save@v6", "if": ON_MAIN}, False),
            ({"with": {"cache-to": export}}, True),
            ({"with": {"cache-to": "${{ " + ON_MAIN + f" && '{export}' || '' }}}}"}}, False),
        ):
            with self.subTest(step=step):
                self.assertEqual(saves_off_main(step), expected)

    def test_no_flatpak_cache_is_keyed_by_commit(self):
        seen, bad = 0, []
        for path in sorted(WORKFLOWS.glob("*.y*ml")):
            parsed = yaml.safe_load(path.read_text(encoding="utf-8"))
            for job_id, step in steps_using(parsed, "flatpak/flatpak-github-actions/flatpak-builder"):
                seen += 1
                if saves_per_commit(step):
                    bad.append(f"{path.name}: {job_id}")
        self.assertTrue(seen, "no flatpak-builder step found, so this check is vacuous")
        self.assertEqual(bad, [], "set cache: false, or drop github.sha from cache-key")

    def test_the_per_commit_rule(self):
        key = "app-${{ github.sha }}"
        for inputs, expected in (
            ({"cache-key": key}, True),
            ({"cache-key": key, "cache": "${{ github.event_name != 'pull_request' }}"}, True),
            ({"cache-key": key, "cache": False}, False),
            ({"cache-key": "app-${{ steps.tag.outputs.tag }}"}, False),
            ({}, False),
        ):
            with self.subTest(inputs=inputs):
                self.assertEqual(saves_per_commit({"with": inputs}), expected)

    def test_rust_caches_are_saved_only_from_main(self):
        for name in MAIN_ONLY_RUST_CACHES:
            parsed = yaml.safe_load((WORKFLOWS / name).read_text(encoding="utf-8"))
            steps = steps_using(parsed, "Swatinem/rust-cache")
            bad = [job_id for job_id, step in steps
                   if (step.get("with") or {}).get("save-if") != "${{ " + ON_MAIN + " }}"]
            with self.subTest(workflow=name):
                self.assertTrue(steps, "no rust-cache step, so this check is vacuous")
                self.assertEqual(bad, [], "add save-if for main only")

    def test_the_gui_image_build_exports_its_cache_only_from_main(self):
        parsed = yaml.safe_load((WORKFLOWS / "gui-container.yml").read_text(encoding="utf-8"))
        loads = [step for _, step in steps_using(parsed, "docker/build-push-action")
                 if step["with"].get("load")]
        self.assertEqual(len(loads), 1)
        self.assertFalse(saves_off_main(loads[0]))
        self.assertEqual(loads[0]["with"]["cache-from"], "type=gha")


if __name__ == "__main__":
    unittest.main()
