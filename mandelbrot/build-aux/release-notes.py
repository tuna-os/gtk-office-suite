#!/usr/bin/env python3
"""Release metadata for the GitHub Release of a Mandelbrot version.

Usage:
  release-notes.py type VERSION
      Print the AppStream release type (`stable`, `development`, ...).
  release-notes.py notes VERSION TAG [ARCH=DIGEST ...]
      Print the release notes as Markdown.

Both read the matching <release> entry of the AppStream metainfo, which
RELEASING.md requires for every release, so the GitHub Release and the app's
own release notes cannot drift apart. Given digests, the notes also list the OCI
images published for TAG with them; without any, as while the registry push is
off, they have no such section. A missing entry is an error.
"""

import sys
import textwrap
import xml.etree.ElementTree as ET
from pathlib import Path

METAINFO = (
    Path(__file__).resolve().parent.parent / "data" / "org.tunaos.mandelbrot.metainfo.xml.in.in"
)
IMAGE = "ghcr.io/tuna-os/mandelbrot"

NOTES = textwrap.dedent(
    """\
    {description}

    ## Install

    Install Mandelbrot from [FlatPark](https://flatpark.org), which `flatpak update` follows. A new
    release reaches FlatPark after a tester there has passed it. It needs the GNOME runtime from
    [Flathub](https://flathub.org/setup).

    ```sh
    flatpak remote-add --if-not-exists flatpark https://dl.flatpark.org/flatpark.flatpakrepo
    flatpak install flatpark org.tunaos.mandelbrot
    ```

    Or download the `.flatpak` file for your architecture from this release and install it.

    ```sh
    flatpak install --user ./org.tunaos.mandelbrot-$(uname -m).flatpak
    ```

    **Installed from the old `tuna-os` Flatpak remote?** That remote no longer gets updates, so
    `flatpak update` does not bring this release. Remove that install first with
    `flatpak uninstall org.tunaos.mandelbrot` (your data in `~/.var/app/org.tunaos.mandelbrot`
    stays), then install it as above.

    An install from the file does not update itself.
    """
)

OCI_IMAGES = textwrap.dedent(
    """\
    ## OCI images

    The Flatpak is also published as OCI images; each digest identifies the exact image built
    from this tag.

    | Architecture | Tag | Pinned by digest |
    | --- | --- | --- |
    {rows}
    """
)


def find_release(version: str) -> ET.Element:
    releases = ET.parse(METAINFO).getroot().find("releases")
    for release in releases if releases is not None else ():
        if release.get("version") == version:
            return release
    sys.exit(f'error: no <release version="{version}"> entry in {METAINFO.name}')


def text_of(element: ET.Element) -> str:
    return " ".join("".join(element.itertext()).split())


def description_markdown(release: ET.Element) -> str:
    description = release.find("description")
    if description is None:
        return ""
    blocks = []
    for child in description:
        if child.tag == "p":
            blocks.append(text_of(child))
        elif child.tag in ("ul", "ol"):
            blocks.append("\n".join(f"* {text_of(item)}" for item in child if item.tag == "li"))
    return "\n\n".join(blocks)


def main(args: list[str]) -> None:
    if len(args) == 2 and args[0] == "type":
        print(find_release(args[1]).get("type", "stable"))
    elif len(args) >= 3 and args[0] == "notes":
        version, tag, *pairs = args[1:]
        rows = []
        for pair in pairs:
            arch, sep, digest = pair.partition("=")
            if not sep or not digest.startswith("sha256:"):
                sys.exit(f"error: expected ARCH=sha256:..., got {pair!r}")
            rows.append(f"| {arch} | `{IMAGE}:{tag}-{arch}` | `{IMAGE}@{digest}` |")
        description = description_markdown(find_release(version))
        notes = NOTES.format(description=description)
        if rows:
            notes += "\n" + OCI_IMAGES.format(rows="\n".join(rows))
        print(notes)
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main(sys.argv[1:])
