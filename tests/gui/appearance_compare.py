# SPDX-License-Identifier: GPL-3.0-or-later
"""Pixel comparison checks for the cross-suite appearance journey (#2840).

Each app is screenshotted in a baseline state (light, blue accent, 1.0 text
scale) and after toggling each desktop setting (`color-scheme`, `accent-color`,
`text-scaling-factor`, and `high-contrast` when supported). Rather than golden
images that break on font or runtime updates, these assertions verify that
each setting produces the expected directional visual change on screen so a
deliberate break (e.g. ignoring accent or dark mode) fails the journey.
"""

from __future__ import annotations

import json
import os
from typing import Any

TOLERANCE = 32
STATES = ("baseline", "dark", "accent", "text-scale", "high-contrast")
APPS = ("letters", "tables", "decks", "lifafa", "mandelbrot")


def _load_rgb(path_or_img: Any):
    from PIL import Image

    if isinstance(path_or_img, str) or isinstance(path_or_img, os.PathLike):
        return Image.open(path_or_img).convert("RGB")
    return path_or_img.convert("RGB")


def _mean_luma(img) -> float:
    luma = img.convert("L")
    hist = luma.histogram()
    total = img.width * img.height
    if total == 0:
        return 0.0
    return sum(i * count for i, count in enumerate(hist)) / total


def diff_stats(
    before_src: Any,
    after_src: Any,
    diff_path: str | None = None,
    tolerance: int = TOLERANCE,
) -> dict[str, Any]:
    """Compare two screenshots and optionally write a red-highlighted diff PNG."""
    from PIL import Image, ImageChops

    before = _load_rgb(before_src)
    after = _load_rgb(after_src)
    if before.size != after.size:
        raise ValueError(f"size mismatch: {before.size} != {after.size}")

    diff = ImageChops.difference(before, after)
    r, g, b = diff.split()
    worst = ImageChops.lighter(ImageChops.lighter(r, g), b)
    mask = worst.point(lambda v: 255 if v > tolerance else 0)
    # Use histogram on binary mask (0 or 255) for O(256) counting instead of
    # iterating millions of pixels in Python.
    changed_pixels = mask.histogram()[255]
    total_pixels = before.width * before.height
    changed_fraction = changed_pixels / total_pixels if total_pixels else 0.0

    result: dict[str, Any] = {
        "changed_pixels": changed_pixels,
        "total_pixels": total_pixels,
        "changed_fraction": round(changed_fraction, 6),
        "luma_before": round(_mean_luma(before), 2),
        "luma_after": round(_mean_luma(after), 2),
    }
    if diff_path is not None:
        os.makedirs(os.path.dirname(diff_path), exist_ok=True)
        faded = Image.blend(after, Image.new("RGB", after.size, (255, 255, 255)), 0.7)
        if changed_pixels:
            faded.paste((255, 0, 0), mask=mask)
        faded.save(diff_path)
        result["diff"] = diff_path
    return result


def check_dark_mode(
    baseline_src: Any,
    dark_src: Any,
    diff_path: str | None = None,
    min_changed_fraction: float = 0.05,
    min_luma_drop: float = 25.0,
) -> dict[str, Any]:
    """Verify toggling `prefer-dark` visibly darkens the window."""
    stats = diff_stats(baseline_src, dark_src, diff_path=diff_path)
    luma_drop = round(stats["luma_before"] - stats["luma_after"], 2)
    ok = luma_drop >= min_luma_drop and stats["changed_fraction"] >= min_changed_fraction
    return {
        **stats,
        "ok": ok,
        "luma_drop": luma_drop,
        "message": (
            f"luma {stats['luma_before']}->{stats['luma_after']} (drop {luma_drop}), "
            f"{stats['changed_fraction']:.2%} pixels changed"
        ),
    }


def check_accent_change(
    baseline_src: Any,
    accent_src: Any,
    diff_path: str | None = None,
    min_shifted_pixels: int = 100,
    channel_margin: int = 25,
) -> dict[str, Any]:
    """Verify switching desktop `accent-color` from blue to orange shifts blue
    accent pixels to warm orange pixels."""
    before = _load_rgb(baseline_src)
    after = _load_rgb(accent_src)
    stats = diff_stats(before, after, diff_path=diff_path)

    # Compare RGB bytes directly for fast pixel counting across 1280x800 frames.
    b_bytes = before.tobytes()
    a_bytes = after.tobytes()
    shifted = 0
    for i in range(0, len(b_bytes), 3):
        r1, b1 = b_bytes[i], b_bytes[i + 2]
        if b1 - r1 < channel_margin:
            continue
        r2, b2 = a_bytes[i], a_bytes[i + 2]
        if r2 - b2 >= channel_margin:
            shifted += 1

    ok = shifted >= min_shifted_pixels
    return {
        **stats,
        "ok": ok,
        "shifted_pixels": shifted,
        "message": (
            f"{shifted} blue->orange accent pixels (min {min_shifted_pixels}), "
            f"{stats['changed_fraction']:.2%} pixels changed"
        ),
    }


def check_text_scale(
    baseline_src: Any,
    scaled_src: Any,
    diff_path: str | None = None,
    min_changed_fraction: float = 0.004,
) -> dict[str, Any]:
    """Verify raising `text-scaling-factor` visibly resizes UI text."""
    stats = diff_stats(baseline_src, scaled_src, diff_path=diff_path)
    ok = stats["changed_fraction"] >= min_changed_fraction
    return {
        **stats,
        "ok": ok,
        "message": (
            f"{stats['changed_fraction']:.2%} pixels changed "
            f"(min {min_changed_fraction:.2%})"
        ),
    }


def check_high_contrast(
    baseline_src: Any,
    hc_src: Any,
    diff_path: str | None = None,
    min_changed_fraction: float = 0.001,
) -> dict[str, Any]:
    """Check whether `high-contrast` produces visible contrast/border changes."""
    stats = diff_stats(baseline_src, hc_src, diff_path=diff_path)
    supported = stats["changed_fraction"] >= min_changed_fraction
    return {
        **stats,
        "ok": supported,
        "supported": supported,
        "message": (
            f"{stats['changed_fraction']:.2%} pixels changed "
            f"(min {min_changed_fraction:.2%})"
        ),
    }


def write_report(out_dir: str, results: dict[str, dict[str, dict[str, Any]]]) -> list[tuple[str, str, dict[str, Any]]]:
    """Write `report.json` and `report.md`; return failed `(app, state, res)` entries."""
    os.makedirs(out_dir, exist_ok=True)
    with open(os.path.join(out_dir, "report.json"), "w", encoding="utf-8") as f:
        json.dump(results, f, indent=2, sort_keys=True)

    failed = [
        (app, state, res)
        for app, states in results.items()
        for state, res in states.items()
        if not res.get("ok") and not res.get("gap_noted")
    ]
    lines = ["# Appearance Journey Report", ""]
    lines.append("| App | State | Verdict | Details |")
    lines.append("| --- | --- | --- | --- |")
    for app, states in results.items():
        for state, res in states.items():
            if res.get("ok"):
                verdict = "PASS"
            elif res.get("gap_noted"):
                verdict = "GAP"
            else:
                verdict = "FAIL"
            lines.append(f"| {app} | {state} | {verdict} | {res.get('message', '')} |")

    with open(os.path.join(out_dir, "report.md"), "w", encoding="utf-8") as f:
        f.write("\n".join(lines) + "\n")
    return failed
