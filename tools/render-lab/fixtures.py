#!/usr/bin/env python3
"""Generate the render-parity fixture corpus: one small document per
visual feature.

One feature per file is the point. When "bold" regresses, the report says
"letters/bold is red", not "the quarterly report is 3% different". Each
fixture is written by python-docx / openpyxl / python-pptx (independent of
our own writers, so our reader is exercised on foreign input) and listed in
manifest.json with the app, the feature id, and a one-line statement of
what must be visible on screen.

Usage: fixtures.py <out-dir> [--shard I/N]
"""

import argparse
import json
import os
import re
import shutil
import sys
import zipfile

from PIL import Image, ImageDraw

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from fetch_real_corpus import parse_shard  # noqa: E402
from shards import fixture_shard  # noqa: E402

OUT = sys.argv[1] if len(sys.argv) > 1 else "render-lab-out/fixtures"
MANIFEST = []

# Fixtures that cannot go green until a Phase 1 architecture item exists
# (docs/RENDER-PARITY-ROADMAP.md). Their issues are labelled blocked so
# agents pick unblocked work first instead of hacking around the gap.
# Empty: every Phase 1 item (Letters page layout, Tables cell-style model,
# Decks shape-style model) has landed, so no fixture waits on one.
NEEDS = {}


# Fixtures whose own PDF export is pixel-compared against LibreOffice's PDF
# of the same file (docs/EXPORT-PARITY-SPEC.md). Opt-in, starting small:
# fixtures with green screenshot baselines, so an export diff measures the
# exporter and not the on-screen renderer. xlsx stays out of scope apart
# from the docs/TABLES-EXPORT-PARITY.md carve-out (spreadsheets are not a
# published rendered artifact).
#
# Tables opt-ins (all three are Tier A and Tier B green, and measure green
# on export too). The earlier NOTE claiming Calc prints black gridlines
# whenever it prints headings was wrong: the values fixture rendered
# through LibreOffice prints headings + numbers with no gridlines,
# matching the hook's show_gridlines=false output. Measured export
# verdicts (run-export.sh --app tables): values SSIM 0.942, merged 0.968,
# frozen 0.908; words 1.0 and lost_lines 0 throughout, scales within the
# 0.10 tables budget — an earlier amber read proved stale on re-measure.
EXPORT = {
    "letters/plain-paragraph",
    "letters/toc",
    "letters/char-emphasis",
    "letters/headings",
    "letters/font-families",
    "letters/font-sizes",
    "letters/text-color",
    "letters/super-subscript",
    "letters/alignment",
    "decks/autofit",
    "decks/title-layout",
    "decks/bullets",
    "decks/text-styles",
    "decks/shapes",
    "decks/image",
    "letters/bullet-list",
    "letters/numbered-list",
    "letters/columns",
    "decks/background",
    "decks/rotation",
    "decks/table",
    "letters/header-footer",
    "letters/page-numbers",
    "letters/highlight",
    "letters/image",
    "letters/indents",
    "letters/line-spacing",
    "letters/paragraph-spacing",
    "letters/page-margins",
    "letters/landscape",
    "letters/page-break",
    "letters/pagination",
    "letters/footnotes",
    "letters/footnote-continued",
    "letters/nested-list",
    "tables/values",
    "tables/merged",
    "tables/frozen",
    "tables/alignment",
    "tables/borders",
    "tables/cell-fonts",
    "tables/fills",
    "tables/col-row-size",
    "tables/chart",
    "tables/chart-area",
    "tables/chart-line",
    "tables/chart-pie",
    "tables/chart-scatter",
    "tables/conditional",
}
# NOTE (tables/chart-pie): both-green on screenshots; its export sat in the
# amber band on Tesseract exact-match noise, not an exporter gap — the Q4
# legend glyph OCRs as "ma" in LibreOffice's PDF vs "mq4" in ours (pixels
# equivalent). "ma" is in no text layer, so the scorer now leaves it out
# (compare.mark_printed) and the export is green, as the letters ones
# below are.
#
# NOTE (letters/nested-list #1127, letters/super-subscript #1115): their
# export pixels always agreed with LibreOffice's (SSIM 0.9992 / 1.0000, 4x
# crops identical); word recall alone ambered them, on reads of the
# reference that LibreOffice never printed (a bullet read as "e", H2O read
# as "ho"). The scorer now leaves out such reads, checked against the
# reference's own text layer, where nothing on our side matches them
# (compare.mark_printed, match_words), so they score green on what both
# sides print. No threshold or geometry changed for it.


def strip_custom_height(path, rows):
    """Drop customHeight="1" from the given rows of sheet1.xml in an xlsx.

    openpyxl always writes customHeight when a row height is set; real
    workbooks often carry ht without it."""
    tmp = path + ".tmp"
    with zipfile.ZipFile(path) as zin, zipfile.ZipFile(tmp, "w", zipfile.ZIP_DEFLATED) as zout:
        for item in zin.infolist():
            data = zin.read(item.filename)
            if item.filename == "xl/worksheets/sheet1.xml":
                xml = data.decode("utf-8")
                for r in rows:
                    xml = re.sub(
                        r'(<row\b[^>]*\br="%d"[^>]*?)\s+customHeight="1"' % r,
                        r"\1", xml)
                data = xml.encode("utf-8")
            zout.writestr(item, data)
    shutil.move(tmp, path)


def add(app, feature, path, expect):
    entry = {
        "app": app,
        "feature": feature,
        "file": os.path.relpath(path, OUT),
        "expect": expect,
        "needs": NEEDS.get(f"{app}/{feature}"),
    }
    if f"{app}/{feature}" in EXPORT:
        entry["export"] = True
    MANIFEST.append(entry)


def test_image(path):
    """A 200x120 image with hard edges and distinct colors, so its position
    and scale are measurable in a screenshot."""
    img = Image.new("RGB", (200, 120), "white")
    d = ImageDraw.Draw(img)
    d.rectangle([0, 0, 99, 59], fill=(220, 40, 40))
    d.rectangle([100, 0, 199, 59], fill=(40, 160, 60))
    d.rectangle([0, 60, 99, 119], fill=(40, 80, 220))
    d.rectangle([100, 60, 199, 119], fill=(240, 200, 30))
    img.save(path)
    return path


# ── Tables (xlsx) ─────────────────────────────────────────────────────────
def tables(img=None):
    from openpyxl import Workbook
    from openpyxl.drawing.image import Image as SheetImage
    from openpyxl.drawing.spreadsheet_drawing import AnchorMarker, TwoCellAnchor
    from openpyxl.formatting.rule import CellIsRule
    from openpyxl.styles import Alignment, Border, Font, PatternFill, Side
    from datetime import datetime
    from openpyxl.utils import get_column_letter

    d = os.path.join(OUT, "tables")
    os.makedirs(d, exist_ok=True)

    def book():
        wb = Workbook()
        return wb, wb.active

    def save(wb, name, expect, *, headings=True, post=None):
        # Print headings so LibreOffice's PDF shows the same cells as our
        # grid, but not gridlines: they are view furniture, which Calc
        # prints black and screens draw faint, and a printed gridline hides
        # a thin cell border drawn on top of it. capture.py turns Tables'
        # "Show gridlines" off to match, so both sides show the cells'
        # own borders, fills and text.
        for sheet in wb.worksheets:
            sheet.print_options.gridLines = False
            sheet.print_options.headings = headings
        path = os.path.join(d, f"{name}.xlsx")
        wb.save(path)
        if post:
            post(path)
        add("tables", name, path, expect)

    wb, ws = book()
    for r in range(1, 6):
        for c in range(1, 5):
            ws.cell(r, c, r * 10 + c)
    save(wb, "values", "A 5x4 block of integers, right-aligned in their cells")

    # The SFI26 real document (#1339) starts with a column about 36.7 cm
    # wide, wider than both a printed page and the app viewport, and does
    # not print headings. Reduce that geometry independently of its styles,
    # links and other sheets. In particular, the printed page and screen
    # expose different portions of the column: stretching one to the other
    # in compare.align is not a measurement of the grid's scale.
    wb, ws = book()
    ws.column_dimensions["A"].width = 200
    for i in range(1, 21):
        ws.cell(i, 1, f"Row {i:02d}: a very wide column continues beyond the printed page and beyond the visible grid viewport. "
                      "The remaining text is deliberately long enough to reach both edges, even with a narrow font. "
                      "Each view exposes only part of this line of text.")
    save(wb, "wide-column-no-headings",
         "One extra-wide column of text without printed headings, clipped by the page and viewport", headings=False)

    # Reduced from the missing NHS logo in real-nbs-chis-kpi-submission-template
    # (#1337). Keep its twoCellAnchor/editAs=oneCell picture relationship,
    # without the real workbook's print scaling, merges or rich text.
    wb, ws = book()
    for col in "ABCD":
        ws.column_dimensions[col].width = 14
    for row in range(1, 9):
        ws.row_dimensions[row].height = 18
    ws["A1"] = "Worksheet picture"
    ws["D8"] = "End"
    picture = SheetImage(img or test_image(os.path.join(d, "worksheet-image.png")))
    picture.anchor = TwoCellAnchor(
        editAs="oneCell",
        _from=AnchorMarker(col=1, row=1),
        to=AnchorMarker(col=3, row=6),
    )
    ws.add_image(picture)
    save(
        wb, "worksheet-image",
        "A red/green/blue/yellow four-quadrant picture anchored from B2 to D7, "
        "between the Worksheet picture and End labels",
    )

    wb, ws = book()
    # Reduced from real-nbs-chis-kpi-submission-template (#1337): rows with a
    # stored ht but no customHeight attribute. Calc re-fits such single-line
    # rows to the default height instead of honouring ht, so this guards
    # that Tables does the same; it is not the cause of that document's delta.
    ws.sheet_format.defaultRowHeight = 12.75
    for col in "ABC":
        ws.column_dimensions[col].width = 20
    for row in range(1, 11):
        ws.cell(row, 1, "End" if row == 10 else f"Row {row}").font = Font(size=10)
    for row, ht in ((2, 15), (4, 20.25), (6, 14.25), (8, 30.95)):
        ws.row_dimensions[row].height = ht
    save(wb, "row-height-without-custom-height",
         "Rows 2/4/6 store 15/20.25/14.25pt heights without customHeight and "
         "are re-fitted to the 12.75pt default like any single-line row; "
         "row 8 is a customHeight 30.95pt row; End in A10 sits below them",
         post=lambda p: strip_custom_height(p, (2, 4, 6)))

    wb, ws = book()
    # Reduced from the Planning Inspectorate workbook (#1328): blank rows
    # have no <row> element and must inherit sheetFormatPr's height.
    ws.sheet_format.defaultRowHeight = 14.5
    for row, text in ((1, "Heading"), (4, "Notes"), (7, "Other information"),
                      (11, "Contacts")):
        ws.cell(row, 1, text)
    ws.column_dimensions["A"].width = 28
    ws.row_dimensions[7].height = 36
    save(wb, "default-row-height",
         "14.5pt default rows, including blank rows; row 7 overrides with 36pt")

    wb, ws = book()
    # Reduced from the Planning Inspectorate workbook (#1328): an underlined
    # hyperlink (no wrap, left aligned, column B narrower than the text,
    # C onward empty) on an unheaded sheet, with short labels above.
    ws.sheet_format.defaultRowHeight = 14.5
    ws.column_dimensions["A"].width = 40
    ws.column_dimensions["B"].width = 18
    for row, text in ((1, "Heading"), (4, "Notes"), (7, "Other information"),
                      (10, "Contacts")):
        ws.cell(row, 1, text)
    # Much wider than column B, so it runs past the used range, but ending
    # well inside the printed page: a link the page edge cuts leaves part of
    # a word that OCR reads differently on each side. Its underline must also
    # stay under half the printed width (column A sets that), or compare.py
    # takes it for a cell border and leaves our headings in the compared
    # image. Keep B the last used column: a cell further right would print
    # those columns whether or not the link's overflow is counted.
    url = "https://www.gov.uk/government/planning"
    # Two rows of it: one link's colour is right at the 0.3% of the image
    # that compare.py needs before it counts a colour.
    for row in (11, 12):
        c = ws.cell(row, 2, url)
        c.hyperlink = url
        c.font = Font(color="0563C1", underline="single")
    save(wb, "hyperlink-overflow-unheaded",
         "Long underlined hyperlinks in B11 and B12, wider than column B with empty cells to their right, on an unheaded sheet",
         headings=False)

    # Reduced from Hampshire Public Review: additional postcodes (#1347):
    # a 251-row, 2-column unheaded list of postcodes and premises counts
    # paginates across 6 portrait A4 pages in LibreOffice Calc when headings
    # are disabled (print_options.headings = False), while Tables captures
    # the continuous unpaginated on-screen grid. In compare.py, without
    # printed heading boxes, lo_cell_box(ref) returns None, align() does not
    # crop Tables' header bands (ox=40, oy=20), and candidate page picking
    # selects page 1 only (50 rows), squashing 73 on-screen rows onto 50 rows.
    wb, ws = book()
    ws["A1"] = "Postcode"
    ws["B1"] = "No of Premises Impacted"
    ws.column_dimensions["A"].width = 15
    ws.column_dimensions["B"].width = 25
    sample_postcodes = [
        "SO31 1FD", "PO15 7QR", "PO15 7QS", "PO15 7RP", "SO31 8AS",
        "SO30 0AW", "SO30 2EU", "PO14 4PJ", "RG24 7BB", "GU34 5HN",
    ]
    for r in range(2, 76):
        pc = sample_postcodes[(r - 2) % len(sample_postcodes)]
        ws.cell(r, 1, f"{pc[:4]} {((r * 7) % 900) + 100:03d}")
        ws.cell(r, 2, (r % 5) + 1)
    save(
        wb,
        "tall-unheaded-postcodes",
        "A 75-row, 2-column unheaded list that spans multiple vertical pages in Calc; isolates continuous viewport vs unheaded multipage print",
        headings=False,
    )

    # Reduced from Service reservoir panel engineers: contact list (#1346):
    # a 15-column unheaded contact directory (A through O) spanning 74 cm in width
    # paginates horizontally across multiple portrait A4 pages in LibreOffice Calc
    # when headings are disabled (print_options.headings = False). Tables captures
    # the continuous unpaginated on-screen viewport (columns A through G). In
    # compare.py, without printed heading boxes, lo_cell_box(ref) returns None,
    # align() skips cropping on-screen header bands (ox=40, oy=20), and candidate page
    # picking selects page 1 only (columns A through D), squashing columns A through G
    # onto columns A through D (a 1.45× horizontal squeeze, displacement 79.5pt, SSIM 0.22).
    wb, ws = book()
    ws["A1"] = "Service Reservoir Panel Engineers Contact Directory"
    ws["A1"].font = Font(name="Arial", size=14, bold=True)
    ws["A2"] = "Panel engineers contact directory with assignments and address details"
    ws["A2"].font = Font(name="Arial", size=10, italic=True)
    ws["A3"] = "Columns D through L and O may contain blank contact fields"
    ws["A3"].font = Font(name="Arial", size=9)

    contact_headers = [
        "Surname", "Forename", "Title", "Company name", "Address line 2",
        "Address line 3", "Town", "Post Town", "County", "Post Code",
        "Phone Number", "Mobile Number", "Email Address", "Existing panel",
        "Joint corresponding panel",
    ]
    col_letters = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O"]
    col_widths = [16, 18, 10, 22, 20, 22, 16, 18, 16, 14, 18, 18, 26, 22, 26]
    for c_idx, (header, width) in enumerate(zip(contact_headers, col_widths), start=1):
        cell = ws.cell(5, c_idx, header)
        cell.font = Font(name="Arial", size=11, bold=True)
        col_letter = col_letters[c_idx - 1]
        ws.column_dimensions[col_letter].width = width

    sample_engineers = [
        ("Cavanagh", "Stephen Paul", "Mr", "Binnies UK Ltd", "One City Place", "Queens Road",
         "Chester", "Cheshire", "Cheshire", "CH1 3BQ", "01244 304125", "07795 542996",
         "cavanaghsp@example.org", "Service Reservoirs Panel", "Joint Technical Panel"),
        ("Hawley", "Robin William", "Mr", "Independent Consultant", "10 London Road", "Trent Valley",
         "Lichfield", "Staffordshire", "Staffordshire", "WS14 9EJ", "01543 256618", "07887 896476",
         "robin.hawley@example.org", "Service Reservoirs Panel", "Supervising Panel"),
        ("Morgan", "Claire Louise", "Dr", "Arup Engineering", "4 Pierhead Street", "Capital Waterside",
         "Cardiff", "Cardiff", "Glamorgan", "CF10 4QP", "02920 473727", "07712 345678",
         "claire.morgan@example.org", "Service Reservoirs Panel", "All Reservoirs Panel"),
        ("Thurston", "David George", "Eur Ing", "Stantec UK Ltd", "Buckingham Court", "Kingsmead Business Park",
         "High Wycombe", "High Wycombe", "Buckinghamshire", "HP11 1JU", "01494 526240", "07801 987654",
         "david.thurston@example.org", "Service Reservoirs Panel", "Service Reservoirs Panel"),
    ]
    for r_idx, engineer in enumerate(sample_engineers, start=6):
        for c_idx, val in enumerate(engineer, start=1):
            ws.cell(r_idx, c_idx, val)

    save(
        wb,
        "wide-unheaded-contact-list",
        "A 15-column unheaded contact directory spanning multiple horizontal pages in Calc; isolates continuous viewport vs unheaded horizontal multipage print",
        headings=False,
    )

    # Reduced from Record of non-lethal actions (template) (#1345):
    # a single-column unheaded instruction sheet (Column A) spanning ~26 cm in width
    # and 21 rows totaling >800 pt in height paginates vertically across multiple
    # portrait A4 pages in LibreOffice Calc when headings are disabled
    # (print_options.headings = False). Tables captures the continuous unpaginated
    # on-screen viewport (column A + row/col header bands). In compare.py,
    # without printed heading boxes, lo_cell_box(ref) returns None, align() skips
    # cropping on-screen header bands (ox=40, oy=20), and candidate page picking
    # selects page 1 only (rows 1..17), compressing all 21 rows into the space of
    # 17 rows and 1019 px into 728 px (scale = 1.37×, displacement 82.1pt, SSIM 0.04).
    wb, ws = book()
    instructions_data = [
        ("Record of Non-Lethal Actions Guidance and Instructions", Font(name="Arial", size=14, bold=True), 45),
        ("When to use this template", Font(name="Arial", size=12, bold=True), 32),
        (
            "You can use this template to record observations of problem bird numbers and non-lethal deterrence measures taken before applying for or renewing wildlife protection licences.",
            Font(name="Arial", size=10),
            54,
        ),
        (
            "You do not have to use this template: records may be submitted in another format provided they contain the same statutory fields and dates.",
            Font(name="Arial", size=10),
            32,
        ),
        ("Find out more about recording non-lethal actions and licence conditions online.", Font(name="Arial", size=10, italic=True), 28),
        ("New licence applications - daily record requirements", Font(name="Arial", size=12, bold=True), 36),
        (
            "You must submit a record of non-lethal deterrence covering a minimum of one month if applying to shoot wild birds to reinforce scaring activities.",
            Font(name="Arial", size=10),
            42,
        ),
        ("State the number of birds observed present for each species that you wish to control under the proposed licence.", Font(name="Arial", size=10), 36),
        (
            "Include detailed descriptions of all active non-lethal methods deployed, including shooting to scare, acoustic deterrents, or human disturbance.",
            Font(name="Arial", size=10),
            42,
        ),
        ("Use the second sheet of this workbook 'Daily record' to record active control methods on each date of action.", Font(name="Arial", size=10), 38),
        (
            "Use the fourth sheet of this workbook 'Long-term methods' to record static deterrents (such as netting, lasers, habitat modification, or visual decoys).",
            Font(name="Arial", size=10),
            44,
        ),
        ("Renewing your licence and reporting actions - monthly record", Font(name="Arial", size=12, bold=True), 36),
        (
            "You must submit a completed non-lethal action log if you have taken action under your licence or wish to apply for an annual renewal.",
            Font(name="Arial", size=10),
            42,
        ),
        (
            "Record monthly summaries of active deterrents across the entire licence validity period, stating peak and average bird counts.",
            Font(name="Arial", size=10),
            42,
        ),
        ("Document species-specific reactions to each scaring intervention and note any habituation observed over time.", Font(name="Arial", size=10), 38),
        ("Use the third sheet of this workbook 'Monthly summary' to record summary statistics and licence reference numbers.", Font(name="Arial", size=10), 38),
        ("Static deterrent maintenance logs must accompany monthly activity logs to demonstrate ongoing compliance.", Font(name="Arial", size=10), 42),
        ("Statutory guidance and references", Font(name="Arial", size=12, bold=True), 32),
        ("Review national wildlife management licensing policies and bird control standards before submitting records:", Font(name="Arial", size=10), 32),
        ("Licence classes A06 and A07: Protecting fisheries and angling clubs from fish-eating predators", Font(name="Arial", size=10), 36),
        ("Licence classes A08 and A09: Licences to prevent serious agricultural and horticultural damage", Font(name="Arial", size=10), 36),
    ]

    ws.column_dimensions["A"].width = 125
    for r_idx, (text, font_style, r_height) in enumerate(instructions_data, start=1):
        cell = ws.cell(r_idx, 1, text)
        cell.font = font_style
        ws.row_dimensions[r_idx].height = r_height

    save(
        wb,
        "oversized-unheaded-instructions",
        "A single-column unheaded instruction sheet wider and taller than portrait A4; isolates continuous viewport vs unheaded two-dimensional multipage print",
        headings=False,
    )

    # Reduced from OTSI Annual Review 2025-2026: Tables (#1344):
    # a wide borderless single-column sheet (Column A width ~24 cm / ~896px)
    # with unprinted headings (headings=False) and hyperlinked table contents
    # styled with font color #0563C1. In headless LibreOffice Calc PDF export,
    # borderless text crops to ink width (~412px) while Calc overrides hyperlink
    # colors to #000080. Tables captures the full used extent of Column A (896px)
    # plus header bands (ox=40, oy=20). In compare.py, lo_cell_box(ref) returns
    # None due to missing print headings, align() skips cropping header bands,
    # and resizes 936px onto 412px (scale 1.74×, 2.27× horizontal squash),
    # yielding displacement 12.5pt, SSIM 0.67, words 84%, and colors 0%.
    wb, ws = book()
    ws.column_dimensions["A"].width = 115
    ws.row_dimensions[1].height = 27
    ws.row_dimensions[2].height = 20
    ws.row_dimensions[3].height = 21

    cell1 = ws.cell(1, 1, "OTSI Annual Review 2025/26 Tables")
    cell1.font = Font(name="Arial", size=16, bold=True, color="000000")

    cell2 = ws.cell(2, 1, "This dataset contains nine tables for OTSI's annual review")
    cell2.font = Font(name="Arial", size=12)

    cell3 = ws.cell(3, 1, "Contents")
    cell3.font = Font(name="Arial", size=12, bold=True, color="000000")

    links = [
        ("Cover sheet", "#'Cover sheet'!A1"),
        ("Notes", "#Notes!A1"),
        ("Table A1", "#'Table A1'!A1"),
        ("Table A2", "#'Table A2'!A1"),
        ("Table A3", "#'Table A3'!A1"),
        ("Table A4", "#'Table A4'!A1"),
        ("Table B1", "#'Table B1'!A1"),
        ("Table B2", "#'Table B2'!A1"),
        ("Table B3", "#'Table B3'!A1"),
        ("Table B4", "#'Table B4'!A1"),
        ("Table C1", "#'Table C1'!A1"),
        ("Contact Sheet", "#'Contact Sheet'!A1"),
    ]
    for idx, (label, target) in enumerate(links, start=4):
        ws.row_dimensions[idx].height = 21
        c = ws.cell(idx, 1, label)
        c.hyperlink = target
        c.font = Font(name="Arial", size=12, color="0563C1", underline="single")

    save(
        wb,
        "wide-borderless-hyperlinks",
        "A wide borderless single-column cover sheet with hyperlinked contents and unprinted headings; isolates column ink vs viewport extent and hyperlink styling",
        headings=False,
    )

    # Reduced from BICS sectoral consumption estimates (#1343):
    # a 6-column unheaded worksheet with a 2-tier merged header (SIC07 4-digit,
    # Sector Description, Consumption Range (GWh) 2027-2031) spanning 27.5 cm in width.
    # In headless LibreOffice Calc, the wide table paginates horizontally across
    # multiple portrait A4 pages: Column A (2.54 cm / ~14 units) alone on pages 1-2,
    # Column B (16.91 cm / ~70 units) alone on pages 3-4, and Columns C-F (~8 cm total)
    # on pages 5-6. Tables captures the continuous on-screen grid (columns A through F, ~1077 px).
    # In compare.py, with print_options.headings = False, lo_cell_box(ref) returns None,
    # align() skips cropping on-screen header bands (ox=40, oy=20), and pick_sheet_page()
    # selects page 1 (Column A alone, ink width 91 px), resampling the 1077 px wide
    # 6-column sheet down into 91 px (an 11.8× horizontal squeeze, scale 6.72×, SSIM 0.22,
    # words found 0%, red verdict).
    wb, ws = book()
    font = lambda **kw: Font(name="Calibri", size=kw.pop("size", 11), **kw)
    ws.merge_cells("A1:A2")
    ws.merge_cells("B1:B2")
    ws.merge_cells("C1:F1")
    ws["A1"] = "SIC07 4-digit"
    ws["A1"].font = font(bold=True)
    ws["A1"].alignment = Alignment(vertical="center")
    ws["B1"] = "Sector Description"
    ws["B1"].font = font(bold=True)
    ws["B1"].alignment = Alignment(vertical="center")
    ws["C1"] = "Consumption Range (GWh)"
    ws["C1"].font = font(bold=True)
    ws["C1"].alignment = Alignment(horizontal="center")
    ws["C2"] = "2027-2028"
    ws["C2"].font = font(bold=True)
    ws["D2"] = "2028-2029"
    ws["D2"].font = font(bold=True)
    ws["E2"] = "2029-2030"
    ws["E2"].font = font(bold=True)
    ws["F2"] = "2030-2031"
    ws["F2"].font = font(bold=True)

    ws.column_dimensions["A"].width = 14
    ws.column_dimensions["B"].width = 70
    ws.column_dimensions["C"].width = 12
    ws.column_dimensions["D"].width = 10
    ws.column_dimensions["E"].width = 10
    ws.column_dimensions["F"].width = 10

    sample_bics_rows = [
        ("1041", "Manufacture of oils and fats", "2.9 - 4.2", "3 - 4.3", "3.1 - 4.4", "3.2 - 4.6"),
        ("1062", "Manufacture of starches and starch products", "<1", "<1", "<1", "<1"),
        ("1081", "Manufacture of sugar", "170 - 190", "180 - 200", "180 - 200", "190 - 210"),
        ("2011", "Manufacture of industrial gases", "56 - 300", "58 - 300", "59 - 310", "61 - 320"),
        ("2013", "Manufacture of other inorganic basic chemicals", "81 - 990", "83 - 1000", "85 - 1000", "88 - 1100"),
        ("2014", "Manufacture of other organic basic chemicals", "29 - 120", "30 - 120", "31 - 120", "32 - 130"),
        ("2015", "Manufacture of fertilisers and nitrogen compounds", "37 - 360", "37 - 370", "39 - 380", "40 - 390"),
        ("2016", "Manufacture of plastics in primary forms", "120 - 490", "130 - 500", "130 - 510", "140 - 530"),
        ("2311", "Manufacture of flat glass", "11 - 25", "11 - 26", "11 - 26", "12 - 27"),
        ("2312", "Manufacture of hollow glass", "42 - 150", "43 - 150", "44 - 150", "45 - 160"),
        ("2410", "Manufacture of basic iron and steel and of ferro-alloys", "210 - 890", "220 - 910", "220 - 930", "230 - 960"),
        ("2420", "Manufacture of tubes, pipes, hollow profiles and related fittings", "15 - 39", "16 - 40", "16 - 41", "17 - 42"),
    ]
    for r_idx, row_data in enumerate(sample_bics_rows, start=3):
        for c_idx, val in enumerate(row_data, start=1):
            cell = ws.cell(r_idx, c_idx, val)
            cell.font = font()

    save(
        wb,
        "wide-unheaded-consumption-estimates",
        "A 6-column unheaded consumption estimates sheet with 2-tier header spanning multiple horizontal pages in Calc; isolates continuous viewport vs unheaded horizontal multipage print",
        headings=False,
    )

    # Reduced from Draft schedule 4 - complaint log (#1327):
    # a 3-column unheaded worksheet with wide columns (widths 60, 101, 180)
    # totaling 341 character units (~2,389 px) paginates horizontally across
    # multiple A4 pages in LibreOffice Calc (Col A on page 1, Col B on page 2,
    # Col C on page 3) when headings are disabled, while Tables renders the
    # continuous used extent in its viewport (showing Col A and Col B side-by-side).
    # In compare.py, candidate page picking chooses page 1 only and align() skips
    # cropping on-screen header bands (ox=40, oy=20), compressing both Col A and
    # Col B onto page 1's bounds, yielding scale 1.66×, displacement 25.7pt,
    # and SSIM 0.13.
    wb, ws = book()
    ws.title = "Actionable Complaints"
    ws.column_dimensions["A"].width = 60
    ws.column_dimensions["B"].width = 101
    ws.column_dimensions["C"].width = 180

    title_cell = ws.cell(1, 1, "Log of Actionable Complaints")
    title_cell.font = Font(name="Arial", size=14, bold=True)

    headers = ["Field", "Options", "Notes"]
    header_fill = PatternFill(start_color="D9E1F2", end_color="D9E1F2", fill_type="solid")
    for col_idx, h in enumerate(headers, start=1):
        cell = ws.cell(3, col_idx, h)
        cell.font = Font(name="Calibri", size=11, bold=True)
        cell.fill = header_fill

    complaint_rows = [
        (
            "Reference",
            "Text and/or numerical field",
            "For Veterinary Business use as needed. This field does not need to be included if the Complaint Log is submitted to RCVS.",
        ),
        ("Practice name", "Text field", ""),
        ("Veterinary Business name", "Text field", ""),
        (
            "Pet Owner name",
            "Text field",
            "Field to be anonymised if Complaint Log shared with the RCVS",
        ),
        (
            "Complaint handler name",
            "Text field",
            "Field to be anonymised if Complaint Log shared with the RCVS",
        ),
        ("Date the complaint became an Actionable Complaint", "Date field", ""),
        ("Date the Actionable Complaint was acknowledged in writing", "Date field", ""),
        (
            "Summary of the Actionable Complaint",
            "Text field",
            "For Veterinary Business use as needed. This field does not need to be included if the Complaint Log is submitted to the RCVS.",
        ),
        (
            "Nature of the Actionable Complaint category",
            "Select one or two options only from a pre-defined list (see Lookups tab)",
            "Nature of the Actionable Complaint - Veterinary Business interpretation of the Pet Owner concerns. This field can be updated as the Veterinary Business progresses through its Complaint Process.",
        ),
        (
            "Sub nature of the Actionable Complaint",
            "Select one or two options only per nature of actionable complaint category from a pre-defined list (see Lookups tab)",
            "Sub-nature of the Actionable Complaint - Veterinary Business interpretation of the Pet Owner concerns. This field can be updated as the Veterinary Business progresses through its Complaint Process.",
        ),
        ("Animal species", "Select one from pre-defined list (see Lookups tab)", ""),
        ("Animal age", "Numerical field", ""),
        (
            "Animal alive",
            "Select one of alive or deceased.",
            "Animal alive or deceased to be recorded at the point at which the complaint becomes an Actionable Complaint.",
        ),
        ("Steps taken by Veterinary Business to investigate the complaint", "Text field", ""),
        ("Date the final response to the Actionable Complaint was issued", "Date field", ""),
        ("Outcome", "Select one or more from a pre-defined list (see Lookups tab)", ""),
        ("Actions taken by the practice/Veterinary Business", "Select one or more from a pre-defined list (see Lookups tab)", ""),
    ]

    for r_idx, (field, options, notes) in enumerate(complaint_rows, start=4):
        c1 = ws.cell(r_idx, 1, field)
        c1.font = Font(name="Calibri", size=11, bold=True)
        c2 = ws.cell(r_idx, 2, options)
        c2.font = Font(name="Calibri", size=11)
        if notes:
            c3 = ws.cell(r_idx, 3, notes)
            c3.font = Font(name="Calibri", size=11)

    save(
        wb,
        "wide-unheaded-complaint-log",
        "A 3-column unheaded complaint log worksheet with wide columns (60, 101, 180) spanning multiple horizontal pages in Calc; isolates continuous viewport vs unheaded horizontal multipage print",
        headings=False,
    )

    # Reduced from 2020 - Deep sea stock (#1340):
    # a 24-column landscape unheaded worksheet (Columns A..X, ~28.5 cm wide) with
    # multi-tier grouped headers and continuous top border spanning repeated empty
    # cells (F4:G4). In headless LibreOffice Calc PDF export, landscape A4 with
    # 0.354 in margins has printable width 27.89 cm, so Calc splits Column X
    # onto Page 2/3. Because the sheet omits printed headings, lo_cell_box(ref)
    # returns None, align() skips cropping on-screen header bands (ox=40, oy=20),
    # and pick_sheet_page() selects Page 1 only (columns A..W), compressing
    # all 24 columns and header bands onto 23 columns, yielding scale 1.52×,
    # displacement 61.6pt, SSIM 0.09, and words found 14%.
    wb, ws = book()
    ws.page_setup.orientation = ws.ORIENTATION_LANDSCAPE
    ws.page_setup.paperSize = ws.PAPERSIZE_A4

    thin = Side(style="thin", color="000000")

    ws["A1"] = "Deep Sea Species Statistics: total landings (tonnes live weight) in 2020"
    ws["A1"].font = Font(name="Arial", size=10, bold=True)

    ws["A2"] = "27-Jan-21"
    ws["A2"].font = Font(name="Arial", size=9, bold=True)
    ws["B2"] = "This weeks report includes swap numbers 1448-1502"
    ws["B2"].font = Font(name="Arial", size=9, italic=True)

    # Row 4: Group headers with top border
    ws["C4"] = "Landings into"
    ws.merge_cells("C4:G4")
    ws["C4"].alignment = Alignment(horizontal="center")

    ws["M4"] = "Total landings"
    ws.merge_cells("M4:O4")
    ws["M4"].alignment = Alignment(horizontal="center")

    ws["Q4"] = "Uptake of quota"
    ws.merge_cells("Q4:U4")
    ws["Q4"].alignment = Alignment(horizontal="center")

    for col in range(2, 25):  # B..X: continuous top border across header
        ws.cell(4, col).border = Border(top=thin)

    # Rows 5-7: Subheaders
    ws["B5"] = "Stock"
    ws.merge_cells("B5:B7")
    ws["B5"].alignment = Alignment(horizontal="center", vertical="center")

    subheaders = {
        3: "Scotland",
        4: "England, Wales & N.I.",
        5: "Abroad",
        6: "by UK vessels",
        7: "U.K",
        13: "Quota",
        14: "2019",
        15: "2020",
        24: "UK",
    }
    for col, text in subheaders.items():
        ws.cell(5, col, text).font = Font(name="Arial", size=9)

    for col in (3, 4, 5, 6, 24):
        ws.cell(6, col, "%" if col < 24 else "Quota").font = Font(name="Arial", size=9)

    for col in (3, 4, 5, 6, 24):
        txt = "2019" if col in (3, 6) else ("2020" if col == 4 else ("change" if col == 5 else "2016"))
        ws.cell(7, col, txt).font = Font(name="Arial", size=9)

    for col in range(2, 25):
        ws.cell(7, col).border = Border(bottom=thin)

    # Data rows
    species = [
        ("Tusk IV", [41.2, 63.0, 53.1, 1.7, 0.7], 107),
        ("Ling IV", [2574.5, 2441.4, -5.2, 458.6, 346.7], 2515),
        ("Tusk V,VI,VII", [90.9, 85.4, -6.1, 1.2, 0.1], 265),
        ("Ling VI-X,XII,XIV", [2114.9, 1636.0, -22.6, 403.7, 273.4], 3896),
        ("Black Scabbardfish V-VII,XII", [44.9, 20.0, -55.6, 0.0, 0.0], 194),
        ("Roundnose/Roughead Grenadier Vb,VI,VII", [6.2, 5.9, -4.7, 0.0, 0.0], 216),
        ("Blue Ling Vb,VI,VII", [718.3, 715.5, -0.4, 0.0, 0.0], 979),
    ]

    ws.cell(9, 1, "Deep Sea").font = Font(name="Arial", size=9, bold=True)
    for idx, (name, vals, quota) in enumerate(species, start=10):
        ws.cell(idx, 2, name).font = Font(name="Arial", size=9)
        for c_idx, val in enumerate(vals, start=3):
            ws.cell(idx, c_idx, val).font = Font(name="Arial", size=9)
        ws.cell(idx, 24, quota).font = Font(name="Arial", size=9)

    # Footnote
    ws.cell(18, 2, "2019 landings are for the nearest comparable week last year therefore").font = Font(
        name="Arial", size=8, italic=True
    )
    ws.cell(19, 2, "comparisons will be approximate, and should be treated accordingly.").font = Font(
        name="Arial", size=8, italic=True
    )

    # Columns
    ws.column_dimensions["A"].width = 3
    ws.column_dimensions["B"].width = 22
    for c in range(3, 24):
        col_letter = get_column_letter(c)
        ws.column_dimensions[col_letter].width = 7
    ws.column_dimensions["X"].width = 9

    save(
        wb,
        "wide-unheaded-deep-sea-stock",
        "A 24-column landscape unheaded fisheries statistics sheet with grouped headers, repeated empty cell borders, and horizontal multipage split",
        headings=False,
    )

    # Reduced from Insolvency Service Transactions April 2026 (#1331):
    # an 11-column unheaded ledger of spend transactions exceeding 290 width
    # units (~75 cm) paginates horizontally across multiple pages in LibreOffice
    # Calc when headings are disabled, while Tables renders the continuous used
    # extent. In compare.py, candidate page picking chooses page 1 only and
    # align() fails to crop on-screen header bands (ox=40, oy=20), compressing
    # all 11 columns onto page 1's bounds, yielding scale 1.69×, SSIM 0.12, and
    # 34% words found.
    wb, ws = book()
    ws.title = "Transactions"
    tx_headers = [
        "Department Family",
        "Entity",
        "Date",
        "Expense Type",
        "Expense Area",
        "Supplier",
        "Transaction Number",
        "Amount",
        "Description",
        "Supplier Type",
        "VAT RegNo",
    ]
    tx_widths = {
        "A": 13,
        "B": 21,
        "C": 11,
        "D": 43,
        "E": 56,
        "F": 55,
        "G": 19,
        "H": 11,
        "I": 45,
        "J": 13,
        "K": 14,
    }
    for col_letter, width in tx_widths.items():
        ws.column_dimensions[col_letter].width = width

    for c_idx, h in enumerate(tx_headers, start=1):
        cell = ws.cell(1, c_idx, h)
        cell.font = Font(name="Calibri", size=11)

    transactions = [
        ("AGY", "The Insolvency Service", datetime(2026, 4, 1), "Agency Staff & Contractor Costs", "Shared Contracts", "Alexander Mann Solutions", 300074809, 115658.80, "Staff Costs - Non-Perms", "Large", 7444926120),
        ("AGY", "The Insolvency Service", datetime(2026, 4, 1), "IT - Run", "Change and Technology Services", "Wavenet Limited", 300074673, 58239.90, "ICT", "Large", ""),
        ("AGY", "The Insolvency Service", datetime(2026, 4, 1), "IT - Run", "Investigations & Enforcement Services", "BlueLight Commercial Limited", 300074568, 41755.19, "ICT", "Small", 349449851),
        ("AGY", "The Insolvency Service", datetime(2026, 4, 1), "IT - Run", "Change and Technology Services", "Nine23 Ltd", 300074501, 29403.85, "ICT", "Small", 141851034),
        ("AGY", "The Insolvency Service", datetime(2026, 4, 1), "Agency Staff & Contractor Costs", "Projects", "SmartSourcing", 300074503, 27957.60, "Staff Costs - Non-Perms", "Medium", 788507869),
        ("AGY", "The Insolvency Service", datetime(2026, 4, 8), "Agency Staff & Contractor Costs", "Shared Contracts", "Alexander Mann Solutions", 300074676, 111388.46, "Staff Costs - Non-Perms", "Large", 7444926120),
        ("AGY", "The Insolvency Service", datetime(2026, 4, 8), "Forensic Accounting", "Finance, Commercial, Sustainability & Property", "Ernst & Young LLP", 300074897, 47940.00, "Investigation & Enforcement", "Large", 773831408),
        ("AGY", "The Insolvency Service", datetime(2026, 4, 12), "IT - Transform", "Projects", "Great Wave AI Limited", 300074674, 162000.00, "ICT", "Micro", 464432884),
        ("AGY", "The Insolvency Service", datetime(2026, 4, 13), "IT - Refresh", "Change and Technology Services", "Risk Ledger Ltd", 300074701, 45600.00, "ICT", "Small", 294427378),
        ("AGY", "The Insolvency Service", datetime(2026, 4, 15), "Agency Staff & Contractor Costs", "Shared Contracts", "Alexander Mann Solutions", 300074755, 85867.16, "Staff Costs - Non-Perms", "Large", 7444926120),
        ("AGY", "The Insolvency Service", datetime(2026, 4, 15), "IT - Transform", "Projects", "NTT Data UK Limited", 300074751, 82692.00, "ICT", "Large", 159334590),
        ("AGY", "The Insolvency Service", datetime(2026, 4, 15), "INSSpire Award Vouchers", "Shared Contracts", "Edenred (UK Group) Limited", 300074753, 65600.00, "Staff Costs - Perms", "Medium", ""),
        ("AGY", "The Insolvency Service", datetime(2026, 4, 21), "IT - Run", "Investigations & Enforcement Services", "NEC Software Solutions UK Ltd", 300074890, 69168.00, "ICT", "Large", ""),
        ("AGY", "The Insolvency Service", datetime(2026, 4, 21), "IT - Run", "Change and Technology Services", "Prolifics", 300074863, 28996.25, "ICT", "Micro", 639210253),
        ("AGY", "The Insolvency Service", datetime(2026, 4, 22), "Agency Staff & Contractor Costs", "Shared Contracts", "Alexander Mann Solutions", 300074903, 81587.87, "Staff Costs - Non-Perms", "Large", 7444926120),
        ("AGY", "The Insolvency Service", datetime(2026, 4, 24), "IT - Run", "Change and Technology Services", "Prolifics", 300074964, 42109.50, "ICT", "Micro", 639210253),
        ("AGY", "The Insolvency Service", datetime(2026, 4, 24), "IT - Run", "Investigations & Enforcement Services", "Insight Direct (UK) Ltd", 300074961, 40935.66, "ICT", "Large", 746075129),
        ("AGY", "The Insolvency Service", datetime(2026, 4, 27), "IT - Run", "Investigations & Enforcement Services", "Intaforensics Ltd", 300074565, 162470.30, "ICT", "Micro", 900353372),
        ("AGY", "The Insolvency Service", datetime(2026, 4, 30), "Solicitors Investigations", "Investigations & Enforcement Services", "Mills & Reeve LLP", 300074602, 52877.05, "Legal - Outsourced Investigation", "Large", 104834588),
        ("AGY", "The Insolvency Service", datetime(2026, 4, 30), "Storage - OR", "Shared Contracts", "Iron Mountain (UK) Ltd", 300074948, 30890.86, "Off-Site Storage", "Large", 607937516),
    ]

    for r_idx, row in enumerate(transactions, start=2):
        for c_idx, val in enumerate(row, start=1):
            cell = ws.cell(r_idx, c_idx, val)
            cell.font = Font(name="Calibri", size=11)
            if isinstance(val, datetime):
                cell.number_format = "mm-dd-yy"
            elif isinstance(val, float):
                cell.number_format = "#,##0.00"

    save(
        wb,
        "wide-unheaded-transactions",
        "An 11-column unheaded financial transactions ledger spanning multiple horizontal pages in Calc; isolates continuous viewport vs unheaded horizontal multipage print",
        headings=False,
    )

    # Reduced from the June 2026 forecast evaluation report (#1333):
    # Its cover sheet uses a 119-character wide column without printed headings.
    # Cell B2 places right-aligned, top-aligned multiline heading text in that
    # wide column, Row 3 has a centered section title, and Row 4 has indented
    # items (indent=2). In LibreOffice Calc's A4 portrait print, the column
    # exceeds printable page width and right-aligned text is clipped at the
    # margin, whereas Tables draws the full column on screen.
    wb, ws = book()
    ws.column_dimensions["A"].width = 8.78
    ws.column_dimensions["B"].width = 119
    ws.row_dimensions[2].height = 48
    ws.row_dimensions[3].height = 24
    ws["B2"] = "Forecast evaluation report\nAnnual database"
    ws["B2"].font = Font(name="Calibri", size=16, color="E7A614")
    ws["B2"].alignment = Alignment(horizontal="right", vertical="top", wrap_text=True)
    ws["B3"] = "Economic model development database"
    ws["B3"].font = Font(name="Calibri", size=14)
    ws["B3"].alignment = Alignment(horizontal="center")
    ws["B3"].fill = PatternFill("solid", fgColor="F5D0A9")
    ws["B4"] = "Model improvements"
    ws["B4"].font = Font(name="Calibri", size=11, underline="single")
    ws["B4"].alignment = Alignment(horizontal="left", indent=2)
    save(
        wb,
        "wide-column-right-align",
        "A wide unprinted column with right-aligned multiline heading, centered title and indented entries",
        headings=False,
    )

    wb, ws = book()
    # Reduced from real-competition-in-uk-electricity-markets-2025-data
    # (#1336): its cover sheet has pageSetup scale="46". Keep this grid
    # small enough to fit the capture, so viewport clipping cannot explain
    # the difference between screen geometry and the printed reference.
    for r in range(1, 6):
        for c in range(1, 5):
            ws.cell(r, c, r * 10 + c)
    ws.page_setup.scale = 46
    save(
        wb,
        "print-scale",
        "The values grid printed at 46% scale; compare with the unscaled values fixture",
    )

    wb, ws = book()
    # #1619: a sheet longer than a page prints on several. Tables used to
    # dump one used-range rectangle as page 0 while LibreOffice's PDF had
    # one page per printed page; the dump now paginates the way Calc prints.
    ws.page_setup.paperSize = ws.PAPERSIZE_A4
    ws.page_setup.orientation = "portrait"
    for r in range(1, 121):
        for c in range(1, 4):
            ws.cell(r, c, f"R{r}C{c}")
    save(wb, "paginated", "A 120-row, 3-column sheet at 100% on A4 portrait: printed on several pages, one image per page")

    # #2922: LibreOffice's reference prints without the file's print scale
    # or fit to page (lo_render.py unscaled_copy), so the paged dump must
    # cut at 100% too (paginate::print_unscaled). Each sheet takes fewer
    # pages with its setting than without, so a dump that kept it would
    # have the wrong page count. The two settings are separate fields.
    for feature, columns, setting, note in (
        ("paginated-print-scale", 3, "scale", "a 67% print scale (2 pages with it, 3 without)"),
        ("paginated-fit-width", 6, "fit", "fit to one page wide (1 page with it, 4 without)"),
    ):
        wb, ws = book()
        ws.page_setup.paperSize = ws.PAPERSIZE_A4
        ws.page_setup.orientation = "portrait"
        if setting == "scale":
            ws.page_setup.scale = 67
        else:
            ws.page_setup.fitToWidth = 1
            ws.page_setup.fitToHeight = 0
            ws.sheet_properties.pageSetUpPr.fitToPage = True
        rows = 120 if setting == "scale" else 60
        for c, col in enumerate("ABCDEF"[:columns], start=1):
            ws.column_dimensions[col].width = 22
            for r in range(1, rows + 1):
                ws.cell(r, c, f"Item {col}{r:03d}")
        save(wb, feature, f"A {rows}-row, {columns}-column sheet with {note}; the paged dump prints it at 100%")

    wb, ws = book()
    # Reduced from real-schedule-of-musts-2026 (#2922): the long notes in
    # column A run past the page break, and LibreOffice 24.2 (the lab's)
    # prints their ends on the next page of columns.
    ws.page_setup.paperSize = ws.PAPERSIZE_A4
    ws.page_setup.orientation = "portrait"
    for col in "ABCDEF":
        ws.column_dimensions[col].width = 22
    # A word of each row's own, for Tier B to place page 1 by.
    for r, topic in enumerate(("Budget", "Audit", "Pension", "Payroll", "Energy", "Lease", "Reserve", "Contract"), 1):
        ws.cell(r, 1, f"{topic} {r:03d}: this sentence starts in the first column and runs on across the empty "
                      "cells, past the page break, to finish on the following page")
        ws.cell(r, 6, f"Status {r:02d}")
    save(wb, "paginated-overflow", "Text overflowing from column A across a column page break: page 2 prints its end")

    wb, ws = book()
    # Reduced from the Contents sheet of the DPA return (#1330): Calc's
    # printed page is smaller than the editor's unscaled grid. Keep this
    # independent of hyperlinks, hidden rows, merges and workbook selection.
    wb, ws = book()
    ws.page_setup.paperSize = ws.PAPERSIZE_A4
    ws.page_setup.orientation = "landscape"
    ws.page_setup.scale = 62
    ws.sheet_properties.pageSetUpPr.fitToPage = True
    ws.print_area = "A1:D8"
    for col in "ABCD":
        ws.column_dimensions[col].width = 35
    ws["A1"] = "A wide worksheet heading reaches the final column"
    ws["A1"].font = Font(name="Arial", size=28)
    for row in range(3, 9):
        ws.row_dimensions[row].height = 24
        for col in range(1, 5):
            ws.cell(row, col, f"Row {row} column {col}")
    save(wb, "print-fit-page", "A wide landscape A4 worksheet fitted to one printed page, with a 62% stored print scale")

    wb, ws = book()
    # Reduced from real-fruit-and-vegetable-aid-scheme-annual-stats-2025
    # (#1334): wide columns (widths 45, 42, 60) exceed standard A4 portrait
    # printable width (~17.4 cm) and span across multiple vertical pages
    # (40 rows). LibreOffice Calc's default print order paginates in "Down,
    # then across" sequence: beside the printed row numbers no two columns
    # fit, so column A is page 1, B page 2 and C page 3. Tier A dumps one
    # image per printed page (capture.py PAGED_DUMP, #2829); Tier B sees the
    # continuous on-screen grid, and compare.py cuts page 1 out of it from
    # the words both sides read once (#1936). Hence the zero-padded item
    # numbers: "Category" and "item" repeat on every row, and the row
    # number beside "1"-"40" in the headings would repeat too. Column B
    # keeps short numbers, or each padded one would be read twice on screen.
    for r in range(1, 41):
        ws.cell(r, 1, f"Category item {r:03d}")
        ws.cell(r, 2, f"Subcategory detail {r}")
        ws.cell(r, 3, r * 100)
    ws.column_dimensions["A"].width = 45
    ws.column_dimensions["B"].width = 42
    ws.column_dimensions["C"].width = 60
    save(
        wb,
        "paginated-columns",
        "A multi-page sheet with columns wider than page printable width, paginating down-then-across in Calc",
    )

    wb, ws = book()
    # Reduced from real-insolvency-service-transactions-april-2026 and
    # real-fruit-and-vegetable-aid-scheme-annual-stats-2025 (#2922): sheets
    # with explicit <pageMargins> but no <pageSetup> or <pageSetUpPr> fell
    # back to 1.0 in margins, splitting column C onto an extra page.
    ws.page_margins.left = 0.4
    ws.page_margins.right = 0.4
    ws.page_margins.top = 0.5
    ws.page_margins.bottom = 0.5
    for col in "ABC":
        ws.column_dimensions[col].width = 28
    for r in range(1, 51):
        ws.row_dimensions[r].height = 18
        ws.cell(r, 1, f"Margin item {r:03d}")
        ws.cell(r, 2, f"Col B {r:03d}")
        ws.cell(r, 3, f"Col C {r:03d}")
    save(
        wb,
        "paginated-margins",
        "Narrow 0.4 in pageMargins without <pageSetup> keep three 28-char columns together across two vertical pages",
    )

    wb, ws = book()
    # Reduced from real-july-2026-fiscal-risks-and-sustainability-charts: the
    # box round a contents list ends in an empty bordered row, and a filled
    # empty column stands beside it. Calc prints both; we stopped at the last
    # value and cut the box open.
    ws.column_dimensions["A"].width = 44
    ws.column_dimensions["B"].width = 10
    fill = PatternFill("solid", fgColor="99C5BF")
    side = Side(style="medium", color="006D5B")
    lines = ["Contents of this workbook", "Chart 1: Spending by year", "Chart 2: Receipts by year", None]
    for r, text in enumerate(lines, 1):
        cell = ws.cell(r, 1, text)
        cell.border = Border(left=side, right=side, top=side if r == 1 else None, bottom=side if r == len(lines) else None)
        ws.cell(r, 2).fill = fill
    save(wb, "painted-empty-cells", "A box whose last row is empty and a filled empty column print past the last value")

    wb, ws = book()
    # Reduced from real-fruit-and-vegetable-aid-scheme-annual-stats-2025
    # (#3120): wrapped rows storing ht without customHeight="1" refitted on
    # open without WRAP_ROW_PAD, leaving each 2-line row 3-4 px shorter
    # than Calc's and causing cumulative vertical drift down the sheet.
    ws.sheet_format.defaultRowHeight = 14.5
    ws.column_dimensions["A"].width = 44.8
    ws.column_dimensions["B"].width = 14.0
    box = Border(left=thin, right=thin, top=thin, bottom=thin)
    wrap_rows = (
        (2, "First wrapped section label stored with row height and no custom height flag"),
        (4, "Second wrapped category entry stored with row height and no custom height flag"),
        (6, "Third wrapped summary line stored with row height and no custom height flag"),
    )
    for r, label in (
        (1, "Header Alpha"),
        wrap_rows[0],
        (3, "Single line Beta"),
        wrap_rows[1],
        (5, "Single line Gamma"),
        wrap_rows[2],
        (7, "Single line Delta"),
        (8, "End Omega"),
    ):
        cell = ws.cell(r, 1, label)
        cell.font = Font(name="Aptos Narrow", size=11)
        cell.border = box
        ws.cell(r, 2, r * 10).font = Font(name="Aptos Narrow", size=11)
        ws.cell(r, 2).border = box
    for r, _ in wrap_rows:
        ws.cell(r, 1).alignment = Alignment(wrap_text=True, vertical="top")
        ws.row_dimensions[r].height = 29
    save(
        wb,
        "wrapped-row-without-custom-height",
        "Wrapped rows 2/4/6 with ht=29 and no customHeight keep wrapped row padding so End Omega in A8 aligns with Calc",
        post=lambda p: strip_custom_height(p, (2, 4, 6)),
    )

    wb, ws = book()
    # Reduced from real-ukhsa-government-procurement-card-gpc-transactio
    # (#2922): <pageSetup orientation="portrait"/> without paperSize
    # defaults to US Letter per ECMA-376, not A4, so row 43 spills onto
    # page 2.
    ws.page_setup.orientation = ws.ORIENTATION_PORTRAIT
    ws.page_margins.left = 1.0
    ws.page_margins.right = 1.0
    ws.page_margins.top = 1.0
    ws.page_margins.bottom = 1.0
    ws.column_dimensions["A"].width = 24
    ws.column_dimensions["B"].width = 20
    for r in range(1, 45):
        ws.row_dimensions[r].height = 15
        ws.cell(r, 1, f"Letter line {r:03d}")
        ws.cell(r, 2, r * 10)
    save(
        wb,
        "paginated-letter",
        "44 rows at 15 pt with <pageSetup orientation=\"portrait\"/> and omitted paperSize split onto two US Letter pages",
    )

    wb, ws = book()
    # Reduced from real-avian-influenza-in-wild-birds-2026 (#2922):
    # <sheetFormatPr defaultColWidth="18"/> without <col> overrides widens
    # five columns past portrait A4 width, splitting column E onto page 2.
    ws.page_setup.paperSize = ws.PAPERSIZE_A4
    ws.page_setup.orientation = ws.ORIENTATION_PORTRAIT
    ws.page_margins.left = 0.7
    ws.page_margins.right = 0.7
    ws.page_margins.top = 0.75
    ws.page_margins.bottom = 0.75
    ws.sheet_format.defaultColWidth = 18
    for r in range(1, 9):
        ws.row_dimensions[r].height = 18
        ws.cell(r, 1, f"Default col {r:02d}")
        for c in range(2, 6):
            ws.cell(r, c, f"W{r}_{c}")
    save(
        wb,
        "paginated-default-col-width",
        "Five columns sized only by sheetFormatPr defaultColWidth=\"18\" split across two horizontal pages",
    )

    wb, ws = book()
    # Reduced from real-air-safety-course-application-form-dhasc-fsc-fla
    # (#2922): manual <rowBreaks> and <colBreaks> split a 12x4 sheet that
    # would fit on one page into four pages (down then across).
    from openpyxl.worksheet.pagebreak import Break

    ws.page_setup.paperSize = ws.PAPERSIZE_A4
    ws.page_setup.orientation = ws.ORIENTATION_PORTRAIT
    for col in "ABCD":
        ws.column_dimensions[col].width = 12
    # A word of its own in each row (#1936): Tier B sees the whole sheet,
    # and compare.py finds page 1 in it from the words both sides read
    # exactly once. "Left 01" repeated row 1's number, so none were, page 1
    # was not found and all four pages were squeezed onto it (#3244).
    probes = "alpha bravo charlie delta echo foxtrot golf hotel india juliett kilo lima".split()
    for r in range(1, 13):
        ws.row_dimensions[r].height = 18
        ws.cell(r, 1, f"Break item {r:02d}")
        ws.cell(r, 2, f"Left {probes[r - 1]}")
        ws.cell(r, 3, f"Right {r:02d}")
        ws.cell(r, 4, r * 10)
    ws.row_breaks.append(Break(id=6))
    ws.col_breaks.append(Break(id=2))
    save(
        wb,
        "paginated-manual-breaks",
        "Manual row break after row 6 and column break after column B split a compact sheet into four pages",
    )

    wb, ws = book()
    # LibreOffice prints every visible sheet, in workbook order, and most
    # real workbooks have several (#2922). The hidden sheet between the two
    # prints no page, and the second visible one runs onto two.
    ws.title = "Summary"
    hidden = wb.create_sheet("Scratch")
    hidden.sheet_state = "hidden"
    detail = wb.create_sheet("Detail")
    for sheet, rows, label in ((ws, 8, "Summary total"), (hidden, 5, "Hidden scratch"), (detail, 60, "Detail entry")):
        sheet.page_setup.paperSize = sheet.PAPERSIZE_A4
        sheet.page_setup.orientation = "portrait"
        sheet.column_dimensions["A"].width = 24
        sheet.column_dimensions["B"].width = 16
        for r in range(1, rows + 1):
            sheet.row_dimensions[r].height = 18
            sheet.cell(r, 1, f"{label} {r:03d}")
            sheet.cell(r, 2, f"{label.split()[0]} {r * 10}")
    save(
        wb,
        "paginated-sheets",
        "Two visible sheets around a hidden one print three pages: Summary on one, Detail on two, the hidden sheet none",
    )

    # Reduced from real-hmt-annual-report-and-accounts-core-tables-2025
    # and real-bics-sectoral-consumption-estimates (#2922): active ODS
    # header/footer boxes reserve fo:min-height + margin on top of the page
    # margin, shrinking the printable height so rows 48..50 spill to page 2.
    import zipfile

    ods_path = os.path.join(d, "paginated-ods-header-margin.ods")
    ods_manifest = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3">'
        '<manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.spreadsheet"/>'
        '<manifest:file-entry manifest:full-path="styles.xml" manifest:media-type="text/xml"/>'
        '<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>'
        "</manifest:manifest>"
    )
    ods_styles = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<office:document-styles xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
        'xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" '
        'xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" '
        'xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0">'
        "<office:automatic-styles>"
        '<style:page-layout style:name="Mpm1">'
        '<style:page-layout-properties fo:page-width="210mm" fo:page-height="297mm" '
        'style:print-orientation="portrait" fo:margin-top="0.3in" fo:margin-bottom="0.3in" '
        'fo:margin-left="0.7in" fo:margin-right="0.7in" style:print="charts objects drawings"/>'
        '<style:header-style><style:header-footer-properties fo:min-height="0.5in" fo:margin-bottom="0.1in"/></style:header-style>'
        '<style:footer-style><style:header-footer-properties fo:min-height="0.5in" fo:margin-top="0.1in"/></style:footer-style>'
        "</style:page-layout>"
        "</office:automatic-styles>"
        "<office:master-styles>"
        '<style:master-page style:name="Default" style:page-layout-name="Mpm1">'
        "<style:header><text:p/></style:header>"
        "<style:footer><text:p/></style:footer>"
        "</style:master-page>"
        "</office:master-styles>"
        "</office:document-styles>"
    )
    ods_rows = "".join(
        '<table:table-row table:style-name="ro1">'
        f'<table:table-cell office:value-type="string"><text:p>Header margin {r:03d}</text:p></table:table-cell>'
        f'<table:table-cell office:value-type="float" office:value="{r * 10}"><text:p>{r * 10}</text:p></table:table-cell>'
        "</table:table-row>"
        for r in range(1, 51)
    )
    ods_content = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
        'xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" '
        'xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" '
        'xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" '
        'xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0">'
        "<office:automatic-styles>"
        '<style:style style:name="co1" style:family="table-column">'
        '<style:table-column-properties style:column-width="4cm"/></style:style>'
        '<style:style style:name="co2" style:family="table-column">'
        '<style:table-column-properties style:column-width="2.5cm"/></style:style>'
        '<style:style style:name="ro1" style:family="table-row">'
        '<style:table-row-properties style:row-height="15pt" style:use-optimal-row-height="false"/></style:style>'
        '<style:style style:name="ta1" style:family="table" style:master-page-name="Default">'
        '<style:table-properties table:display="true"/></style:style>'
        "</office:automatic-styles>"
        "<office:body><office:spreadsheet>"
        '<table:table table:name="Sheet1" table:style-name="ta1">'
        '<table:table-column table:style-name="co1"/>'
        '<table:table-column table:style-name="co2"/>'
        f"{ods_rows}"
        "</table:table>"
        "</office:spreadsheet></office:body>"
        "</office:document-content>"
    )
    with zipfile.ZipFile(ods_path, "w") as zf:
        zf.writestr("mimetype", "application/vnd.oasis.opendocument.spreadsheet", compress_type=zipfile.ZIP_STORED)
        zf.writestr("META-INF/manifest.xml", ods_manifest)
        zf.writestr("styles.xml", ods_styles)
        zf.writestr("content.xml", ods_content)
    add(
        "tables",
        "paginated-ods-header-margin",
        ods_path,
        "Active ODS header and footer reserve fo:min-height + margin on top of page margins, pushing rows 48..50 to page 2",
    )

    # Reduced from real-hampshire-public-review-additional-postcodes (#2922):
    # optimal-height ODS rows carry a stored 15.76pt height larger than Calc's
    # fit for their 11 pt text (about 13.8 pt). Calc refits them to 50 rows on
    # each of three A4 pages (1in margins), whereas the stored height would
    # hold 44 rows a page on four pages with different breaks. Tables fits
    # these rows when it loads the file (SheetModel::fit_unwrapped_rows).
    ods_path = os.path.join(d, "paginated-ods-optimal-height.ods")
    ods_styles = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<office:document-styles xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
        'xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" '
        'xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" '
        'xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0">'
        "<office:styles>"
        '<style:default-style style:family="table-cell">'
        '<style:text-properties style:font-name="Liberation Sans" fo:font-size="11pt"/>'
        "</style:default-style>"
        "</office:styles>"
        "<office:automatic-styles>"
        '<style:page-layout style:name="Mpm1">'
        '<style:page-layout-properties fo:page-width="210mm" fo:page-height="297mm" '
        'style:print-orientation="portrait" fo:margin-top="1in" fo:margin-bottom="1in" '
        'fo:margin-left="0.7in" fo:margin-right="0.7in" style:print="charts objects drawings"/>'
        "</style:page-layout>"
        "</office:automatic-styles>"
        "<office:master-styles>"
        '<style:master-page style:name="Default" style:page-layout-name="Mpm1"/>'
        "</office:master-styles>"
        "</office:document-styles>"
    )
    ods_rows = "".join(
        '<table:table-row table:style-name="ro1">'
        f'<table:table-cell table:style-name="ce1" office:value-type="string"><text:p>Optimal row {r:03d}</text:p></table:table-cell>'
        f'<table:table-cell office:value-type="float" office:value="{r * 10}"><text:p>{r * 10}</text:p></table:table-cell>'
        "</table:table-row>"
        for r in range(1, 151)
    )
    ods_content = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
        'xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" '
        'xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" '
        'xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" '
        'xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0">'
        "<office:automatic-styles>"
        '<style:style style:name="co1" style:family="table-column">'
        '<style:table-column-properties style:column-width="4cm"/></style:style>'
        '<style:style style:name="co2" style:family="table-column">'
        '<style:table-column-properties style:column-width="2.5cm"/></style:style>'
        '<style:style style:name="ro1" style:family="table-row">'
        '<style:table-row-properties style:row-height="15.76pt" style:use-optimal-row-height="true"/></style:style>'
        '<style:style style:name="ce1" style:family="table-cell">'
        '<style:text-properties style:font-name="Liberation Sans" fo:font-size="11pt"/></style:style>'
        '<style:style style:name="ta1" style:family="table" style:master-page-name="Default">'
        '<style:table-properties table:display="true"/></style:style>'
        "</office:automatic-styles>"
        "<office:body><office:spreadsheet>"
        '<table:table table:name="Sheet1" table:style-name="ta1">'
        '<table:table-column table:style-name="co1"/>'
        '<table:table-column table:style-name="co2"/>'
        f"{ods_rows}"
        "</table:table>"
        "</office:spreadsheet></office:body>"
        "</office:document-content>"
    )
    with zipfile.ZipFile(ods_path, "w") as zf:
        zf.writestr("mimetype", "application/vnd.oasis.opendocument.spreadsheet", compress_type=zipfile.ZIP_STORED)
        zf.writestr("META-INF/manifest.xml", ods_manifest)
        zf.writestr("styles.xml", ods_styles)
        zf.writestr("content.xml", ods_content)
    add(
        "tables",
        "paginated-ods-optimal-height",
        ods_path,
        "Optimal-height ODS rows with stored 15.76pt refit to their 11pt font height (~18.4px), 50 rows per page over three A4 pages",
    )

    # The same rows past Calc's import cutoff (#2922): LibreOffice refits
    # only the first 201 optimal-height rows of an ODS sheet on load. Those
    # are fitted, 50 a page; rows 202-260 keep the stored 15.76 pt (21 px),
    # 44 a page. Calc prints 50/50/50/50/44/16 over six A4 pages.
    ods_path = os.path.join(d, "paginated-ods-optimal-height-long.ods")
    ods_rows = "".join(
        '<table:table-row table:style-name="ro1">'
        f'<table:table-cell table:style-name="ce1" office:value-type="string"><text:p>Optimal row {r:03d}</text:p></table:table-cell>'
        f'<table:table-cell office:value-type="float" office:value="{r * 10}"><text:p>{r * 10}</text:p></table:table-cell>'
        "</table:table-row>"
        for r in range(1, 261)
    )
    ods_content = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
        'xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" '
        'xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" '
        'xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" '
        'xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0">'
        "<office:automatic-styles>"
        '<style:style style:name="co1" style:family="table-column">'
        '<style:table-column-properties style:column-width="4cm"/></style:style>'
        '<style:style style:name="co2" style:family="table-column">'
        '<style:table-column-properties style:column-width="2.5cm"/></style:style>'
        '<style:style style:name="ro1" style:family="table-row">'
        '<style:table-row-properties style:row-height="15.76pt" style:use-optimal-row-height="true"/></style:style>'
        '<style:style style:name="ce1" style:family="table-cell">'
        '<style:text-properties style:font-name="Liberation Sans" fo:font-size="11pt"/></style:style>'
        '<style:style style:name="ta1" style:family="table" style:master-page-name="Default">'
        '<style:table-properties table:display="true"/></style:style>'
        "</office:automatic-styles>"
        "<office:body><office:spreadsheet>"
        '<table:table table:name="Sheet1" table:style-name="ta1">'
        '<table:table-column table:style-name="co1"/>'
        '<table:table-column table:style-name="co2"/>'
        f"{ods_rows}"
        "</table:table>"
        "</office:spreadsheet></office:body>"
        "</office:document-content>"
    )
    with zipfile.ZipFile(ods_path, "w") as zf:
        zf.writestr("mimetype", "application/vnd.oasis.opendocument.spreadsheet", compress_type=zipfile.ZIP_STORED)
        zf.writestr("META-INF/manifest.xml", ods_manifest)
        zf.writestr("styles.xml", ods_styles)
        zf.writestr("content.xml", ods_content)
    add(
        "tables",
        "paginated-ods-optimal-height-long",
        ods_path,
        "Calc refits optimal-height ODS rows only through row 201; rows 202-260 keep 15.76pt, so 50/50/50/50/44/16 rows over six A4 pages",
    )

    wb, ws = book()
    # #1352: the reservoir list's reference PDF splits a wide sheet across
    # pages, while the editor capture includes columns from the next page.
    # Keep text, rows and styles trivial so this measures horizontal paging.
    ws.page_setup.paperSize = ws.PAPERSIZE_A4
    ws.page_setup.orientation = "portrait"
    ws.page_setup.scale = 100
    ws.sheet_properties.pageSetUpPr.fitToPage = False
    # Each column's probe carries a word of its own (#1936): compare.py cuts
    # LibreOffice's page 1 (columns A-C) out of our six-column capture from the
    # words both sides read exactly once, and needs PAGE_WINDOW_MIN_PAIRS of
    # them. Identical probes left only the three labels, so no page was found
    # and six columns were squeezed onto three (scale 1.43).
    probes = ("alpha", "bravo", "charlie", "delta", "echo", "foxtrot")
    for col, label, probe in zip("ABCDEF", ("First", "Second", "Third", "Fourth", "Fifth", "Sixth"), probes):
        ws.column_dimensions[col].width = 22
        ws[f"{col}1"] = label
        ws[f"{col}2"] = f"Boundary {probe}"
    ws.print_area = "A1:F2"
    save(
        wb,
        "horizontal-pagination",
        "A wide sheet at 100% scale splits across portrait A4 pages; "
        "columns on later pages must not be squeezed into the first page",
    )

    wb, ws = book()
    # #1349: the supervising panel engineers contact list sets landscape A4
    # with fit-to-width (ODF scale-to-X="1", fitToWidth=1, fitToHeight=0).
    # The screen tiers (A/B) compare an unscaled copy (lo_render.py
    # unscaled_copy), so cells are compared at 100%; fit-to-width scaling
    # is exercised by the export lab (--keep-print-scale).
    # Keep cells, rows and text simple to isolate fit-to-width print scaling.
    ws.page_setup.paperSize = ws.PAPERSIZE_A4
    ws.page_setup.orientation = "landscape"
    ws.page_setup.fitToWidth = 1
    ws.page_setup.fitToHeight = 0
    ws.sheet_properties.pageSetUpPr.fitToPage = True
    for c, col in enumerate([chr(ord("A") + i) for i in range(12)], start=1):
        ws.column_dimensions[col].width = 18
        ws.cell(1, c, f"Header {col}")
        for r in range(2, 22):
            ws.cell(r, c, f"R{r}C{c}")
    save(
        wb,
        "fit-to-width",
        "A wide landscape A4 worksheet fitted to 1 page wide (fitToWidth=1, fitToHeight=0), "
        "scaling columns to fit the page width while rows paginate vertically",
    )

    wb, ws = book()
    # Reduced from HMT Annual Report and Accounts Core Tables (#1351): a single
    # sheet with 74 rows prints across two vertical A4 pages in LibreOffice
    # Calc when headings are disabled, while Tables captures the entire
    # continuous used extent. In compare.py, candidate page picking chooses only
    # page 1 and align() compresses all rows into the first page, resulting in
    # a 1.33× scale squash, 80pt vertical displacement, and low SSIM.
    wb, ws = book()
    ws["A1"] = "HM Treasury Core Financial Summary"
    ws["A1"].font = Font(name="Calibri", size=14, bold=True)
    headers = ["Category", "2021-22", "2022-23", "2023-24", "2024-25", "2025-26"]
    for c, h in enumerate(headers, start=1):
        cell = ws.cell(3, c, h)
        cell.font = Font(name="Calibri", size=11, bold=True)
    ws.column_dimensions["A"].width = 30
    for c in "BCDEF":
        ws.column_dimensions[c].width = 14
    for r in range(4, 75):
        ws.cell(r, 1, f"Programme expenditure line {r - 3:02d}")
        for c in range(2, 7):
            ws.cell(r, c, (r * 100) + c * 7)
    save(
        wb,
        "tall-unprinted-sheet",
        "A 74-row sheet without printed headings that spans multiple vertical pages in Calc; isolates continuous viewport vs paginated print comparison",
        headings=False,
    )

    wb, ws = book()
    ws["A1"] = "Financial statements"
    ws["A1"].font = Font(name="Liberation Sans", size=24)
    ws["A4"] = "Income"
    ws["B4"] = "Statement of income"
    ws.column_dimensions["B"].width = 40
    save(wb, "unprinted-headings",
         "Text-only sheet without printed headings; screen headings and trailing whitespace are excluded from comparison",
         headings=False)

    wb, ws = book()
    pivot_rows = [
        ("Region", "Apparel - Sum of Sales", "Electronics - Sum of Sales"),
        ("North", 50, 100),
        ("South", 0, 200),
    ]
    for row_index, row in enumerate(pivot_rows, start=1):
        for col_index, value in enumerate(row, start=1):
            ws.cell(row_index, col_index, value)
    ws.column_dimensions["B"].width = 24
    ws.column_dimensions["C"].width = 27
    save(
        wb,
        "pivot-crosstab",
        "A column-field pivot output: North and South sales by Apparel and Electronics",
    )

    wb, ws = book()
    # Name the face and size, as Excel and Calc always do. openpyxl's bare
    # Font(bold=True) writes a <font> with no name, which Calc draws in its
    # own serif fallback: that measured the fallback, not the style.
    font = lambda **kw: Font(name="Calibri", size=kw.pop("size", 11), **kw)
    ws["A1"] = "Bold"
    ws["A1"].font = font(bold=True)
    ws["A2"] = "Italic"
    ws["A2"].font = font(italic=True)
    ws["A3"] = "Big"
    ws["A3"].font = font(size=20)
    ws["A4"] = "Red"
    ws["A4"].font = font(color="C00000")
    save(wb, "cell-fonts", "Bold, italic, 20pt and red text in A1:A4; row 3 is taller")

    wb, ws = book()
    # Reduced from the July 2026 fiscal-risks introduction (#1326): these
    # font colours live after accent6 in the workbook's theme palette.
    from openpyxl.styles import Color
    ws.column_dimensions["A"].width = 44
    for row, (text, theme) in enumerate(
        (("Hyperlink theme colour", 10), ("Followed hyperlink theme colour", 11)), start=1
    ):
        cell = ws.cell(row, 1, text)
        cell.font = font(color=Color(theme=theme), underline="single")
    save(wb, "hyperlink-theme-colors", "Underlined hyperlink blue and followed-hyperlink purple text")

    wb, ws = book()
    # #3120, reduced from the July 2026 fiscal-risks contents list: indent
    # levels are measured in the workbook's default font, not the cell's.
    ws.column_dimensions["A"].width = 44
    for row, (text, levels, size) in enumerate(
        (("No indent", 0, 11), ("Indent one", 1, 11), ("Indent two", 2, 11), ("Indent six", 6, 11), ("Indent two, 20 pt", 2, 20)),
        start=1,
    ):
        cell = ws.cell(row, 1, text)
        cell.font = font(size=size)
        cell.alignment = Alignment(horizontal="left", indent=levels)
    save(wb, "cell-indent", "Each indent level moves text about one and a half characters right; A5 starts where A3 does")

    wb, ws = book()
    for i, color in enumerate(("FFC7CE", "C6EFCE", "FFEB9C", "BDD7EE"), start=1):
        ws.cell(i, 1, color).fill = PatternFill("solid", fgColor=color)
    save(wb, "fills", "Four cells with pink, green, yellow and blue backgrounds")

    wb, ws = book()
    thin, thick = Side(style="thin"), Side(style="thick")
    ws["B2"] = "thin"
    ws["B2"].border = Border(left=thin, right=thin, top=thin, bottom=thin)
    ws["D2"] = "thick"
    ws["D2"].border = Border(left=thick, right=thick, top=thick, bottom=thick)
    save(wb, "borders", "B2 boxed with a thin border, D2 with a thick one")

    wb, ws = book()
    rows = [(0.153, "0.0%"), (1234.5, '"$"#,##0.00'), (45000, "yyyy-mm-dd"), (0.5, "# ?/?"), (1234567.891, "#,##0.00")]
    for i, (v, fmt) in enumerate(rows, start=1):
        c = ws.cell(i, 1, v)
        c.number_format = fmt
    save(wb, "number-formats", "15.3%, $1,234.50, 2023-03-15, 1/2, 1,234,567.89")

    wb, ws = book()
    for i, h in enumerate(("left", "center", "right"), start=1):
        c = ws.cell(i, 1, h)
        c.alignment = Alignment(horizontal=h)
    ws.column_dimensions["A"].width = 30
    save(wb, "alignment", "Column A is wide; texts sit left, centre and right")

    wb, ws = book()
    ws["A1"] = "Merged A1:C2"
    ws.merge_cells("A1:C2")
    ws["A1"].alignment = Alignment(horizontal="center", vertical="center")
    save(wb, "merged", "One merged block spanning A1:C2 with centred text and no inner gridlines")

    wb, ws = book()
    ws["A1"] = "This long text wraps inside a narrow cell"
    ws["A1"].alignment = Alignment(wrap_text=True)
    ws.column_dimensions["A"].width = 12
    save(wb, "wrap-text", "A1 text wraps onto several lines; row 1 grows")

    # The MenB real workbook (#1325) uses a wide column with Arial 12 as
    # the *workbook default*, not the Calibri 11 assumed by the XLSX width
    # conversion. The Tables capture wraps its heading and shifts the later
    # rows; Calc's printed page clips the heading at the right edge. This
    # isolates the default-font/column-width hypothesis; it does not model
    # the source's stored row heights. Keep the text synthetic.
    wb, ws = book()
    wb._fonts[0] = Font(name="Arial", size=12)
    ws.column_dimensions["A"].width = 100.6640625
    ws["A1"] = "Young adult programme coverage for participating regions up to the end of September"
    ws["A1"].font = Font(name="Arial", size=16, bold=True)
    ws["A1"].alignment = Alignment(wrap_text=True)
    ws["A2"] = "Following section"
    ws["A2"].font = Font(name="Arial", size=12)
    save(wb, "wrap-wide-default-font", "A bold wrapped heading in a wide Arial 12 workbook, followed by a section label")

    wb, ws = book()
    ws["A1"] = "A merged cell with wrapped text needs the combined width of its columns to fit its row."
    ws.merge_cells("A1:B1")
    ws["A1"].alignment = Alignment(wrap_text=True)
    ws.column_dimensions["A"].width = 12
    ws.column_dimensions["B"].width = 12
    save(wb, "wrap-merged", "Wrapped text across merged columns; row height follows the combined column width")

    wb, ws = book()
    ws.column_dimensions["B"].width = 40
    ws.row_dimensions[3].height = 60
    ws["B3"] = "wide and tall"
    save(wb, "col-row-size", "Column B is ~3x default width, row 3 ~3x default height")

    # #2724 (bics-sectoral-consumption-estimates): ~90 one-line rows of
    # Arial 11 at 14.25 pt, Calc's fitted height for that face. The row
    # pitch must match, or the editor shows fewer rows than Calc's page.
    wb, ws = book()
    ws.column_dimensions["A"].width = 40
    for i in range(1, 91):
        ws.cell(i, 1, f"Sector {i}").font = Font(name="Arial", size=11)
        ws.row_dimensions[i].height = 14.25
    save(wb, "row-pitch-optimal", "90 one-line Arial 11 rows at 14.25 pt; row pitch matches LibreOffice's")

    # #2724: text that nearly fills a narrow column. Bold right-aligned
    # "2027-2028" headings and "2.9 - 4.2" range strings sit in 72 px
    # columns under a bold heading centred across all four, with the two
    # label columns merged down over both heading rows.
    wb, ws = book()
    ws.column_dimensions["A"].width = 12
    ws.column_dimensions["B"].width = 40
    for col in "CDEF":
        ws.column_dimensions[col].width = 9.5
    arial, arial_b = Font(name="Arial", size=11), Font(name="Arial", size=11, bold=True)
    for ref, text in (("A1", "Code"), ("B1", "Description"), ("C1", "Range (GWh)")):
        ws[ref] = text
        ws[ref].font = arial_b
        ws[ref].alignment = Alignment(horizontal="center")
    ws.merge_cells("A1:A2")
    ws.merge_cells("B1:B2")
    ws.merge_cells("C1:F1")
    for k, col in enumerate("CDEF"):
        ws[f"{col}2"] = f"{2027 + k}-{2028 + k}"
        ws[f"{col}2"].font = arial_b
        ws[f"{col}2"].alignment = Alignment(horizontal="right")
    for i in range(3, 13):
        ws.cell(i, 1, str(1000 + i)).font = arial
        ws.cell(i, 2, f"Manufacture of item {i}").font = arial
        for k in range(4):
            c = ws.cell(i, 3 + k, f"{i}.{k} - {i + 1}.{k}")
            c.font = arial
            c.alignment = Alignment(horizontal="right")
    save(wb, "narrow-text-columns", "Bold year-range headings and range strings fit 72 px columns, right-aligned under merged headings")

    # #2724, #1343: a sheet wider than the paper. Columns A and B together
    # (12 + 85 chars, about 517 pt) are wider than the A4 portrait text
    # area (about 487 pt), so Calc prints column A alone, then B, then C-F
    # as column strips, each strip down the 85 rows over two pages, the
    # second page short so stitch_sheet_strips() recognises the strips
    # (90 rows exactly fill both pages, and equal-height pages look like
    # one strip). The lab stitches the first page of each strip side by
    # side (compare.stitch_sheet_strips) and scores that against our one
    # continuous grid.
    wb, ws = book()
    ws.page_setup.paperSize = ws.PAPERSIZE_A4
    ws.page_setup.orientation = "portrait"
    ws.sheet_properties.pageSetUpPr.fitToPage = False
    ws.column_dimensions["A"].width = 12
    ws.column_dimensions["B"].width = 85
    for col in "CDEF":
        ws.column_dimensions[col].width = 9.5
    arial = Font(name="Arial", size=11)
    for i in range(1, 86):
        ws.cell(i, 1, str(1000 + i)).font = arial
        ws.cell(i, 2, f"Manufacture of item {i} and related products").font = arial
        for k in range(4):
            c = ws.cell(i, 3 + k, f"{i}.{k} - {i + 1}.{k}")
            c.font = arial
            c.alignment = Alignment(horizontal="right")
    save(wb, "column-strips", "85 rows wider than an A4 portrait page: column A prints alone, then B, then C-F, each strip over two pages with a short final page")

    wb, ws = book()
    for i in range(1, 11):
        ws.cell(i, 1, i * 10)
    ws.conditional_formatting.add(
        "A1:A10", CellIsRule(operator="greaterThan", formula=["50"], fill=PatternFill("solid", bgColor="FFC7CE"))
    )
    save(wb, "conditional", "A6:A10 (values > 50) are pink; A1:A5 are not")

    # TBL-003: a value filter over a labeled column (only North shows;
    # South/East rows are hidden by the filter, not by hand) plus a
    # conditional rule owned by the later sheet — the visible
    # filtered/cleared comparison for worksheet-scoped rules and
    # persistent filters.
    wb, ws = book()
    for r, (region, amount) in enumerate(
        (("Region", "Amount"), ("North", 10), ("South", 20), ("North", 30), ("East", 40)), start=1
    ):
        ws.cell(r, 1, region)
        ws.cell(r, 2, amount)
    ws.auto_filter.ref = "A1:B5"
    ws.auto_filter.add_filter_column(0, ["North"])
    # openpyxl writes the criteria only; Excel also stores the rows the
    # filter hides as hidden="1". Without that LibreOffice does not
    # re-apply the filter on load and shows every row, so the reference
    # image contradicted the fixture's own description.
    for hidden_row in (3, 5):
        ws.row_dimensions[hidden_row].hidden = True
    later = wb.create_sheet("Later")
    for i in range(1, 6):
        later.cell(i, 1, i * 10)
    later.conditional_formatting.add(
        "A1:A5", CellIsRule(operator="greaterThan", formula=["25"], fill=PatternFill("solid", bgColor="FFC7CE"))
    )
    save(wb, "filtered", "Only the North rows show (South/East filtered out); the Later sheet carries its own pink rule")

    wb, ws = book()
    for r in range(1, 40):
        for c in range(1, 10):
            ws.cell(r, c, f"{r},{c}")
    ws.freeze_panes = "B2"
    # Saved scrolled: the pane after the freeze starts at E20, so the view
    # is row 1 and column A (frozen) beside E20:I39. A print can't scroll,
    # but print titles are the print form of a freeze: with row 1 and
    # column A repeated and the print area E20:I39, Calc prints exactly
    # that view. Without frozen panes the grid shows A1:I39 instead and
    # most of the words are missing, so this can't pass by accident.
    ws.sheet_view.pane.topLeftCell = "E20"
    ws.print_title_rows = "1:1"
    ws.print_title_cols = "A:A"
    ws.print_area = "E20:I39"
    save(wb, "frozen", "Row 1 and column A stay put beside E20:I39 (the view is saved scrolled there), with freeze lines")

    wb, ws = book()
    from openpyxl.chart import BarChart, Reference

    for i, v in enumerate((3, 7, 5, 9), start=1):
        ws.cell(i, 1, f"Q{i}")
        ws.cell(i, 2, v)
    ch = BarChart()
    ch.add_data(Reference(ws, min_col=2, min_row=1, max_row=4))
    ch.set_categories(Reference(ws, min_col=1, min_row=1, max_row=4))
    # Small enough that LibreOffice's printed range (to column I) holds the
    # whole chart; at openpyxl's default 15 cm it clipped the fourth bar.
    ch.width, ch.height = 9, 6
    ws.add_chart(ch, "D2")
    save(wb, "chart", "A bar chart with four bars (3,7,5,9) anchored at D2")

    # The other chart kinds Excel and Calc share, on the same data and at
    # the same size, so each compares against LibreOffice the way the bar
    # chart does.
    from openpyxl.chart import AreaChart, LineChart, PieChart, ScatterChart, Series

    for name, make, what in (
        ("chart-line", LineChart, "A line chart through 3,7,5,9 over Q1..Q4 anchored at D2"),
        ("chart-area", AreaChart, "An area chart of 3,7,5,9 over Q1..Q4 anchored at D2"),
        ("chart-pie", PieChart, "A pie chart of 3,7,5,9 (Q1..Q4) with its legend, anchored at D2"),
    ):
        wb, ws = book()
        for i, v in enumerate((3, 7, 5, 9), start=1):
            ws.cell(i, 1, f"Q{i}")
            ws.cell(i, 2, v)
        ch = make()
        ch.add_data(Reference(ws, min_col=2, min_row=1, max_row=4))
        ch.set_categories(Reference(ws, min_col=1, min_row=1, max_row=4))
        if make is LineChart:
            # Straight segments, as a new line chart draws in Excel and
            # Calc; openpyxl marks its series smooth.
            ch.series[0].smooth = False
        ch.width, ch.height = 9, 6
        ws.add_chart(ch, "D2")
        save(wb, name, what)

    wb, ws = book()
    for i, (x, y) in enumerate(((1, 3), (2.5, 7), (4, 5), (6, 9)), start=1):
        ws.cell(i, 1, x)
        ws.cell(i, 2, y)
    ch = ScatterChart()
    series = Series(Reference(ws, min_col=2, min_row=1, max_row=4), Reference(ws, min_col=1, min_row=1, max_row=4))
    # Points only, as Calc's and Excel's default XY chart draws them.
    series.marker.symbol = "circle"
    series.marker.size = 7
    series.marker.graphicalProperties.solidFill = "4F81BD"
    series.marker.graphicalProperties.line.solidFill = "4F81BD"
    series.graphicalProperties.line.noFill = True
    ch.series.append(series)
    ch.width, ch.height = 9, 6
    ws.add_chart(ch, "D2")
    save(wb, "chart-scatter", "An XY scatter of (1,3) (2.5,7) (4,5) (6,9) as points, anchored at D2")

    # TBL-002: two named series with a bottom legend, so a visual
    # comparison covers multi-series legends — what the single-series
    # fixtures above cannot show. (No chart/axis titles: neither these
    # fixtures nor the grid's chart drawing carry them.)
    from openpyxl.chart.series import SeriesLabel
    wb, ws = book()
    for i, (q, a, b) in enumerate((("Q1", 3, 2), ("Q2", 7, 5), ("Q3", 5, 6), ("Q4", 9, 4)), start=1):
        ws.cell(i, 1, q)
        ws.cell(i, 2, a)
        ws.cell(i, 3, b)
    ch = BarChart()
    ch.legend.position = "b"
    ch.add_data(Reference(ws, min_col=2, min_row=1, max_row=4), titles_from_data=False)
    ch.series[0].title = SeriesLabel(v="Sales")
    ch.add_data(Reference(ws, min_col=3, min_row=1, max_row=4), titles_from_data=False)
    ch.series[1].title = SeriesLabel(v="Plan")
    ch.set_categories(Reference(ws, min_col=1, min_row=1, max_row=4))
    ch.width, ch.height = 9, 6
    ws.add_chart(ch, "D2")
    save(wb, "chart-multi", "A bar chart of Sales (3,7,5,9) and Plan (2,5,6,4) over Q1..Q4 with a bottom legend, anchored at D2")

    # Reduced from Schedule of musts 2026 (#1323):
    # an unheaded bordered worksheet with 4 columns (widths 13, 115, 26, 49)
    # and 16 rows enclosed by thin borders across all cells.
    # In LibreOffice Calc, headings are disabled (headings=False) so no row
    # numbers (1..N) or column letters (A..D) are printed. However, because
    # all cells have unbroken borders, lo_cell_box() finds >= 3 long lines along
    # both axes and erroneously treats row 1 and column A as heading boxes,
    # cropping them out of the LibreOffice reference image. Meanwhile,
    # Tables' on-screen capture (A-1.png) retains row 1 and column A past
    # our_cell_origin (ox=40, oy=20). When align() resamples A-1.png onto
    # the reference, row 1 is mapped to row 2 and col A to col B, causing
    # a 148pt displacement, scale 1.77×, and SSIM 0.06.
    wb, ws = book()
    ws.title = "Schedule of Musts"
    ws.page_setup.orientation = ws.ORIENTATION_LANDSCAPE
    ws.column_dimensions["A"].width = 13
    ws.column_dimensions["B"].width = 115
    ws.column_dimensions["C"].width = 26
    ws.column_dimensions["D"].width = 49

    thin_border = Border(
        left=Side(style="thin", color="000000"),
        right=Side(style="thin", color="000000"),
        top=Side(style="thin", color="000000"),
        bottom=Side(style="thin", color="000000"),
    )
    section_fill = PatternFill(start_color="D9D9D9", end_color="D9D9D9", fill_type="solid")

    ws.cell(1, 1, "Schedule of Musts 2026").font = Font(name="Arial", size=24, bold=True)
    ws.cell(1, 4, "Fully compliant").font = Font(name="Arial", size=18, bold=True)
    ws.cell(
        2,
        1,
        "These are the requirements in the Academy Trust Handbook brought together into one list: the 'musts'.",
    ).font = Font(name="Arial", size=11)
    ws.cell(
        3,
        1,
        "References to the relevant sections are included, which must be read in full.",
    ).font = Font(name="Arial", size=11)

    headers = [
        "Paragraph",
        "Requirement",
        "In Place:\n- Fully compliant\n- Working towards\n- Not in place",
        "Comments\nAction to take",
    ]
    for c_idx, h in enumerate(headers, start=1):
        cell = ws.cell(4, c_idx, h)
        cell.font = Font(name="Arial", size=11, bold=True)
        cell.alignment = Alignment(wrap_text=True, vertical="center")

    sec_title = "Top 10 ‘musts’ for chairs and other trustees"
    ws.cell(5, 1, sec_title).font = Font(name="Arial", size=11, bold=True)

    musts = [
        (
            "1.11 and 1.12",
            "Apply highest standards of conduct and ensure robust governance, comply with charitable objects, with duties as company directors, with charity law and the funding agreement.",
            "Fully compliant",
            "",
        ),
        ("2.3", "Ensure the board of trustees meets at least three times a year.", "Fully compliant", ""),
        ("2.4", "Approve a written scheme of delegation of financial powers.", "Fully compliant", ""),
        (
            "2.10",
            "Ensure the board approves a balanced budget for the financial year and minutes their approval",
            "Fully compliant",
            "",
        ),
        (
            "2.19 and 2.20",
            "Share management accounts with the chair of trustees monthly and consider when the board meets, taking action to maintain financial viability",
            "Fully compliant",
            "",
        ),
        (
            "2.31 to 2.33",
            "Ensure decisions about executive pay follow a robust evidence-based process, that is documented in an agreed pay policy, reflecting the individual's role and responsibilities, and that the approach to pay is transparent, proportionate and defensible. Does not increase at a faster rate that that of teachers.",
            "Fully compliant",
            "",
        ),
        (
            "3.6 to 3.14",
            "Appoint an audit and risk committee (either dedicated or combined with another committee) to advise on the adequacy of the trust's controls and risks.",
            "Fully compliant",
            "",
        ),
        ("4.4", "Submit audited accounts to DfE by 31 December", "Fully compliant", ""),
        (
            "4.14",
            "Ensure an appropriate, reasonable and timely response to findings by auditors, taking opportunities to strengthen financial management and control",
            "Fully compliant",
            "",
        ),
        (
            "5.36 to 5.56",
            "Manage conflicts of interest, be even-handed with related parties, and ensure goods or services provided by them are at no more than cost, beyond the limits in this handbook",
            "Fully compliant",
            "",
        ),
        ("Roles and responsibilities", "", "", ""),
    ]

    for offset, (para, req, status, comments) in enumerate(musts, start=6):
        c1 = ws.cell(offset, 1, para)
        c1.font = Font(name="Arial", size=11, bold=(offset == 16))
        c2 = ws.cell(offset, 2, req)
        c2.font = Font(name="Arial", size=11)
        c2.alignment = Alignment(wrap_text=True, vertical="center")
        c3 = ws.cell(offset, 3, status)
        c3.font = Font(name="Arial", size=11)
        c3.alignment = Alignment(horizontal="center", vertical="center")
        c4 = ws.cell(offset, 4, comments)
        c4.font = Font(name="Arial", size=11)

    for r in range(1, 17):
        for c in range(1, 5):
            ws.cell(r, c).border = thin_border
            if r in (5, 16):
                ws.cell(r, c).fill = section_fill

    save(
        wb,
        "unheaded-bordered-musts",
        "A 4-column unheaded landscape schedule with full cell borders across rows 1..16; isolates lo_cell_box line-detection false positive on unheaded bordered tables",
        headings=False,
    )


# ── Decks (pptx) ──────────────────────────────────────────────────────────
# The letters and decks fixtures live in sibling modules; they read shared
# state through `core`, a live view of this module's globals (works whether it
# is run as a script, imported, or loaded by file path).
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import fixtures_decks  # noqa: E402, I001
import fixtures_letters  # noqa: E402



class _Core:
    """Live view of this module's globals (so `fixtures.OUT = ...` is seen)."""

    def __getattr__(self, name):
        return globals()[name]


fixtures_letters.core = fixtures_decks.core = _Core()
letters = fixtures_letters.letters
letters_floating_image_gap = fixtures_letters.letters_floating_image_gap
letters_odt_page_break_spacing = fixtures_letters.letters_odt_page_break_spacing
letters_odt_list_hanging = fixtures_letters.letters_odt_list_hanging
letters_odt_footer_box_height = fixtures_letters.letters_odt_footer_box_height
letters_odt_footer_master_switch = fixtures_letters.letters_odt_footer_master_switch
decks = fixtures_decks.decks


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("out", nargs="?")  # read above, as OUT
    ap.add_argument("--shard", type=parse_shard, help="I/N: list only this shard of the fixtures")
    args = ap.parse_args()
    os.makedirs(OUT, exist_ok=True)
    img = test_image(os.path.join(OUT, "test-image.png"))
    letters(img)
    letters_odt_page_break_spacing()
    letters_odt_list_hanging()
    letters_odt_footer_box_height()
    letters_odt_footer_master_switch()
    letters_floating_image_gap(img)
    tables(img)
    decks(img)
    # Every fixture, whatever the shard: compare.py reports a baselined id
    # that is not among them (#3022). The journeys of an earlier run are gone.
    with open(os.path.join(OUT, "generated.json"), "w") as f:
        json.dump([f"{fx['app']}/{fx['feature']}" for fx in MANIFEST], f, indent=2)
    if os.path.exists(os.path.join(OUT, "journeys.json")):
        os.remove(os.path.join(OUT, "journeys.json"))
    if args.shard:  # every file is written; the lab runs what is listed
        MANIFEST[:] = fixture_shard(MANIFEST, *args.shard)
    with open(os.path.join(OUT, "manifest.json"), "w") as f:
        json.dump(MANIFEST, f, indent=2)
    print(f"{len(MANIFEST)} fixtures -> {OUT}")


if __name__ == "__main__":
    main()
