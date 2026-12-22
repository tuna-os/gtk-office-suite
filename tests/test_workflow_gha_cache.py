"""Every GitHub Actions cache export in a workflow tolerates a failed write.

When the org's Actions cache reaches its budget it turns read-only, and
buildx treats a failed `cache-to: type=gha` export as a failed build. That
stopped every Render parity lab job before it compared anything (#1553).
`ignore-error=true` keeps the image build going without the export.

`test_buildx_cache_export.py` pins the exports that exist today; this scans
every workflow, so an export added to a new file is held to the same rule.
"""

import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = REPO_ROOT / ".github" / "workflows"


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


if __name__ == "__main__":
    unittest.main()
