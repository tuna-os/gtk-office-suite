"""Every Rust cache has a shared key and is saved from main only (#3197).

Per-job keys multiply against the repository's 10 GB cache budget, and a
pull request that saves its own entry evicts main's.

Sharing a key is only safe between jobs that compile the same thing the same
way. rust-cache hashes the Rust environment into the entry's name, so jobs
that differ there leave two entries under one key. And it does not save again
after an exact hit, so a job that builds less than the others can fix an
incomplete entry until the lockfile changes.
"""

import glob
import os
import re
import unittest

import yaml

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MAIN_ONLY = "${{ github.ref == 'refs/heads/main' }}"
# The collab/** journeys also save from their own integration branches.
EXCEPTIONS = {
    "collab-letters-gui.yml": "${{ github.ref == 'refs/heads/main' || "
    "startsWith(github.ref, 'refs/heads/collab/') }}",
}


# The prefixes rust-cache hashes into its key.
HASHED_ENV = ("CARGO", "CC", "CFLAGS", "CXX", "CMAKE", "RUST")


def rust_cache_jobs():
    """Yield (workflow file, job id, workflow, job, cache step)."""
    for path in sorted(glob.glob(os.path.join(ROOT, ".github", "workflows", "*.yml"))):
        with open(path, encoding="utf-8") as f:
            workflow = yaml.safe_load(f)
        for job_id, job in workflow["jobs"].items():
            for step in job.get("steps", []):
                if step.get("uses", "").startswith("Swatinem/rust-cache@"):
                    yield os.path.basename(path), job_id, workflow, job, step


def rust_cache_steps():
    for name, job_id, _, _, step in rust_cache_jobs():
        yield name, job_id, step.get("with") or {}


def shared_keys():
    keys = {}
    for entry in rust_cache_jobs():
        key = (entry[4].get("with") or {}).get("shared-key")
        keys.setdefault(key, []).append(entry)
    return keys


def cache_environment(workflow, job, step):
    """What decides the entry a cache step reads and writes, lockfiles aside."""
    env = {}
    for scope in (workflow, job, step):
        env.update(scope.get("env") or {})
    toolchain = None
    for other in job["steps"]:
        if other.get("uses", "").startswith("dtolnay/rust-toolchain@"):
            toolchain = (other.get("with") or {}).get("toolchain")
            env.setdefault("CARGO_TERM_COLOR", "always")  # the action exports it
    env["CARGO_INCREMENTAL"] = 0  # rust-cache exports it before hashing
    return {
        "env": sorted((k, str(v)) for k, v in env.items()
                      if k.startswith(HASHED_ENV)),
        "toolchain": toolchain,
        "container": "container" in job,
        "workspaces": (step.get("with") or {}).get("workspaces", ".").split(),
    }


def cargo_commands(job):
    """The cargo compile commands written in a job's own run steps."""
    script = "\n".join(step.get("run", "") for step in job["steps"])
    found = re.findall(r"\bcargo (?:build|test|nextest run|clippy|run)\b[^\n|;&)]*",
                       script)
    return sorted({" ".join(c.replace("--locked", "").split()) for c in found})


def target_set(job):
    """The packages, features and profile of each of a job's cargo commands.

    Per command, not per job: cargo resolves features for the packages one
    command selects, so `-p a` and `-p b` can build a dependency two ways.
    """
    return {
        (tuple(sorted(set(re.findall(r" (?:-p|--package) ([\w-]+)", c)))),
         tuple(sorted(set(re.findall(r" --features ([\w,-]+)", c)))),
         " --release" in c)
        for c in cargo_commands(job)
    }


class RustCacheKeys(unittest.TestCase):
    def test_every_cache_has_a_shared_key(self):
        bad = [f"{name}: {job}" for name, job, args in rust_cache_steps()
               if not args.get("shared-key")]
        self.assertEqual(bad, [], "rust-cache without shared-key")

    def test_every_cache_is_saved_from_main_only(self):
        bad = [f"{name}: {job}" for name, job, args in rust_cache_steps()
               if args.get("save-if") != EXCEPTIONS.get(name, MAIN_ONLY)]
        self.assertEqual(bad, [], "rust-cache that does not restrict saving to main")

    def test_jobs_sharing_a_key_hash_the_same_environment(self):
        for key, entries in shared_keys().items():
            first, *others = entries
            for other in others:
                with self.subTest(key=key, job=f"{other[0]}: {other[1]}"):
                    self.assertEqual(cache_environment(*other[2:]),
                                     cache_environment(*first[2:]),
                                     f"differs from {first[0]}: {first[1]}")

    def test_jobs_sharing_a_root_workspace_key_compile_the_same_targets(self):
        for key, entries in shared_keys().items():
            if not str(key).startswith("rust-"):
                continue
            first, *others = entries
            for other in others:
                with self.subTest(key=key, job=f"{other[0]}: {other[1]}"):
                    self.assertEqual(cargo_commands(other[3]),
                                     cargo_commands(first[3]),
                                     f"differs from {first[0]}: {first[1]}")

    def test_jobs_sharing_any_other_key_compile_the_same_target_set(self):
        for key, entries in shared_keys().items():
            if str(key).startswith("rust-"):
                continue
            first, *others = entries
            for other in others:
                with self.subTest(key=key, job=f"{other[0]}: {other[1]}"):
                    self.assertEqual(target_set(other[3]), target_set(first[3]),
                                     f"differs from {first[0]}: {first[1]}")

    def test_a_shared_key_is_never_filled_by_one_matrix_leg_alone(self):
        for name, job_id, _, job, step in rust_cache_jobs():
            apps = (job.get("strategy", {}).get("matrix") or {})
            if not isinstance(apps, dict) or "app" not in apps:
                continue
            with self.subTest(job=f"{name}: {job_id}"):
                for command in cargo_commands(job):
                    self.assertNotRegex(command, r"matrix\.app|\$\{?APP")

    def test_spike_jobs_with_one_target_set_share_a_key(self):
        keys = {}
        for name, job_id, workflow, job, step in rust_cache_jobs():
            targets = target_set(job)
            if name != "collab-spike.yml" or not targets:
                continue
            target = (str(cache_environment(workflow, job, step)),
                      tuple(sorted(targets)))
            keys.setdefault(target, set()).add(step["with"]["shared-key"])
        split = sorted(sorted(v) for v in keys.values() if len(v) > 1)
        self.assertEqual(split, [], "one target set under several keys")


if __name__ == "__main__":
    unittest.main()
