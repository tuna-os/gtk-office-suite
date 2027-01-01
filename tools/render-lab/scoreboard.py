"""The pixel scoreboard table (pixel_diff.py --scoreboard), apart from the
scoring so check_shards.py can rebuild it without numpy or PIL."""


def rows(board):
    """The entries of a scoreboard() table, by document: what a published
    board says about a document this run did not render. The scores are the
    table's, rounded."""
    out = {}
    for line in board.splitlines():
        cells = [c.strip() for c in line.strip().strip("|").split("|")]
        if len(cells) < 6 or not cells[0].isdigit():
            continue
        ours, lo = cells[-1].split()[0].split("/")
        out[cells[1].strip("`")] = {
            "score": float(cells[2]), "band": float(cells[-3]), "first_page": float(cells[-2]),
            "pages_ours": int(ours), "pages_lo": int(lo),
        }
    return out


def scoreboard(report, title, previous=None, limit=None):
    """The report as a Markdown table, worst document first: the work queue.
    `previous` ({fixture: score}) adds each score's change since."""
    rows = sorted(report.items(), key=lambda kv: (-kv[1]["score"], kv[0]))
    n = len(rows)
    identical = sum(1 for _, r in rows if r["score"] < 0.005)
    mean = sum(r["score"] for _, r in rows) / n if rows else 0.0
    out = [
        f"### {title}",
        "",
        f"{n} documents; mean pixel miss **{mean:.3f}**; {identical} match LibreOffice to the pixel (< 0.005). "
        "Worst first: fix from the top.",
        "",
        "Pixel miss: ink in one render with no ink within 1 px in the other, over all ink, per page, "
        "averaged over the pages (a missing or extra page counts 1.0). Within lines: the same with each "
        "line band free to slide 40 px, so it shows what differs inside lines, however far an earlier "
        "miss pushed them; the gap between the two is vertical drift.",
        "",
        "| # | Document | Pixel miss |" + (" Change |" if previous is not None else "") + " Within lines | Page 1 | Pages (ours/LO) |",
        "|---:|---|---:|" + ("---:|" if previous is not None else "") + "---:|---:|---|",
    ]
    for i, (name, r) in enumerate(rows[:limit] if limit else rows, 1):
        change = ""
        if previous is not None:
            was = previous.get(name)
            change = " new |" if was is None else f" {r['score'] - was:+.3f} |" if abs(r["score"] - was) >= 0.005 else " = |"
        pages = f"{r['pages_ours']}/{r['pages_lo']}" + ("" if r["pages_ours"] == r["pages_lo"] else " ⚠")
        out.append(f"| {i} | `{name}` | {r['score']:.3f} |{change} {r['band']:.3f} | {r['first_page']:.3f} | {pages} |")
    if limit and n > limit:
        out.append(f"| | … {n - limit} more, all below {rows[limit - 1][1]['score']:.3f} | | | | |")
    return "\n".join(out) + "\n"
