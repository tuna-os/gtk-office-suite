#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Make a copy of lifafa/ build on its own, with the suite's shared crates.

    fork/with-suite-common.py <lifafa tree>

Lifafa links `suite-common` (INTEGRATION-PLAN C1) by the path
`../suite-common`, a sibling directory in gtk-office-suite. A Flatpak build
copies only the app's own tree into the sandbox, so that path does not exist
there (docs/CUTOVER-LIFAFA-MANDELBROT.md, step 2). This copies
`suite-common` and `suite-common-core` into the tree and points Lifafa at the
copies, in the throwaway checkout a release builds from; the repository's
own Cargo.toml is never touched.

The copies are excluded from Lifafa's workspace, so their dev-dependencies
stay out of Cargo.lock and `--locked` still holds; and the root workspace's
`{ workspace = true }` dependencies they inherit are written out, since the
root workspace is not in the copy. Lifafa's Cargo.lock already lists every
crate they use, so the vendored cargo-sources.json made from it covers them.

Files the crates embed from outside their own directories with
`include_str!` or `include_bytes!` (suite-common's About reads the office
apps' metainfo from `../../flatpak/`) are copied to the same place relative
to the tree, so those paths resolve in the copy as they do in the suite.

The suite's shared settings schema, `org.tunaos.suite` (the welcome's
"shown" flag among them), is copied in too, and the app module of the
Flatpak manifest installs and compiles it as Letters, Tables and Decks do.
Without it the welcome Lifafa calls is silent in the Flatpak (#2848). The
manifest is upstream's file, but this edits the throwaway copy only, so
it is no new upstream touchpoint.
"""

import re
import shutil
import sys
import tomllib
from pathlib import Path

CRATES = ("suite-common", "suite-common-core")
SUITE_SCHEMA = Path("flatpak/org.tunaos.suite.gschema.xml")
FLATPAK_MANIFEST = "co.hyprlab.Hylki.yml"
# The app module's binary install, which the schema lines follow.
APP_INSTALL = "      - install -Dm755 target/release/hylki /app/bin/hylki\n"
SCHEMA_LINES = (
    f"      - install -Dm644 {SUITE_SCHEMA} /app/share/glib-2.0/schemas/{SUITE_SCHEMA.name}\n"
    "      - glib-compile-schemas /app/share/glib-2.0/schemas/\n"
)
INCLUDE = re.compile(r'include_(?:str|bytes)!\(\s*"([^"]+)"\s*\)')


def fail(message: str) -> None:
    sys.exit(f"with-suite-common: {message}")


def render_lints(workspace_lints: dict) -> str:
    """The root workspace's `[workspace.lints]`, as a crate's own `[lints]`."""
    tables = []
    for tool, lints in workspace_lints.items():
        lines = [f"[lints.{tool}]"]
        for name, level in lints.items():
            if isinstance(level, dict):
                inner = ", ".join(
                    f'{k} = "{v}"' if isinstance(v, str) else f"{k} = {v}" for k, v in level.items()
                )
                lines.append(f"{name} = {{ {inner} }}")
            else:
                lines.append(f'{name} = "{level}"')
        tables.append("\n".join(lines))
    return "\n\n".join(tables)


def inline_workspace_deps(manifest: Path, workspace_deps: dict, workspace_lints: dict) -> None:
    """Replace `name = { workspace = true }` with the root workspace's spec,
    and `[lints] workspace = true` with the root workspace's lints."""
    text = manifest.read_text()
    if re.search(r"^\[lints\]\nworkspace = true$", text, flags=re.M):
        if not workspace_lints:
            fail(f"{manifest}: inherits lints from the workspace, which defines none")
        text = re.sub(
            r"^\[lints\]\nworkspace = true$",
            lambda _: render_lints(workspace_lints),
            text,
            count=1,
            flags=re.M,
        )

    def spec(match: re.Match) -> str:
        name = match.group(1)
        if name not in workspace_deps:
            fail(f"{manifest}: {name} inherits from the workspace, which does not define it")
        value = workspace_deps[name]
        if isinstance(value, str):
            return f'{name} = "{value}"'
        parts = []
        for key, item in value.items():
            if isinstance(item, list):
                rendered = "[" + ", ".join(f'"{v}"' for v in item) + "]"
            elif isinstance(item, bool):
                rendered = "true" if item else "false"
            else:
                rendered = f'"{item}"'
            parts.append(f"{key} = {rendered}")
        return f"{name} = {{ {', '.join(parts)} }}"

    text = re.sub(r"^([A-Za-z0-9_-]+) = \{ workspace = true \}$", spec, text, flags=re.M)
    if re.search(r"workspace\s*=\s*true|\.workspace\s*=", text):
        fail(f"{manifest}: an inherited key is left that this script does not write out")
    manifest.write_text(text)


def bring_out_of_crate_includes(suite: Path, tree: Path) -> list[Path]:
    """Copy what the crates embed from outside themselves into the tree."""
    crates = [(suite / crate).resolve() for crate in CRATES]
    copied = []
    for crate in crates:
        for source in sorted(crate.rglob("*.rs")):
            if "target" in source.relative_to(crate).parts:
                continue
            for literal in INCLUDE.findall(source.read_text()):
                target = (source.parent / literal).resolve()
                if any(target.is_relative_to(c) for c in crates):
                    continue
                if not target.is_relative_to(suite):
                    fail(f"{source}: includes {literal}, outside the suite")
                if not target.is_file():
                    fail(f"{source}: includes {literal}, which does not exist")
                dest = tree / target.relative_to(suite)
                if dest.exists() and dest.read_bytes() != target.read_bytes():
                    fail(f"{dest}: already in the tree and differs from {target}")
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(target, dest)
                copied.append(dest)
    return copied


def install_suite_schema(suite: Path, tree: Path) -> None:
    """Copy the shared schema into the tree and have the Flatpak install it."""
    source = suite / SUITE_SCHEMA
    if not source.is_file():
        fail(f"{source}: not found")
    dest = tree / SUITE_SCHEMA
    dest.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, dest)
    manifest = tree / FLATPAK_MANIFEST
    if not manifest.is_file():
        fail(f"{manifest}: not found")
    text = manifest.read_text()
    if SCHEMA_LINES in text:
        return
    if text.count(APP_INSTALL) != 1:
        fail(f"{manifest}: expected one `{APP_INSTALL.strip()}` to install the schema after")
    manifest.write_text(text.replace(APP_INSTALL, APP_INSTALL + SCHEMA_LINES))


def main() -> None:
    if len(sys.argv) != 2:
        fail("usage: with-suite-common.py <lifafa tree>")
    tree = Path(sys.argv[1]).resolve()
    suite = tree.parent
    root_manifest = suite / "Cargo.toml"
    if not root_manifest.is_file():
        fail(f"{root_manifest}: not found; run this on lifafa/ inside gtk-office-suite")
    workspace = tomllib.loads(root_manifest.read_text()).get("workspace", {})
    workspace_deps = workspace.get("dependencies", {})
    workspace_lints = workspace.get("lints", {})

    for crate in CRATES:
        source, dest = suite / crate, tree / crate
        if not source.is_dir():
            fail(f"{source}: not found")
        if dest.exists():
            shutil.rmtree(dest)
        shutil.copytree(source, dest, ignore=shutil.ignore_patterns("target"))
        inline_workspace_deps(dest / "Cargo.toml", workspace_deps, workspace_lints)
    bring_out_of_crate_includes(suite.resolve(), tree)
    install_suite_schema(suite, tree)

    manifest = tree / "Cargo.toml"
    text = manifest.read_text()
    # suite-common always; suite-common-core too where Lifafa uses its
    # GTK-free models directly.
    text, n = re.subn(r'^(suite-common(?:-core)?) = \{ path = "\.\./\1" \}$',
                      r'\1 = { path = "\1" }', text, flags=re.M)
    if not re.search(r'^suite-common = \{ path = "suite-common" \}$', text, flags=re.M):
        fail(f'{manifest}: expected `suite-common = {{ path = "../suite-common" }}`')
    exclude = ", ".join(f'"{c}"' for c in CRATES)
    text, n = re.subn(r"^\[workspace\]$", f"[workspace]\nexclude = [{exclude}]", text, count=1, flags=re.M)
    if n != 1:
        fail(f"{manifest}: expected a `[workspace]` table")
    manifest.write_text(text)
    print(f"with-suite-common: {tree} now carries {', '.join(CRATES)}")


if __name__ == "__main__":
    main()
