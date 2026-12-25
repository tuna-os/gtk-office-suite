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


def saves_off_main(step):
    """Whether `step` can write an Actions cache from a ref other than main."""
    action = str(step.get("uses", "")).partition("@")[0]
    if action == "actions/cache":  # its post step saves, on any ref
        return True
    if action == "actions/cache/save":
        return ON_MAIN not in str(step.get("if", ""))
    export = str((step.get("with") or {}).get("cache-to", ""))
    return "type=gha" in export and not export.startswith("${{ " + ON_MAIN + " && ")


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


if __name__ == "__main__":
    unittest.main()
