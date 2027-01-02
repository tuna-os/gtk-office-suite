"""Decks render-lab fixtures (pptx).

Split out of fixtures.py (a merge hotspot). Shared state (OUT, MANIFEST,
add, test_image) lives in fixtures.py; it binds itself here as `core` when
it loads, so setting fixtures.OUT still redirects every fixture.
"""

import io
import os

from PIL import Image, ImageDraw

core = None  # the fixtures module; bound by fixtures.py at import


# ── Decks (pptx) ──────────────────────────────────────────────────────────
def decks(img):
    from pptx import Presentation
    from pptx.dml.color import RGBColor
    from pptx.chart.data import CategoryChartData
    from pptx.enum.chart import XL_CHART_TYPE
    from pptx.enum.dml import MSO_THEME_COLOR
    from pptx.enum.shapes import MSO_SHAPE
    from pptx.oxml.ns import qn
    from pptx.util import Emu, Inches, Pt

    d = os.path.join(core.OUT, "decks")
    os.makedirs(d, exist_ok=True)

    def deck():
        p = Presentation()
        p.slide_width, p.slide_height = Inches(13.333), Inches(7.5)
        return p

    def fixed_box(tf):
        # python-pptx's add_textbox writes wrap="none" + spAutoFit. On open
        # LibreOffice re-fits such a box around its centre, moving the text
        # hundreds of points; PowerPoint (and Decks) keep the stored
        # geometry. That is autofit behaviour, not what these fixtures test,
        # so their boxes wrap and don't resize: then every renderer agrees
        # on where the box is.
        from pptx.enum.text import MSO_AUTO_SIZE
        tf.word_wrap = True
        tf.auto_size = MSO_AUTO_SIZE.NONE

    def save(p, name, expect):
        path = os.path.join(d, f"{name}.pptx")
        p.save(path)
        core.add("decks", name, path, expect)

    p = deck()
    s = p.slides.add_slide(p.slide_layouts[0])
    s.shapes.title.text = "Title Slide"
    s.placeholders[1].text = "Subtitle text"
    save(p, "title-layout", "Large centred title and smaller subtitle from the layout placeholders")

    p = deck()
    s = p.slides.add_slide(p.slide_layouts[1])
    s.shapes.title.text = "Bullets"
    body = s.placeholders[1].text_frame
    body.text = "First point"
    for t, lvl in (("Second point", 0), ("Sub point", 1)):
        para = body.add_paragraph()
        para.text, para.level = t, lvl
    save(p, "bullets", "Title plus a bulleted body; 'Sub point' is indented a level")

    p = deck()
    s = p.slides.add_slide(p.slide_layouts[1])
    s.shapes.title.text = "Autofit"
    body = s.placeholders[1].text_frame
    body.text = "Point 1"
    for i in range(2, 11):
        body.add_paragraph().text = f"Point {i}"
    # What PowerPoint records after shrinking an overflowing body: 62.5%
    # text, 20% less line spacing. Stated, not computed by the renderer.
    from lxml import etree
    fit = etree.SubElement(body._bodyPr, qn("a:normAutofit"))
    fit.set("fontScale", "62500")
    fit.set("lnSpcReduction", "20000")
    save(p, "autofit", "Ten bullets shrunk to fit the body: 62.5% text, lines 20% closer")

    # Reduction of the real annual-report deck's title offset (#1393): the
    # master centres the title, the layout top-anchors its ctrTitle, and the
    # slide shrinks the text with normAutofit. The anchor must come from the
    # layout (nearest ancestor), not the master.
    p = deck()
    p.slide_master.placeholders[0].text_frame._bodyPr.set("anchor", "ctr")
    s = p.slides.add_slide(p.slide_layouts[0])
    for ph in p.slide_layouts[0].placeholders:
        if ph.placeholder_format.type is not None and "TITLE" in str(ph.placeholder_format.type):
            ph.text_frame._bodyPr.set("anchor", "t")
            break
    s.shapes.title.text = "Centre title"
    s.shapes.title.text_frame.paragraphs[0].runs[0].font.size = Pt(48)
    fit = etree.SubElement(s.shapes.title.text_frame._bodyPr, qn("a:normAutofit"))
    fit.set("fontScale", "90000")
    save(
        p,
        "ctrtitle-autofit-anchor",
        "A 48pt centre title shrunk to 90%, top-anchored by its layout over a centred master: the text sits at the top of the box",
    )

    # Reduction of #1399's title slide: a ctrTitle stored with
    # normAutofit fontScale 90000 holding two wide all-caps 53pt runs and a
    # smaller 31pt subtitle run, separated by line breaks. Impress draws the caps title at
    # full size over three lines; the stored 90% must not narrow it to two.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[0])
    t = s.shapes.title
    t.left, t.top, t.width, t.height = Emu(393336), Emu(1477350), Emu(10297766), Emu(2387600)
    tf = t.text_frame
    para = tf.paragraphs[0]
    r = para.add_run()
    r.text = "Staffing Support Division"
    para.add_line_break()
    r2 = para.add_run()
    r2.text = "annual Questionnaire results"
    para.add_line_break()
    r3 = para.add_run()
    r3.text = "Satisfaction with PSC Staffing Support Services"
    for run, size in ((r, 53), (r2, 53), (r3, 31)):
        run.font.size, run.font.bold = Pt(size), True
        if size == 53:
            run._r.get_or_add_rPr().set("cap", "all")
    fit = etree.SubElement(tf._bodyPr, qn("a:normAutofit"))
    fit.set("fontScale", "90000")
    save(
        p,
        "autofit-caps-title",
        "A 53pt bold all-caps title with a stored 90% normAutofit is measured against LibreOffice for wrapping and position, including the y of the 31pt subtitle line below it (target: same wrap and y)",
    )

    # Reduces #1393's hyperlink diff: a run with an external link must be
    # drawn in the theme hyperlink colour and underlined, not plain black.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    tb = s.shapes.add_textbox(Inches(1), Inches(1), Inches(11), Inches(1.5)).text_frame
    fixed_box(tb)
    para = tb.paragraphs[0]
    for text, link in (("Plain text, ", False), ("an external link", True), (", plain text again", False)):
        r = para.add_run()
        r.text = text
        r.font.size = Pt(24)
        if link:
            r.hyperlink.address = "https://example.org/"
    save(
        p,
        "hyperlink-theme-colour",
        "One line of 24pt black text whose middle run is an external link, drawn in the theme hyperlink colour and underlined as LibreOffice does",
    )

    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    tb = s.shapes.add_textbox(Inches(1), Inches(1), Inches(8), Inches(3)).text_frame
    fixed_box(tb)
    for i, (size, rgb) in enumerate(((14, (0, 0, 0)), (32, (200, 0, 0)), (54, (0, 0, 200)))):
        para = tb.paragraphs[0] if i == 0 else tb.add_paragraph()
        r = para.add_run()
        r.text = f"{size}pt"
        r.font.size = Pt(size)
        r.font.color.rgb = RGBColor(*rgb)
    save(p, "text-styles", "Three lines: 14pt black, 32pt red, 54pt blue")

    # Explicit tab stops (a:tabLst, #2992): one-line boxes holding A<tab>B<tab>C
    # with a stop 2in on, measured from the paragraph's marL. The fifth states
    # an indent, at which Impress drops the list. With a bullet or number it
    # keeps the list whatever the indent, and measures from the box's edge.
    # A, B and C are words: OCR reads lone letters differently by machine, and
    # two misread on a line score it as lost.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    hang = {"marL": "342900", "indent": "-342900"}
    for i, (align, attrs, bullet) in enumerate((
        ("l", {}, None), ("l", {"marL": "914400"}, None), ("ctr", {}, None), ("r", {}, None),
        ("l", {"indent": "0"}, None),
        ("l", hang, ("a:buChar", "char", "\u2022")), ("l", hang, ("a:buAutoNum", "type", "arabicPeriod")),
    )):
        tf = s.shapes.add_textbox(Inches(1), Inches(0.4 + 0.9 * i), Inches(8), Inches(0.6)).text_frame
        fixed_box(tf)
        tf.margin_left = 0
        tf.text = "Net\tTax\tSum"
        for run in tf.paragraphs[0].runs:
            run.font.size = Pt(32)
        ppr = tf.paragraphs[0]._p.get_or_add_pPr()
        for key, value in attrs.items():
            ppr.set(key, value)
        if bullet:
            etree.SubElement(ppr, qn(bullet[0])).set(bullet[1], bullet[2])
        tab = etree.SubElement(etree.SubElement(ppr, qn("a:tabLst")), qn("a:tab"))
        tab.set("pos", "1828800")
        tab.set("algn", align)
    save(p, "tab-stops",
         "Seven lines of 'Net Tax Sum' with Tax at a 2in tab stop: left aligned; the same 1in further right (marL); "
         "Tax centred on the stop; Tax ending at it; then one which states indent=0, with Tax at the first default stop; "
         "a bulleted and a numbered line with Tax 2in from the box's edge, as on the first")

    # Line spacing (#2353): Office's themes set text at 90%; a paragraph may
    # set its own. Three wrapped paragraphs at 90%, 100% and 150%, side by
    # side, so each column's lines sit at their own pitch.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    words = "Line spacing sets how far apart the lines of one paragraph sit, from tight to open."
    for i, spacing in enumerate((0.9, 1.0, 1.5)):
        tf = s.shapes.add_textbox(Inches(0.6 + i * 4.2), Inches(1.5), Inches(3.8), Inches(4.5)).text_frame
        fixed_box(tf)
        para = tf.paragraphs[0]
        para.line_spacing = spacing
        r = para.add_run()
        r.text = words
        r.font.size = Pt(24)
    save(p, "line-spacing", "Three 24pt paragraphs wrapped over several lines at 90%, 100% and 150% line spacing")

    from pptx.enum.text import PP_ALIGN

    # Exact line spacing (#1407): reduction of the "0%" value-axis label on
    # slide 1 of the overpayment dashboard, which sits ~3pt off under exact
    # (a:spcPts) spacing. Right-aligned 12pt labels in narrow boxes with a
    # right margin (marR), spaced below and above the single line height,
    # plus a wrapped two-line paragraph to show the gap between lines.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    cases = (("0%", 9), ("25%", 20), ("50%", 9), ("100%", 20))
    for i, (label, pts) in enumerate(cases):
        tf = s.shapes.add_textbox(Inches(0.6 + i * 1.6), Inches(1.5), Inches(1.2), Inches(0.8)).text_frame
        fixed_box(tf)
        para = tf.paragraphs[0]
        para.alignment = PP_ALIGN.RIGHT
        para.line_spacing = Pt(pts)
        para._p.get_or_add_pPr().set("marR", str(int(Inches(0.1))))
        r = para.add_run()
        r.text = label
        r.font.size = Pt(12)
    for i, pts in enumerate((9, 20)):
        tf = s.shapes.add_textbox(Inches(0.6 + i * 3.2), Inches(3.5), Inches(1.2), Inches(1.6)).text_frame
        fixed_box(tf)
        para = tf.paragraphs[0]
        para.alignment = PP_ALIGN.RIGHT
        para.line_spacing = Pt(pts)
        para._p.get_or_add_pPr().set("marR", str(int(Inches(0.1))))
        r = para.add_run()
        r.text = "Two wrapped lines"
        r.font.size = Pt(12)
    save(p, "exact-line-spacing", "Four right-aligned 12pt labels (0%, 25%, 50%, 100%) at exact 9pt and 20pt line spacing with a 0.1in right margin, then two wrapped two-line paragraphs at exact 9pt and 20pt: first line sits at the exact line height, lines 9pt or 20pt apart")

    # DCK-004, reduced from the HR and pay monthly status report: its
    # highlights are one text box set in two columns (a:bodyPr numCol="2").
    # Decks ran the text down one column the box's width and off its foot.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    box = s.shapes.add_textbox(Inches(0.5), Inches(0.6), Inches(9), Inches(2.4))
    tb = box.text_frame
    fixed_box(tb)
    tb.word_wrap = True
    body_pr = tb._txBody.bodyPr
    body_pr.set("numCol", "2")
    body_pr.set("spcCol", "228600")
    for k in range(8):
        para = tb.paragraphs[0] if k == 0 else tb.add_paragraph()
        run = para.add_run()
        run.text = f"Item {k + 1}: the workstream reported its progress this period."
        run.font.size = Pt(16)
    save(p, "text-columns",
         "Eight 16pt paragraphs in one box set in two columns: items 1 to 4 down the left, 5 to 8 down the right")

    # Reduction of slide 2 of the overpayment dashboard (#1407): the small
    # 6.5-10pt accessible-text captions that tier A misses words from, at the
    # original's slide size so the pixel size of the text matches.
    from pptx.util import Emu
    from pptx.oxml import parse_xml as _parse

    ns_a = 'xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"'
    p = deck()
    p.slide_width, p.slide_height = Emu(12801600), Emu(7772400)
    s = p.slides.add_slide(p.slide_layouts[6])

    def style_run(run, size, font, bold=False):
        run.font.size = Pt(size)
        run.font.name = font
        run.font.bold = bold
        run.font.color.rgb = RGBColor(0, 0, 0)

    def bullet(para, mar_l, indent, font):
        pPr = para._p.get_or_add_pPr()
        pPr.set("marL", str(mar_l))
        pPr.set("indent", str(indent))
        pPr.append(_parse(f'<a:buFont {ns_a} typeface="{font}"/>'))
        pPr.append(_parse(f'<a:buChar {ns_a} char="•"/>'))

    # (1) the title line, a plain text box with no left inset
    box = s.shapes.add_textbox(Emu(2725503), Emu(142234), Emu(7200000), Emu(216000))
    tf = box.text_frame
    fixed_box(tf)
    tf._txBody.bodyPr.set("lIns", "0")
    para = tf.paragraphs[0]
    para._p.get_or_add_pPr().set("algn", "l")
    for text, bold in (("Slide title", True),
                       (": 2019 Overpayment Project - Progress Dashboard ;  D", False),
                       ("ate:", True), (" January 1, 2025", False)):
        style_run(para.add_run(), 10, "Arial", bold)
        para.runs[-1].text = text

    def caption_box(x, y, w, h, cols):
        sh = s.shapes.add_shape(MSO_SHAPE.RECTANGLE, Emu(x), Emu(y), Emu(w), Emu(h))
        sh.fill.solid()
        sh.fill.fore_color.rgb = RGBColor(0xDA, 0xE3, 0xF3)
        sh.line.fill.background()
        tf = sh.text_frame
        fixed_box(tf)
        bp = tf._txBody.bodyPr
        for k, v in (("lIns", "49932"), ("rIns", "49932"), ("tIns", "24966"),
                     ("bIns", "24966"), ("numCol", str(cols)), ("anchor", "ctr")):
            bp.set(k, v)
        return tf

    # (2) three-column caption: a heading, a sentence and five bullets
    tf = caption_box(2830490, 375544, 7022542, 353195, 3)
    items = [("Top right: Title: Progress by Stream", True, False),
             ("Vertical stacked bar chart for each stream, with each bar showing the following proportions :", False, False)]
    items += [(t, False, True) for t in (
        "Completed (dark blue)", "To Validate (light blue)",
        "Pending Client Response (orange)", "Response Received (yellow)",
        "Response In Progress (gray)")]
    for k, (text, bold, bulleted) in enumerate(items):
        para = tf.paragraphs[0] if k == 0 else tf.add_paragraph()
        if bulleted:
            bullet(para, 187244, -187244, "Arial")
        style_run(para.add_run(), 6.56, "Arial", bold)
        para.runs[-1].text = text

    # (3) one-column caption at the far right, 60 (0.6pt) space before each paragraph
    tf = caption_box(9987981, 375838, 926690, 1199067, 1)
    items = [("Text at top, far right:", True, False),
             ("PRIs Validated: 4,271, equivalent to  19.4% of initial total", False, True),
             ("Overpayment Amounts Validated: 31.7 million dollars, equivalent to 48.7% of initial total", False, True)]
    for k, (text, bold, bulleted) in enumerate(items):
        para = tf.paragraphs[0] if k == 0 else tf.add_paragraph()
        pPr = para._p.get_or_add_pPr()
        if not bulleted:
            pPr.set("algn", "ctr")
        pPr.append(_parse(f'<a:spcBef {ns_a}><a:spcPts val="60"/></a:spcBef>'))
        if bulleted:
            bullet(para, 100556, -93622, "Calibri")
            pPr.remove(pPr.find(qn("a:buFont")))
        style_run(para.add_run(), 6.56, "Calibri", bold)
        para.runs[-1].text = text
    save(p, "small-caption-text",
         "Slide-title line at the top (10pt, bold 'Slide title' and 'ate:'), a light-blue three-column caption below it (heading and sentence in column 1, five bullets after) and a narrow light-blue caption at the far right with a centred bold heading and two bullets: every word legible, none clipped or overlapping, text centred vertically in each box")

    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    for kind, x, color in ((MSO_SHAPE.RECTANGLE, 1, (220, 40, 40)), (MSO_SHAPE.OVAL, 5, (40, 160, 60)), (MSO_SHAPE.ROUNDED_RECTANGLE, 9, (40, 80, 220))):
        sh = s.shapes.add_shape(kind, Inches(x), Inches(2), Inches(3), Inches(2))
        sh.fill.solid()
        sh.fill.fore_color.rgb = RGBColor(*color)
    save(p, "shapes", "Red rectangle, green ellipse, blue rounded rectangle in a row")

    # Shape effects (#2332): an outer shadow straight down-right, a blurred
    # one, a shadow fixed to the slide under a turned shape, and a glow.
    # python-pptx has no effects API, so each a:effectLst is written into
    # the shape's spPr, after its fill, where CT_ShapeProperties puts it.
    from pptx.oxml import parse_xml

    a_ns = 'xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"'
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    effects = (
        (MSO_SHAPE.RECTANGLE, 1.0, 0, '<a:outerShdw dist="152400" dir="2700000" algn="ctr" rotWithShape="0"><a:srgbClr val="000000"><a:alpha val="60000"/></a:srgbClr></a:outerShdw>'),
        (MSO_SHAPE.OVAL, 4.2, 0, '<a:outerShdw blurRad="190500" dist="114300" dir="5400000" algn="ctr" rotWithShape="0"><a:srgbClr val="000000"><a:alpha val="50000"/></a:srgbClr></a:outerShdw>'),
        (MSO_SHAPE.RECTANGLE, 7.4, 30, '<a:outerShdw dist="152400" dir="2700000" algn="ctr" rotWithShape="0"><a:srgbClr val="000000"><a:alpha val="60000"/></a:srgbClr></a:outerShdw>'),
        (MSO_SHAPE.OVAL, 10.6, 0, '<a:glow rad="190500"><a:srgbClr val="00B0F0"><a:alpha val="60000"/></a:srgbClr></a:glow>'),
    )
    for kind, x, turn, effect in effects:
        sh = s.shapes.add_shape(kind, Inches(x), Inches(2.5), Inches(2.2), Inches(2.0))
        sh.fill.solid()
        sh.fill.fore_color.rgb = RGBColor(40, 80, 220)
        sh.line.fill.background()
        sh.rotation = turn
        sh._element.spPr.append(parse_xml(f"<a:effectLst {a_ns}>{effect}</a:effectLst>"))
    save(p, "shape-effects", "Blue shapes with a shadow, a blurred shadow, a turned shape's slide-fixed shadow, and a glow")

    # Text on shapes (the pay-centre innovation deck): an oval's text wraps
    # in its inscribed rectangle, in the white its style's fontRef gives it
    # (python-pptx's autoshapes carry `a:fontRef idx="minor"` with lt1),
    # and Wingdings bullets with no margin to hang in (marL 0, indent
    # -285750) draw as the squares and diamonds they show, beside the text.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    for x, words in ((6.8, "Since January 2024, the team processed 22,478 cases using bulk processing and the tool."),
                     (10.0, "Total of approximately 2,938 hours of manual work avoided")):
        sh = s.shapes.add_shape(MSO_SHAPE.OVAL, Inches(x), Inches(2.2), Inches(3.0), Inches(2.4))
        sh.fill.solid()
        sh.fill.fore_color.rgb = RGBColor(0x1F, 0x38, 0x64)
        sh.text_frame.word_wrap = True
        r = sh.text_frame.paragraphs[0].add_run()
        r.text = words
        r.font.size = Pt(16)
    box = s.shapes.add_textbox(Inches(0.8), Inches(2.2), Inches(5.6), Inches(2.4))
    box.text_frame.word_wrap = True
    for i, (char, words) in enumerate((("§", "14,634 Cases - Inside Service Standard"), ("§", "15,573 Cases - Aged Intake"),
                                       ("§", "42,898 Cases - Backlog over a year"), ("v", "Reduction of 21,675 cases"))):
        para = box.text_frame.paragraphs[0] if i == 0 else box.text_frame.add_paragraph()
        para._p.insert(0, parse_xml(
            f'<a:pPr {a_ns} indent="-285750"><a:buFont typeface="Wingdings" pitchFamily="2" charset="2"/><a:buChar char="{char}"/></a:pPr>'))
        r = para.add_run()
        r.text = words
        r.font.size = Pt(18)
    save(p, "shape-text", "White text wrapped inside two navy ovals; four Wingdings-bulleted lines (three squares, a diamond) beside their text")

    # Translucent fills (#2350): 79 shape fills across 12 real decks carry
    # a:alpha, as the CNSC roundtable's boxes at 75% over a navy slide. Two
    # overlapping boxes at 50% and 75% over a navy band, so both the band
    # and each other show through.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    band = s.shapes.add_shape(MSO_SHAPE.RECTANGLE, Inches(0), Inches(1.5), Inches(13.333), Inches(4.5))
    band.fill.solid()
    band.fill.fore_color.rgb = RGBColor(0x16, 0x26, 0x3E)
    band.line.fill.background()
    for x, rgb, alpha in ((1.5, "C0504D", 50000), (4.5, "F2C14E", 75000)):
        sh = s.shapes.add_shape(MSO_SHAPE.RECTANGLE, Inches(x), Inches(0.8), Inches(4.5), Inches(4.0))
        sh.line.fill.background()
        # After the geometry, before the outline, as CT_ShapeProperties orders them.
        sh._element.spPr.find(qn("a:prstGeom")).addnext(parse_xml(f'<a:solidFill {a_ns}><a:srgbClr val="{rgb}"><a:alpha val="{alpha}"/></a:srgbClr></a:solidFill>'))
    # python-pptx's p:style names the theme's shadow (effectRef idx 2),
    # which LibreOffice draws; the fills are what this fixture is about.
    for sh in s.shapes:
        sh._element.remove(sh._element.find(qn("p:style")))
    save(p, "translucent-fill", "A red box at 50% and a gold box at 75% overlap each other and a navy band that shows through them")

    # The presets drawn with BetterOffice's DrawingML outlines
    # (decks-core shape.rs, borrowed_outline): stars, polygons, arrows,
    # a donut's hole, a cube's faces, callouts. Without them each was its box.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    presets = ["star4", "star6", "star8", "star10", "star12",
               "heptagon", "decagon", "dodecagon", "leftRightArrow", "bentArrow",
               "corner", "foldedCorner", "noSmoking", "donut", "cube",
               "flowChartTerminator", "wedgeRoundRectCallout", "wedgeEllipseCallout", "cloudCallout", "mathMultiply"]
    for i, prst in enumerate(presets):
        sh = s.shapes.add_shape(MSO_SHAPE.RECTANGLE, Inches(0.4 + (i % 5) * 2.6), Inches(0.4 + (i // 5) * 1.8), Inches(2.0), Inches(1.2))
        sh._element.spPr.find(qn("a:prstGeom")).set("prst", prst)
        sh.fill.solid()
        sh.fill.fore_color.rgb = RGBColor(40, 80, 220)
    save(p, "preset-shapes", "Twenty preset shapes in four rows: stars, polygons, arrows, a donut, a cube, callouts; none a plain box")

    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    s.shapes.add_picture(img, Inches(3), Inches(2), width=Inches(5))
    save(p, "image", "The four-colour test image, 5in wide, at (3in, 2in)")

    # A cropped picture (a:srcRect): the left quarter and the bottom fifth
    # of the four-colour image are cut, the rest stretched to the box.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    pic = s.shapes.add_picture(img, Inches(3), Inches(2), width=Inches(5), height=Inches(3))
    pic.crop_left, pic.crop_bottom = 0.25, 0.2
    save(p, "image-crop", "The test image cropped: left quarter and bottom fifth gone, the rest stretched to a 5x3in box")

    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    s.background.fill.solid()
    s.background.fill.fore_color.rgb = RGBColor(30, 30, 60)
    tb = s.shapes.add_textbox(Inches(1), Inches(1), Inches(6), Inches(1)).text_frame
    fixed_box(tb)
    tb.text = "Light text on dark background"
    tb.paragraphs[0].runs[0].font.color.rgb = RGBColor(255, 255, 255)
    save(p, "background", "Dark navy slide background with white text")

    # DCK-004, reduced from the pay centre impact assessment (#1397): its
    # title slide's background is a picture (p:bg -> a:blipFill, stretched
    # 1% past each side by a:fillRect l="-1000" r="-1000") under a white
    # title. The picture here is drawn for this fixture: navy, a light
    # blue outlined box and a white footer band, at the source's 1.8:1
    # aspect so the stretch onto 16:9 is measurable.
    from lxml import etree
    from pptx.oxml.ns import qn

    bg_path = os.path.join(d, "pay-centre-background.png")
    W, H = 1800, 1000
    pic = Image.new("RGB", (W, H), (23, 42, 69))
    draw = ImageDraw.Draw(pic)
    draw.rectangle([0, 870, W - 1, H - 1], fill=(255, 255, 255))
    draw.rectangle([60, 880 - 220, 120 + 640, 880 - 120], outline=(0, 170, 230), width=4)
    draw.rectangle([1500, 905, 1740, 965], fill=(30, 30, 30))
    pic.save(bg_path)
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    _, rid = s.part.get_or_add_image_part(bg_path)
    bg = etree.fromstring(
        '<p:bg xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" '
        'xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" '
        'xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">'
        '<p:bgPr><a:blipFill dpi="0" rotWithShape="1">'
        f'<a:blip r:embed="{rid}"><a:lum/></a:blip><a:srcRect/>'
        '<a:stretch><a:fillRect l="-1000" r="-1000"/></a:stretch></a:blipFill>'
        '<a:effectLst/></p:bgPr></p:bg>'
    )
    c_sld = s._element.find(qn("p:cSld"))
    c_sld.insert(0, bg)
    tb = s.shapes.add_textbox(Inches(0.6), Inches(2.8), Inches(10), Inches(1.5)).text_frame
    fixed_box(tb)
    tb.text = "Picture background under a white title"
    run = tb.paragraphs[0].runs[0]
    run.font.size, run.font.name = Pt(40), "Arial"
    run.font.color.rgb = RGBColor(255, 255, 255)
    save(p, "pay-centre-reduced-picture-background",
         "A navy picture fills the slide (light blue box, white footer band) under a white 40pt title")

    # DCK-004, reduced from the same title (#1397): one paragraph broken
    # over three lines with a:br. Dropping the breaks welds "and" to the
    # next line's first word and rewraps the paragraph. Measured amber
    # (run 38699284598): words 1.0, lost_lines 0, SSIM 0.86, but disp
    # 7.1pt > 6pt because our 100% line pitch for 36pt Arial is ~7% tighter
    # than Impress's — a line-height defect of its own, not the breaks.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    tb = s.shapes.add_textbox(Inches(0.6), Inches(1.5), Inches(11), Inches(3)).text_frame
    fixed_box(tb)
    para = tb.paragraphs[0]
    for i, line in enumerate(("Line breaks inside one paragraph –", "the second line ends here and", "Departmental Surcharge starts the third")):
        if i:
            para.add_line_break()
        run = para.add_run()
        run.text = line
        run.font.size, run.font.name = Pt(36), "Arial"
    save(p, "pay-centre-reduced-line-breaks",
         "One 36pt paragraph on three lines, broken after '–' and after 'and'; no words run together")

    # DCK-004, reduced from the same deck's figure tiles (#1397): a white
    # separator rule between each tile's two figures is a connector
    # (p:cxnSp, the `line` preset). The reader skipped connectors, so the
    # rules were not drawn. A diagonal one checks it is drawn corner to
    # corner, not as its box.
    from pptx.enum.shapes import MSO_CONNECTOR

    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    for i in range(3):
        left = Inches(0.8 + 4 * i)
        box = s.shapes.add_shape(MSO_SHAPE.RECTANGLE, left, Inches(1.5), Inches(3.4), Inches(2.4))
        box.fill.solid()
        box.fill.fore_color.rgb = RGBColor(23, 42, 69)
        box.line.fill.background()
        rule = s.shapes.add_connector(MSO_CONNECTOR.STRAIGHT, left + Inches(0.4), Inches(2.7), left + Inches(3.0), Inches(2.7))
        rule.line.color.rgb = RGBColor(255, 255, 255)
        rule.line.width = Pt(1.5)
    slash = s.shapes.add_connector(MSO_CONNECTOR.STRAIGHT, Inches(1), Inches(4.6), Inches(12), Inches(6.6))
    slash.line.color.rgb = RGBColor(200, 30, 30)
    slash.line.width = Pt(3)
    save(p, "pay-centre-reduced-connector-rules",
         "Three navy tiles, each split by a white 1.5pt rule across its middle; one red 3pt diagonal below them")
    # DCK-004, reduced from the HR and reporting decks: the rule under every
    # slide's title is on the layout, as a connector (p:cxnSp) or as a
    # `line` preset p:sp with zero height. The master/layout reader took
    # neither, so the rule was missing from every slide.
    from lxml import etree

    p = deck()
    layout = p.slide_layouts[6]
    ns = 'xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"'
    rules = [
        f"""<p:cxnSp {ns}><p:nvCxnSpPr><p:cNvPr id="90" name="Title rule"/><p:cNvCxnSpPr/><p:nvPr userDrawn="1"/></p:nvCxnSpPr>
        <p:spPr><a:xfrm><a:off x="731520" y="1371600"/><a:ext cx="10728960" cy="0"/></a:xfrm><a:prstGeom prst="line"><a:avLst/></a:prstGeom>
        <a:ln w="38100"><a:solidFill><a:srgbClr val="1F4E79"/></a:solidFill></a:ln></p:spPr></p:cxnSp>""",
        f"""<p:sp {ns}><p:nvSpPr><p:cNvPr id="91" name="Footer rule"/><p:cNvSpPr/><p:nvPr userDrawn="1"/></p:nvSpPr>
        <p:spPr><a:xfrm><a:off x="731520" y="6126480"/><a:ext cx="10728960" cy="0"/></a:xfrm><a:prstGeom prst="line"><a:avLst/></a:prstGeom>
        <a:ln w="19050"><a:solidFill><a:srgbClr val="C00000"/></a:solidFill></a:ln></p:spPr></p:sp>""",
    ]
    tree = layout.shapes._spTree
    for xml in rules:
        tree.append(etree.fromstring(xml))
    s = p.slides.add_slide(layout)
    tb = s.shapes.add_textbox(Inches(0.8), Inches(0.5), Inches(10), Inches(0.9)).text_frame
    fixed_box(tb)
    tb.text = "Layout rules"
    tb.paragraphs[0].runs[0].font.size = Pt(32)
    save(p, "layout-rules",
         "A 32pt title over a navy 3pt rule across the slide, and a red 1.5pt rule near the bottom; both rules come from the layout")
    # DCK-004, reduced from the same deck's figure tiles (#1397): each tile
    # is a top-anchored box that opens with two empty 14pt paragraphs and
    # then the figure. Dropping the leading paragraphs drew the figure at
    # the top of the tile instead of two lines down.
    from pptx.enum.text import MSO_ANCHOR, PP_ALIGN

    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    for i, figure in enumerate(("6,046", "1,288", "312")):
        box = s.shapes.add_shape(MSO_SHAPE.RECTANGLE, Inches(0.8 + 4 * i), Inches(1.5), Inches(3.4), Inches(2.4))
        box.fill.solid()
        box.fill.fore_color.rgb = RGBColor(23, 42, 69)
        box.line.fill.background()
        tf = box.text_frame
        tf.vertical_anchor = MSO_ANCHOR.TOP
        tf.word_wrap = True
        for k in range(3):
            para = tf.paragraphs[0] if k == 0 else tf.add_paragraph()
            para.alignment = PP_ALIGN.CENTER
            if k < 2:
                para._p.get_or_add_endParaRPr().set("sz", "1400")
                continue
            run = para.add_run()
            run.text = figure
            run.font.size, run.font.bold, run.font.name = Pt(14), True, "Arial"
            run.font.color.rgb = RGBColor(255, 255, 255)
    save(p, "pay-centre-reduced-leading-blank-paragraphs",
         "Three navy tiles, each with a bold white 14pt figure two blank lines below the tile's top edge")

    # DCK-004, reduced from the children's nature survey's side charts: a
    # horizontal bar chart (first category at the top) on a dark panel, its
    # bars and text in a theme colour (bg1, white), labelled as
    # percentages. Decks drew vertical columns in the default accent with
    # raw fractions (0.72) for labels and black text.
    from pptx.chart.data import CategoryChartData
    from pptx.enum.chart import XL_CHART_TYPE, XL_LABEL_POSITION
    from pptx.enum.dml import MSO_THEME_COLOR
    from lxml import etree

    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    panel = s.shapes.add_shape(MSO_SHAPE.RECTANGLE, Inches(5), 0, Inches(5), p.slide_height)
    panel.fill.solid()
    panel.fill.fore_color.rgb = RGBColor(0x2E, 0x5E, 0x2E)
    panel.line.fill.background()
    data = CategoryChartData()
    data.categories = ["Garden", "Park", "Woods", "Beach", "Other"]
    data.add_series("Share", (0.72, 0.64, 0.27, 0.26, 0.01), number_format="0%")
    chart = s.shapes.add_chart(XL_CHART_TYPE.BAR_CLUSTERED, Inches(5.3), Inches(0.8), Inches(4.4), Inches(5.6), data).chart
    chart.has_legend = False
    chart.category_axis.reverse_order = True
    chart.value_axis.visible = False
    chart.value_axis.has_major_gridlines = False
    plot = chart.plots[0]
    plot.has_data_labels = True
    plot.data_labels.number_format = "0%"
    plot.data_labels.number_format_is_linked = False
    plot.data_labels.position = XL_LABEL_POSITION.OUTSIDE_END
    fill = plot.series[0].format.fill
    fill.solid()
    fill.fore_color.theme_color = MSO_THEME_COLOR.BACKGROUND_1
    chart.font.size = Pt(12)
    chart.font.color.theme_color = MSO_THEME_COLOR.BACKGROUND_1
    chart.has_title = False
    # No chart background, as the survey's: the panel shows through.
    space = chart._chartSpace
    space.chart.addnext(etree.fromstring(
        '<c:spPr xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" '
        'xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:noFill/><a:ln><a:noFill/></a:ln></c:spPr>'))
    save(p, "chart-horizontal-percent",
         "On a green panel, five white horizontal bars, Garden at the top to Other at the bottom, each labelled in white with its percentage (72% to 1%)")

    # Reduced from Chart 6 on slide 4 of
    # decks/real-infographic-for-the-adults-people-and-nature-sur: a
    # 100%-stacked response bar with small, separately positioned labels.
    # The bar must fill the inner plot rectangle the file sets: laid out by
    # Decks' own margins it was too tall and stopped short of the right
    # edge, and its percentages landed on the captions below them.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    data = CategoryChartData()
    data.categories = ["Series 1"]
    for label, value in (
        ("Strongly disagree", 0.12),
        ("Disagree", 0.11),
        ("Neither agree nor disagree", 0.10),
        ("Agree", 0.34),
        ("Strongly agree", 0.31),
    ):
        data.add_series(label, (value,))
    chart = s.shapes.add_chart(
        XL_CHART_TYPE.BAR_STACKED_100,
        Emu(282256),
        Emu(3234199),
        Emu(11627488),
        Emu(2429108),
        data,
    ).chart
    chart.has_legend = False
    chart.category_axis.visible = False
    chart.value_axis.visible = False
    plot = chart.plots[0]
    plot.gap_width = 0
    plot.overlap = 100
    chart.font.size = Pt(16)
    chart.has_title = False
    plot_area = chart._chartSpace.xpath(".//c:plotArea")[0]
    plot_area.insert(
        0,
        etree.fromstring(
            '<c:layout xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart">'
            '<c:manualLayout><c:layoutTarget val="inner"/><c:xMode val="edge"/><c:yMode val="edge"/>'
            '<c:x val="0.012227596801953894"/><c:y val="0.045582881719110908"/>'
            '<c:w val="0.9755448063960922"/><c:h val="0.6484794365465616"/>'
            '</c:manualLayout></c:layout>'
        ),
    )
    label_offsets = (
        (-0.0065534361334107644, -0.015684769882607114),
        (0.0, -0.020913026510142915),
        (0.0, -0.010456513255071409),
        (0.0, -0.020913026510142818),
        (0.0010922393555682997, -0.015684769882607114),
    )
    for series, color in zip(
        plot.series,
        (
            RGBColor(0x1A, 0x10, 0x1D),
            RGBColor(0x59, 0x59, 0x59),
            RGBColor(0xFB, 0xF6, 0xF3),
            RGBColor(0xB7, 0x90, 0xC3),
            RGBColor(0x83, 0x4F, 0x93),
        ),
    ):
        series.format.fill.solid()
        series.format.fill.fore_color.rgb = color
        series.format.line.fill.background()
    for series, offset, color in zip(
        plot.series,
        label_offsets,
        (
            RGBColor(255, 255, 255),
            RGBColor(255, 255, 255),
            RGBColor(0x83, 0x4F, 0x93),
            RGBColor(255, 255, 255),
            RGBColor(255, 255, 255),
        ),
    ):
        labels = series.data_labels
        labels.show_value = True
        labels.show_category_name = False
        labels.show_series_name = False
        labels.number_format = "0%"
        labels.number_format_is_linked = False
        labels.position = XL_LABEL_POSITION.CENTER
        labels.font.size = Pt(16)
        labels.font.bold = True
        labels.font.color.rgb = color
        dlabels = series._element.xpath("./c:dLbls")[0]
        dlabel = etree.fromstring(
            '<c:dLbl xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart">'
            '<c:idx val="0"/><c:layout><c:manualLayout>'
            f'<c:x val="{offset[0]}"/><c:y val="{offset[1]}"/>'
            '</c:manualLayout></c:layout><c:dLblPos val="ctr"/>'
            '<c:showLegendKey val="0"/><c:showVal val="1"/><c:showCatName val="0"/>'
            '<c:showSerName val="0"/><c:showPercent val="0"/><c:showBubbleSize val="0"/>'
            '</c:dLbl>'
        )
        dlabels.insert(0, dlabel)
        flags = ("showLegendKey", "showVal", "showCatName", "showSerName", "showPercent", "showBubbleSize")
        for flag in flags:
            for element in dlabels.findall(qn(f"c:{flag}")):
                dlabels.remove(element)
        label_pos = dlabels.find(qn("c:dLblPos"))
        index = dlabels.index(label_pos) + 1 if label_pos is not None else len(dlabels)
        for flag, value in zip(flags, ("0", "1", "0", "0", "0", "0")):
            element = etree.Element(qn(f"c:{flag}"))
            element.set("val", value)
            dlabels.insert(index, element)
            index += 1

    from pptx.enum.text import MSO_AUTO_SIZE, PP_ALIGN

    for text, x, y, w, h, inset, color in (
        ("STRONGLY DISAGREE", 444239, 4394575, 1341019, 276999, 144000, RGBColor(255, 255, 255)),
        ("DISAGREE", 1818949, 4394575, 1245247, 276999, 144000, RGBColor(255, 255, 255)),
        ("NEITHER AGREE\nNOR DISAGREE", 3070416, 4394575, 1177634, 276999, 0, RGBColor(0x83, 0x4F, 0x93)),
        ("AGREE", 4254269, 4394575, 3914865, 276999, 0, RGBColor(255, 255, 255)),
        ("STRONGLY AGREE", 8169133, 4394575, 3587265, 276999, 0, RGBColor(255, 255, 255)),
    ):
        tf = s.shapes.add_textbox(Emu(x), Emu(y), Emu(w), Emu(h)).text_frame
        tf.word_wrap = True
        tf.auto_size = MSO_AUTO_SIZE.SHAPE_TO_FIT_TEXT
        tf.margin_left = tf.margin_right = Emu(inset)
        tf.margin_top = tf.margin_bottom = Emu(0)
        paragraph = tf.paragraphs[0]
        paragraph.alignment = PP_ALIGN.CENTER
        for i, line in enumerate(text.split("\n")):
            if i:
                paragraph.add_line_break()
            run = paragraph.add_run()
            run.text = line
            run.font.size = Pt(9)
            run.font.bold = True
            run.font.color.rgb = color
    save(
        p,
        "chart-compact-survey-scale-labels",
        "A 100%-stacked bar with five segments labeled 12%, 11%, 10%, 34%, 31%, and the centered response captions 'Strongly disagree', 'Disagree', 'Neither agree nor disagree', 'Agree', 'Strongly agree'",
    )

    # DCK-004, reduced from the adults' nature survey: its illustration of
    # people walking in a park is mirrored (a:xfrm flipH="1" on the
    # picture). Decks drew it the way the file stores it, facing away.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    plain = s.shapes.add_picture(img, Inches(0.5), Inches(1.5), Inches(4), Inches(2.4))
    flipped = s.shapes.add_picture(img, Inches(5.5), Inches(1.5), Inches(4), Inches(2.4))
    flipped._element.spPr.get_or_add_xfrm().set("flipH", "1")
    save(p, "picture-flip",
         "The test picture twice: as stored on the left, mirrored left to right on the right")

    # DCK-004, reduced from the HR and pay monthly status report: the
    # master carries a plain text box (not a placeholder) holding a
    # slide-number field, cached as "‹#›". Decks drew that cache, grey and
    # faint, on every slide instead of the slide's number.
    from lxml import etree

    p = deck()
    master = p.slide_master
    master.shapes._spTree.append(etree.fromstring(
        '<p:sp xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" '
        'xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">'
        '<p:nvSpPr><p:cNvPr id="90" name="Page number"/><p:cNvSpPr txBox="1"/><p:nvPr userDrawn="1"/></p:nvSpPr>'
        '<p:spPr><a:xfrm><a:off x="8001000" y="6172200"/><a:ext cx="914400" cy="369332"/></a:xfrm>'
        '<a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:noFill/></p:spPr>'
        '<p:txBody><a:bodyPr wrap="none"><a:spAutoFit/></a:bodyPr><a:lstStyle/><a:p><a:pPr algn="r"/>'
        '<a:fld id="{8670F7E3-4535-4F13-B622-75272AD0E151}" type="slidenum"><a:rPr lang="en-CA" sz="1800" b="1">'
        '<a:solidFill><a:srgbClr val="1F4E79"/></a:solidFill></a:rPr><a:t>\u2039#\u203a</a:t></a:fld></a:p></p:txBody></p:sp>'))
    s = p.slides.add_slide(p.slide_layouts[6])
    tb = s.shapes.add_textbox(Inches(1), Inches(1), Inches(8), Inches(1)).text_frame
    fixed_box(tb)
    tb.text = "A slide numbered by its master"
    tb.paragraphs[0].runs[0].font.size = Pt(28)
    save(p, "master-slide-number",
         "28pt text at the top left; a bold navy 18pt '1' at the bottom right, the master's slide-number field")

    # DCK-004, reduced from the CCRM deck's closing slide: its section
    # layout overrides the master's colour map (bg1 = dk1, tx1 = lt1), so
    # the slide is navy with white text, and its icon is saved only as SVG
    # (asvg:svgBlip, no PNG on the blip). Decks drew a white slide with
    # dark text and no icon.
    import re
    from zipfile import ZIP_DEFLATED, ZipFile

    p = deck()
    layout = p.slide_layouts[6]
    s = p.slides.add_slide(layout)
    tb = s.shapes.add_textbox(Inches(1), Inches(0.6), Inches(8), Inches(1.2)).text_frame
    fixed_box(tb)
    tb.text = "Questions"
    run = tb.paragraphs[0].runs[0]
    run.font.size, run.font.bold = Pt(40), True
    rpr = run._r.get_or_add_rPr()
    rpr.append(etree.fromstring('<a:solidFill xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:schemeClr val="tx1"/></a:solidFill>'))
    s.shapes.add_picture(img, Inches(3.5), Inches(2.2), Inches(3), Inches(3))
    path = os.path.join(d, "section-colour-map-svg.pptx")
    p.save(path)
    icon = (
        '<?xml version="1.0" encoding="UTF-8"?><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 96 96">'
        '<rect x="30" y="8" width="58" height="40" rx="4" fill="#00c0f0"/><circle cx="30" cy="58" r="12" fill="#00c0f0"/>'
        '<path d="M8 92a22 18 0 0 1 44 0z" fill="#00c0f0"/></svg>'
    )
    with ZipFile(path) as zin:
        items = [(i, zin.read(i.filename)) for i in zin.infolist()]
    media = next(i.filename for i, _ in items if i.filename.startswith("ppt/media/"))
    svg_name = re.sub(r"\.\w+$", ".svg", media)
    layout_part = "ppt/slideLayouts/slideLayout7.xml"
    with ZipFile(path, "w", ZIP_DEFLATED) as zout:
        for info, data in items:
            name = info.filename
            if name == media:
                zout.writestr(svg_name, icon)
                continue
            if name.endswith(".rels") or name.endswith(".xml"):
                text = data.decode("utf-8")
                text = text.replace(media.split("/")[-1], svg_name.split("/")[-1])
                if name == "[Content_Types].xml" and 'Extension="svg"' not in text:
                    text = text.replace("<Default ", '<Default Extension="svg" ContentType="image/svg+xml"/><Default ', 1)
                if name.startswith("ppt/slides/slide") and name.endswith(".xml"):
                    text = re.sub(
                        r'<a:blip r:embed="(\w+)"\s*/>',
                        r'<a:blip><a:extLst><a:ext uri="{96DAC541-7B7A-43D3-8B79-37D633B846F1}"><asvg:svgBlip xmlns:asvg="http://schemas.microsoft.com/office/drawing/2016/SVG/main" r:embed="\1"/></a:ext></a:extLst></a:blip>',
                        text,
                    )
                if name == layout_part:
                    text = re.sub(r"(<p:cSld[^>]*>)", r'\1<p:bg><p:bgPr><a:solidFill><a:schemeClr val="bg1"/></a:solidFill><a:effectLst/></p:bgPr></p:bg>', text, count=1)
                    text = re.sub(
                        r"<p:clrMapOvr>.*?</p:clrMapOvr>",
                        '<p:clrMapOvr><a:overrideClrMapping bg1="dk1" tx1="lt1" bg2="dk2" tx2="lt2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/></p:clrMapOvr>',
                        text,
                        flags=re.S,
                    )
                data = text.encode("utf-8")
            zout.writestr(info, data)
    core.add("decks", "section-colour-map-svg", path,
        "A dark slide (its layout maps bg1 to dk1) with a white bold 40pt 'Questions' and a cyan SVG speech-bubble icon below it")

    # DCK-004, reduced from the 2024-2025 delegated authorities report: its
    # theme was saved on a machine in a dark mode, so lt1 is the system
    # "window" colour with lastClr="202020". The master's background is
    # bg1 (lt1), and the window is white: the slide must stay white.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    tb = s.shapes.add_textbox(Inches(1), Inches(1), Inches(8), Inches(1.5)).text_frame
    fixed_box(tb)
    tb.text = "Dark text on the theme's white window background"
    tb.paragraphs[0].runs[0].font.size = Pt(32)
    tb.paragraphs[0].runs[0].font.color.rgb = RGBColor(0x54, 0x57, 0x5A)
    themes = [part for part in p.part.package.iter_parts() if str(part.partname).startswith("/ppt/theme/")]
    assert themes, "python-pptx's template has a theme part"
    import re
    for part in themes:
        xml = part.blob.decode("utf-8")
        dark = re.sub(r"<a:lt1>.*?</a:lt1>", '<a:lt1><a:sysClr val="window" lastClr="202020"/></a:lt1>', xml, count=1, flags=re.S)
        assert dark != xml, "the template's theme names lt1"
        part._blob = dark.encode("utf-8")
    save(p, "delegated-authorities-reduced-dark-mode-window",
         "A white slide (theme lt1 = system window, saved with lastClr 202020) with grey 32pt text")

    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    rows, cols = 3, 3
    t = s.shapes.add_table(rows, cols, Inches(1), Inches(1), Inches(8), Inches(3)).table
    for r in range(rows):
        for c in range(cols):
            t.cell(r, c).text = f"R{r + 1}C{c + 1}"
    save(p, "table", "A 3x3 table with a styled header row")

    # A one-cell table as a text panel (the HR delegations deck's
    # objectives): its style draws the first row as a white bold header,
    # but the runs state black and regular, one phrase bold pink, and the
    # cell states its own wide margins. Each run's own colour and weight,
    # and the cell's margins, win over the style.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    panel = s.shapes.add_table(1, 1, Inches(1.3), Inches(1.7), Inches(10.5), Inches(4.2)).table
    cell = panel.cell(0, 0)
    cell.margin_left, cell.margin_top = Inches(0.7), Inches(0.5)
    cell.fill.solid()
    cell.fill.fore_color.rgb = RGBColor(0xD9, 0xD9, 0xD9)
    tf = cell.text_frame
    for i, (lead, key, tail) in enumerate((("Review the ", "laws and policies", " relevant to the role"),
                                           ("Discuss ", "emerging priorities", " in management"))):
        para = tf.paragraphs[0] if i == 0 else tf.add_paragraph()
        for text, highlight in ((lead, False), (key, True), (tail, False)):
            r = para.add_run()
            r.text = text
            r.font.size = Pt(28)
            r.font.bold = highlight
            r.font.color.rgb = RGBColor(0xD5, 0x00, 0x57) if highlight else RGBColor(0, 0, 0)
    save(p, "table-text-panel", "A grey one-cell table: two lines of black regular 28pt text, each with a bold pink phrase, inset 0.7 in")

    # The numeric cells of the delegated-authorities report's permission
    # tables (#1393): a label column 3.5in wide beside five 1.6in number
    # columns, every run 18pt regular with its own black fill, under the
    # {5DA37D80...} style with firstRow and bandRow, rows 0.38in tall.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    data = (("Permission requests", "Carried over", "Received", "No decision", "Carried to 25-26", "Granted"),
            ("Municipal", "2", "39", "2", "7", "32"),
            ("Provincial/territorial", "0", "13", "3", "0", "10"),
            ("Federal", "2", "11", "0", "0", "43"),
            ("Total permission requests", "4", "104", "16", "7", "85"))
    gf = s.shapes.add_table(len(data), 6, Emu(770861), Emu(828973), Emu(10975533), Emu(349857 * len(data)))
    grid = gf.table
    tbl = grid._tbl
    tbl.tblPr.find(qn("a:tableStyleId")).text = "{5DA37D80-6434-44D0-A028-1B22A696006F}"
    for c, w in enumerate((3331718,) + (1528763,) * 5):
        grid.columns[c].width = Emu(w)
    for r, row in enumerate(data):
        grid.rows[r].height = Emu(349857)
        for c, text in enumerate(row):
            run = grid.cell(r, c).text_frame.paragraphs[0].add_run()
            run.text = text
            run.font.size = Pt(18)
            run.font.bold = False
            run.font.color.rgb = RGBColor(0, 0, 0)
    save(p, "table-numeric-cells", "A 5-row table: a label column and five number columns in black regular 18pt, every number visible in its cell")

    # Table height sweeps (#3085, docs/DECKS-TABLE-ROW-HEIGHTS.md): one-column
    # tables side by side whose rows must all grow, each frame stating the
    # table's height at 1.2 x size, as PowerPoint stores a grown table. Where
    # Impress stops filling the frame shows what the cut-off follows. The
    # "No Style, Table Grid" style rules every row edge so it can be measured.
    def height_sweep(name, slide_height, row_counts, lines, stated, expect):
        p = deck()
        p.slide_width, p.slide_height = Pt(960), Pt(slide_height)
        s = p.slides.add_slide(p.slide_layouts[6])
        for i, rows in enumerate(row_counts):
            gf = s.shapes.add_table(rows, 1, Pt(35 + 150 * i), Pt(36), Pt(140), Pt(stated * rows))
            grid = gf.table
            grid._tbl.tblPr.find(qn("a:tableStyleId")).text = "{5940675A-B579-460E-94D1-54222C63F5DA}"
            grid.first_row = grid.horz_banding = False
            for r, row in enumerate(grid.rows):
                row.height = Pt(stated)
                tf = row.cells[0].text_frame
                for line in range(lines):
                    para = tf.paragraphs[0] if line == 0 else tf.add_paragraph()
                    run = para.add_run()
                    run.text = f"T{rows} r{r + 1}" if line == 0 else "line 2"
                    run.font.size, run.font.name = Pt(14), "Arial"
            # Last: setting a row's height resets the frame's to the rows' sum.
            # A row is its lines at 1.2 x 14pt plus 3.6pt margins above and below.
            gf.height = Emu(round(rows * (lines * 16.8 + 7.2) * Pt(1)))
        save(p, name, expect)

    height_sweep("table-height-sweep", 540, (13, 14, 15, 16, 17, 18), 1, 20,
                 "Six one-column tables of 13 to 18 one-line rows on a 540pt slide: each table's row heights as LibreOffice draws them")
    height_sweep("table-height-sweep-tall-slide", 720, (15, 16, 18, 20, 22, 24), 1, 20,
                 "Six one-column tables of 15 to 24 one-line rows on a 720pt slide: each table's row heights as LibreOffice draws them")
    height_sweep("table-height-sweep-two-line", 540, (7, 8, 9, 10, 11), 2, 30,
                 "Five one-column tables of 7 to 11 two-line rows on a 540pt slide: each table's row heights as LibreOffice draws them")

    # One real table that fills its frame in Impress, copied, then varied one
    # difference from the sweep's tables at a time (#3085). Source: slide 16 of
    # "2025-07-02 Monthly Status Report - HR Pay Project", Public Services and
    # Procurement Canada, Open Government Licence - Canada 2.0
    # (real_corpus/manifest.json: decks/real-2025-07-02-monthly-status-report-hr-pay-project).
    # Theme fonts are set literally (+mn-lt is Arial, +mj-lt Palatino Linotype);
    # ids, language tags and list levels the slide does not use are left out.
    def real_copy():
        from pptx.oxml import parse_xml
        from pptx.oxml.ns import nsdecls

        def solid(colour):
            tag = "schemeClr" if colour in ("tx1", "bg1") else "srgbClr"
            return f'<a:solidFill><a:{tag} val="{colour}"/></a:solidFill>'

        def props(tag, size, colour, attrs="", font="Arial"):
            return f'<a:{tag} sz="{size}"{attrs}>{solid(colour)}<a:latin typeface="{font}"/></a:{tag}>'

        # Borders are left, right, top, bottom: t is tx1, b is bg1.
        def cell(text, borders, fill, size=1600, colour="bg1", ppr='<a:pPr algn="l"/>',
                 bold=' b="1"', end=' b="1"', anchor=""):
            lines = "".join(
                f'<a:{side} w="12700" cap="flat" cmpd="sng" algn="ctr">{solid({"t": "tx1", "b": "bg1"}[c])}'
                '<a:prstDash val="solid"/><a:round/><a:headEnd type="none" w="med" len="med"/>'
                f'<a:tailEnd type="none" w="med" len="med"/></a:{side}>'
                for side, c in zip(("lnL", "lnR", "lnT", "lnB"), borders))
            end_props = "" if end is None else props("endParaRPr", size, colour, end)
            return (f"<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p>{ppr}<a:r>{props('rPr', size, colour, bold)}"
                    f"<a:t>{text}</a:t></a:r>{end_props}</a:p></a:txBody>"
                    f"<a:tcPr{anchor}>{lines}{solid(fill)}</a:tcPr></a:tc>")

        no_space = ('<a:lnSpc><a:spcPct val="100000"/></a:lnSpc><a:spcBef><a:spcPts val="0"/></a:spcBef>'
                    '<a:spcAft><a:spcPts val="0"/></a:spcAft><a:buClrTx/><a:buSzTx/>')
        ppr_tail = ('algn="l" defTabSz="{}" rtl="0" eaLnBrk="1" fontAlgn="auto" latinLnBrk="0" hangingPunct="1"')
        first_header = (f'<a:pPr marL="0" marR="0" lvl="0" indent="0" {ppr_tail.format(914377)}>{no_space}'
                        '<a:buFontTx/><a:buNone/><a:tabLst/><a:defRPr/></a:pPr>')
        rows = [[cell("Likelihood multiplied by Impact", "tttt", "bg1", colour="01193F",
                      ppr='<a:pPr algn="ctr"/>', bold="", end=' b="0"'),
                 cell("1 Negligible", "tbbt", "01193F", ppr=first_header)]
                + [cell(t, "bbbt", "01193F") for t in ("2 Minor", "3 Moderate", "4 Major", "5 Critical")]]
        green, lime, yellow, amber, red = "00B050", "92D050", "FFFF00", "FFC000", "FF0000"
        for label, i, borders, fills in (
                ("5 Almost Certain", 5, "bttb", (lime, yellow, amber, red, red)),
                ("4 Very Likely", 4, "btbb", (lime, yellow, amber, amber, red)),
                ("3 Likely", 3, "btbb", (green, lime, yellow, amber, amber)),
                ("2 Unlikely", 2, "btbb", (green, lime, lime, yellow, yellow)),
                ("1 Very Unlikely", 1, "btbb", (green, green, green, lime, lime))):
            rows.append([cell(label, borders, "01193F", end=None if i == 5 else ' b="1"')]
                        + [cell(i * n, "tttt", fill, 1800, "000000", anchor=' anchor="ctr"')
                           for n, fill in enumerate(fills, 1)])
        table = parse_xml(
            f'<p:graphicFrame {nsdecls("a", "p")}><p:nvGraphicFramePr><p:cNvPr id="10" name="Table 9"/>'
            '<p:cNvGraphicFramePr><a:graphicFrameLocks noGrp="1"/></p:cNvGraphicFramePr><p:nvPr/></p:nvGraphicFramePr>'
            '<p:xfrm><a:off x="222663" y="1375327"/><a:ext cx="8387548" cy="2950810"/></p:xfrm>'
            '<a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl>'
            '<a:tblPr firstRow="1" bandRow="1"><a:tableStyleId>{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}'
            "</a:tableStyleId></a:tblPr><a:tblGrid>"
            + "".join(f'<a:gridCol w="{w}"/>' for w in (1920240, 1371600) + (1273927,) * 4) + "</a:tblGrid>"
            + "".join(f'<a:tr h="{h}">{"".join(r)}</a:tr>' for h, r in zip((539128,) + (425570,) * 5, rows))
            + "</a:tbl></a:graphicData></a:graphic></p:graphicFrame>")

        def shape(number, name, ph, box, body):
            x, y, cx, cy = box
            return parse_xml(
                f'<p:sp {nsdecls("a", "p")}><p:nvSpPr><p:cNvPr id="{number}" name="{name}"/>{ph}</p:nvSpPr>'
                f'<p:spPr><a:xfrm><a:off x="{x}" y="{y}"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm>'
                f'<a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:noFill/></p:spPr><p:txBody>{body}</p:txBody></p:sp>')

        bold_attr = ' b="1"'
        insets = 'wrap="square" lIns="91440" tIns="45720" rIns="91440" bIns="45720" anchor="t"'
        # The title is a text box that also claims to be the title placeholder.
        title = shape(
            3, "Text Placeholder 6",
            '<p:cNvSpPr txBox="1"><a:spLocks noGrp="1"/></p:cNvSpPr><p:nvPr><p:ph type="title" idx="4294967295"/></p:nvPr>',
            (222663, 213282, 10944870, 455585),
            f'<a:bodyPr {insets}><a:noAutofit/></a:bodyPr><a:lstStyle><a:lvl1pPr marL="228594" indent="-228594" algn="l">'
            '<a:lnSpc><a:spcPct val="90000"/></a:lnSpc><a:spcBef><a:spcPts val="1000"/></a:spcBef>'
            '<a:buFont typeface="Arial"/><a:buChar char="&#8226;"/></a:lvl1pPr></a:lstStyle>'
            '<a:p><a:pPr marL="0" indent="0"><a:spcAft><a:spcPts val="0"/></a:spcAft><a:buNone/></a:pPr>'
            f'<a:r>{props("rPr", 2800, "14283E", bold_attr, "Palatino Linotype")}'
            "<a:t>RAIDD Health/Status Indicator Guidelines, 2 of 3</a:t></a:r></a:p>")
        subtitle = shape(
            5, "TextBox 4", '<p:cNvSpPr txBox="1"/><p:nvPr/>', (222662, 955175, 7465761, 369332),
            f'<a:bodyPr {insets}><a:spAutoFit/></a:bodyPr><a:lstStyle/><a:p><a:r><a:rPr b="1">{solid("01193F")}</a:rPr>'
            "<a:t>Risk Severity Matrix</a:t></a:r></a:p>")
        footer = shape(
            7, "TextBox 6", '<p:cNvSpPr txBox="1"/><p:nvPr/>', (0, 6516580, 4349337, 338554),
            f'<a:bodyPr {insets}><a:spAutoFit/></a:bodyPr><a:lstStyle/><a:p><a:r><a:rPr sz="1600">'
            '<a:solidFill><a:prstClr val="black"/></a:solidFill></a:rPr>'
            "<a:t>HR &amp; Pay Project Monthly Progress Report</a:t></a:r></a:p>")
        return [title, subtitle, table, footer]

    p = deck()
    p.slide_width, p.slide_height = Emu(12192000), Emu(6858000)
    for variant in ("exact", "table-alone", "one-column", "plain-style", "rows-grow",
                    "title-only", "subtitle-only", "footer-only", "subtitle-at-footer",
                    "footer-at-subtitle", "subtitle-after-table", "subtitle-footer-text",
                    "footer-subtitle-width", "footer-subtitle-height",
                    "subtitle-footer-width", "subtitle-footer-height",
                    "footer-before-table", "footer-at-subtitle-before-table"):
        s = p.slides.add_slide(p.slide_layouts[6])
        shapes = real_copy()
        table = shapes[2]
        frame = table.find(qn("p:xfrm")).find(qn("a:ext"))
        tbl = next(table.iter(qn("a:tbl")))
        # One other shape a slide, in slide 1's order around the table. Slides 9
        # to 12 then change one thing about that text box: its place (9, 10;
        # 9 sits a little above the footer's y, as it is taller and would
        # leave the slide), its order (11) or its text (12). Slides 13 to 16
        # give the two boxes the footer's text and change one dimension each:
        # the footer box after the table (13, 14) and the other box before it
        # (15, 16). Slides 17 and 18 put the footer before the table, in its
        # own place (17) and at the other box's place (18).
        beside = {"title-only": 0, "subtitle-only": 1, "footer-only": 3, "subtitle-at-footer": 1,
                  "footer-at-subtitle": 3, "subtitle-after-table": 1, "subtitle-footer-text": 1,
                  "footer-subtitle-width": 3, "footer-subtitle-height": 3,
                  "subtitle-footer-width": 1, "subtitle-footer-height": 1,
                  "footer-before-table": 3, "footer-at-subtitle-before-table": 3}
        subtitle, footer = shapes[1], shapes[3]
        ext = qn("p:spPr") + "/" + qn("a:xfrm") + "/" + qn("a:ext")
        offset = qn("p:spPr") + "/" + qn("a:xfrm") + "/" + qn("a:off")
        if variant == "subtitle-at-footer":
            height = int(subtitle.find(ext).get("cy"))
            subtitle.find(offset).set("x", footer.find(offset).get("x"))
            subtitle.find(offset).set("y", str(p.slide_height - height))
        elif variant in ("footer-at-subtitle", "footer-at-subtitle-before-table",
                         "footer-subtitle-width", "footer-subtitle-height"):
            for axis in ("x", "y"):
                footer.find(offset).set(axis, subtitle.find(offset).get(axis))
            if variant in ("footer-subtitle-width", "footer-subtitle-height"):
                axis = "cx" if variant == "footer-subtitle-width" else "cy"
                footer.find(ext).set(axis, subtitle.find(ext).get(axis))
        elif variant in ("subtitle-footer-text", "subtitle-footer-width", "subtitle-footer-height"):
            run = subtitle.find(qn("p:txBody") + "/" + qn("a:p") + "/" + qn("a:r"))
            run.getparent().replace(run, footer.find(qn("p:txBody") + "/" + qn("a:p") + "/" + qn("a:r")))
            if variant != "subtitle-footer-text":
                axis = "cx" if variant == "subtitle-footer-width" else "cy"
                subtitle.find(ext).set(axis, footer.find(ext).get(axis))
        if variant in beside:
            shapes = [shape for i, shape in enumerate(shapes) if i in (beside[variant], 2)]
            if variant in ("subtitle-after-table", "footer-before-table",
                           "footer-at-subtitle-before-table"):
                shapes.reverse()
        elif variant == "table-alone":
            shapes = [table]
        elif variant == "one-column":
            for extra in tbl.find(qn("a:tblGrid"))[1:]:
                extra.getparent().remove(extra)
            for row in tbl.findall(qn("a:tr")):
                for extra in row.findall(qn("a:tc"))[1:]:
                    row.remove(extra)
            frame.set("cx", "1920240")
        elif variant == "plain-style":
            tbl.tblPr.find(qn("a:tableStyleId")).text = "{5940675A-B579-460E-94D1-54222C63F5DA}"
            tbl.tblPr.set("firstRow", "0")
            tbl.tblPr.set("bandRow", "0")
            for tc_pr in tbl.iter(qn("a:tcPr")):
                for child in list(tc_pr):
                    tc_pr.remove(child)
        elif variant == "rows-grow":
            for row in tbl.findall(qn("a:tr")):
                row.set("h", str(Pt(20)))
            # The header's first cell wraps to three 16pt lines; every other row
            # is one 18pt line. Each line is 1.2 x size, margins 7.2pt a row.
            frame.set("cy", str(round(((3 * 19.2 + 7.2) + 5 * (21.6 + 7.2)) * Pt(1))))
        for element in shapes:
            s.shapes._spTree.append(element)
    save(p, "table-height-real-copy",
         "Slide 1: a real 6x6 risk matrix that fills its frame, with its title and two text boxes. "
         "Slide 2: the table alone. Slide 3: its first column only, the frame as wide. "
         "Slide 4: the 'No Style, Table Grid' style, no header or bands, no cell borders or fills "
         "(so the white header and label text does not show). "
         "Slide 5: every row stated at 20pt and grown to its text, the frame at the grown height. "
         "Slides 6 to 8: slide 1's table with one other shape: the title, the 'Risk Severity Matrix' "
         "text box, the footer text box. "
         "Slides 9 to 12: slide 1's table with one changed text box: 'Risk Severity Matrix' at the "
         "footer's place, the footer at the 'Risk Severity Matrix' box's place, 'Risk Severity Matrix' "
         "after the table in the shape tree, 'Risk Severity Matrix' with the footer's text and run properties. "
         "Slides 13 to 16: the same text box with the footer's text and run properties, changing one box "
         "dimension at a time: the footer box after the table at the 'Risk Severity Matrix' place, given "
         "that box's width or height, and the 'Risk Severity Matrix' box before the table, given the "
         "footer's width or height. "
         "Slides 17 and 18: the footer before the table, unchanged in its own place, and moved to the "
         "'Risk Severity Matrix' box's place")

    # The HR-to-Pay deck's annex tables (#1398): Arial 14pt cells that wrap
    # to two or more lines, with no a:lnSpc of their own. LibreOffice 26.2
    # draws their lines 16.81pt apart, 1.2 sizes, as it does for Carlito.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    grid = s.shapes.add_table(2, 2, Inches(1), Inches(1.2), Inches(4), Inches(1)).table
    for r_ in range(2):
        for c in range(2):
            run = grid.cell(r_, c).text_frame.paragraphs[0].add_run()
            run.text = f"Cell {r_ + 1}.{c + 1} wraps over three lines because its one paragraph is longer than the cell is wide"
            run.font.size, run.font.name = Pt(14), "Arial"
    save(p, "table-cell-line-pitch-arial", "A 2x2 table of Arial 14pt cells, one wrapping paragraph of several lines each, with no line spacing set: lines 1.2 sizes apart")

    # A table cell's own line spacing (#3004): one row of three cells,
    # each four 20pt paragraphs at 100%, 90% and 70%. The row grows to its
    # text, so each column's lines sit at their own pitch and the row is as
    # tall as the 100% column, as Impress draws it.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    grid = s.shapes.add_table(1, 3, Inches(1), Inches(1.2), Inches(11), Inches(0.5)).table
    for c, spacing in enumerate((1.0, 0.9, 0.7)):
        tf = grid.cell(0, c).text_frame
        for i in range(4):
            para = tf.paragraphs[0] if i == 0 else tf.add_paragraph()
            para.line_spacing = spacing
            r = para.add_run()
            r.text = f"{round(spacing * 100)}% line {i + 1}"
            r.font.size = Pt(20)
    save(p, "table-line-spacing", "A one-row table of three cells, four 20pt lines each, at 100%, 90% and 70% line spacing")

    # Impress's shrink-to-fit search (#3010, #3011): five 20pt Arial lines
    # in twelve normAutofit boxes 80 to 135pt tall, no fontScale stored, so
    # the renderer searches. LibreOffice 24.2 draws them, left to right and
    # top to bottom, at 15 (80% spacing), 13, 14, 14, 17 (90%), 16, 19
    # (90%), 18, 19, 19, 20 and 20pt: each size rounded to the nearest
    # point, and a smaller box not always smaller type.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    for i, h in enumerate(range(80, 140, 5)):
        x, y = 20 + (i % 6) * 155, 40 + (i // 6) * 200
        tf = s.shapes.add_textbox(Pt(x), Pt(y), Pt(145), Pt(h)).text_frame
        tf.word_wrap = True
        body = tf._txBody.bodyPr
        for child in list(body):
            body.remove(child)
        etree.SubElement(body, qn("a:normAutofit"))
        for n in range(5):
            para = tf.paragraphs[0] if n == 0 else tf.add_paragraph()
            r = para.add_run()
            r.text = f"Line {n + 1}"
            r.font.size, r.font.name = Pt(20), "Arial"
    save(p, "autofit-search", "Twelve boxes 80 to 135pt tall, five 20pt lines each, shrunk to fit: 15, 13, 14, 14, 17, 16 / 19, 18, 19, 19, 20, 20pt")

    # Reduced from the adults' People and Nature Survey infographic
    # (https://www.gov.uk/government/statistics/the-people-and-nature-survey-for-england-data-tables-and-publications-from-adults-survey-year-3-april-2022-march-2023-official-statistics,
    # decks/real-infographic-for-the-adults-people-and-nature-sur): its
    # doughnuts use holeSize 87, but LibreOffice 26.2 draws a 50% hole whatever
    # the file says, while Decks follows the file. This fixture uses 50% to
    # compare ring size, arc and colours. Two percentage labels are purple;
    # the slices take theme colours (one with a lumMod, bg2 at 85%).
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    data = CategoryChartData()
    data.categories = ["Yes", "No"]
    data.add_series("Response", (0.65, 0.35))
    chart = s.shapes.add_chart(XL_CHART_TYPE.DOUGHNUT, Inches(4.2), Inches(1.2), Inches(5), Inches(5), data).chart
    chart.has_legend = False
    chart.has_title = False
    plot = chart.plots[0]
    plot.has_data_labels = True
    plot.vary_by_categories = True
    labels = plot.series[0].data_labels
    labels.show_value = True
    labels.show_category_name = False
    labels.show_series_name = False
    labels.number_format = "0%"
    labels.number_format_is_linked = False
    labels.font.color.rgb = RGBColor(0x83, 0x4F, 0x93)
    pts = plot.series[0].points
    pts[0].format.fill.solid()
    pts[0].format.fill.fore_color.theme_color = MSO_THEME_COLOR.ACCENT_1
    pts[1].format.fill.solid()
    pts[1].format.fill.fore_color.theme_color = MSO_THEME_COLOR.BACKGROUND_2
    pts[1].format.fill.fore_color.brightness = -0.15
    hole = chart._chartSpace.xpath(".//c:holeSize")[0]
    hole.set("val", "50")
    save(p, "chart-doughnut-thin-theme-colours",
         "A doughnut ring (hole 50%): a 65% accent-colour arc and 35% darkened background-2 arc, labeled 65% and 35% in its series' purple label colour, no legend")

    # Deep shrink-to-fit (#1401): slide 12 of a real deck has two side by
    # side normAutofit boxes of long paragraphs stored at fontScale 47.5%,
    # lines 20% closer. Heading lines are bold; the rest are 18pt prose.
    sentences = (
        "A committee works best when its members know what they are asked to decide and how their advice will be used.",
        "Early in the pilot, the group met every month to review requests, share what it had learned and agree on next steps.",
        "Members reported that clear notes and a steady schedule made it much easier to follow up on each open question.",
        "Over six months the team gathered comments from staff, compared them with earlier results and wrote a short summary.",
        "Most people said the process felt fair, although a few asked for more time to read the material before each meeting.",
        "Based on this experience the group proposes to keep the same structure and to extend it to more regional offices.",
    )

    def long_para(k):
        return " ".join(sentences[(k + j) % len(sentences)] for j in range(4))

    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    for col, x in enumerate((36, 36 + 408 + 36)):
        tf = s.shapes.add_textbox(Pt(x), Pt(36), Pt(408), Pt(307)).text_frame
        tf.word_wrap = True
        body = tf._txBody.bodyPr
        for child in list(body):
            body.remove(child)
        fit = etree.SubElement(body, qn("a:normAutofit"))
        fit.set("fontScale", "47500")
        fit.set("lnSpcReduction", "20000")
        n_paras = 8 if col == 0 else 5
        for n in range(n_paras):
            para = tf.paragraphs[0] if n == 0 else tf.add_paragraph()
            r = para.add_run()
            if n % 2 == 0:
                r.text = f"Heading {col * 4 + n // 2 + 1}"
                r.font.bold = True
            else:
                r.text = long_para(n + col)
            r.font.size, r.font.name = Pt(18), "Arial"
    save(p, "autofit-deep", "Two side-by-side boxes of long paragraphs shrunk to fit at about 47.5% with lines 20% closer; every line visible, none cut off at the bottom")

    # Reduced from slide 4 of decks/real-results-of-the-inclusion-and-
    # integration-committ (#1401): the lost lines are there because the
    # shrunk body's last paragraph collides with the two-column box below it.
    def bullet(para):
        ppr = para._p.get_or_add_pPr()
        ppr.set("marL", "457200")
        ppr.set("indent", "-457200")
        etree.SubElement(ppr, qn("a:buChar")).set("char", "•")

    def add_par(tf, n, text, size, bulleted=False):
        para = tf.paragraphs[0] if n == 0 else tf.add_paragraph()
        if bulleted:
            bullet(para)
        if text:
            r = para.add_run()
            r.text = text
            r.font.size, r.font.name = Pt(size), "Arial"
        else:
            end = etree.SubElement(para._p, qn("a:endParaRPr"))
            end.set("sz", str(size * 100))
        return para

    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    tf = s.shapes.add_textbox(Pt(298), Pt(23), Pt(647), Pt(371)).text_frame
    tf.word_wrap = True
    body = tf._txBody.bodyPr
    for child in list(body):
        body.remove(child)
    fit = etree.SubElement(body, qn("a:normAutofit"))
    fit.set("fontScale", "55000")
    fit.set("lnSpcReduction", "20000")
    for n, (text, size, bl) in enumerate((
        ("The pilot project proposal was approved by IIC on July 22, 2021 and officially began September 2021.", 36, False),
        ("", 36, False),
        ("The Directive on OpenGov requires:", 36, False),
        ("Maximizing release of open data and open information", 29, True),
        ("Ensuring open data and information is released in accessible and reusable formats", 29, True),
        ("", 36, False),
        ("What is Publish with a Purpose?", 36, False),
        ("The goal of publish with a purpose is not to publish all assets, but to identify, develop, and publish assets that are of value and informed by public interest, to the OpenGov Portal.", 29, True),
        ("", 36, False),
        ("Available OpenGov tools provided to Presenters for identifying and developing assets for OpenGov:", 36, False),
    )):
        add_par(tf, n, text, size, bl)
    tf = s.shapes.add_textbox(Pt(298), Pt(347), Pt(529), Pt(95)).text_frame
    body = tf._txBody.bodyPr
    for child in list(body):
        body.remove(child)
    body.set("wrap", "square")
    body.set("numCol", "2")
    etree.SubElement(body, qn("a:spAutoFit"))
    for n, text in enumerate(("Meeting with OGS", "Themes/Assessment tool", "Accessibility PowerPoint Guide", "Accessibility toolkit", "IIC pilot flow chart", "User guide")):
        add_par(tf, n, text, 18, True)
    save(p, "autofit-over-columns", "A body shrunk to fit at 55% with lines 20% closer ends above a two-column bullet list; the body's last line and the list do not overlap and every line is readable")

    # Blank paragraphs as on slide 4 of the inclusion committee deck
    # (#3010): their unsized end marks inherit the master's size (32 pt in
    # this template), and the shrunk box rounds them to whole points as it
    # does its runs. Impress 24.2 draws 20 pt with lines 10% closer;
    # measuring the end marks unrounded, Decks took 19 pt at full spacing.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[1])
    title = s.shapes.title._element
    title.getparent().remove(title)
    box = s.placeholders[1]
    box.left, box.top, box.width, box.height = Pt(60), Pt(60), Pt(820), Pt(200)
    body = box.text_frame._txBody.bodyPr
    for child in list(body):
        body.remove(child)
    etree.SubElement(body, qn("a:normAutofit"))
    for n, text in enumerate(("Alpha line of text", "", "Bravo line of text", "", "Charlie line of text", "", "Delta line of text")):
        para = box.text_frame.paragraphs[0] if n == 0 else box.text_frame.add_paragraph()
        ppr = para._p.get_or_add_pPr()
        ppr.set("marL", "0")
        ppr.set("indent", "0")
        etree.SubElement(etree.SubElement(ppr, qn("a:spcBef")), qn("a:spcPts")).set("val", "600")
        etree.SubElement(ppr, qn("a:buNone"))
        if text:
            r = para.add_run()
            r.text, r.font.name = text, "Arial"
        else:
            etree.SubElement(para._p, qn("a:endParaRPr")).set("lang", "en-US")
    save(p, "autofit-blank-lines", "Four lines with a blank line between each, shrunk to 20pt with lines 10% closer; each line sits where LibreOffice draws it")

    # A body placeholder whose 20 pt runs differ from its 32 pt level-1
    # default, shrunk to fit: LibreOffice 24.2.7 draws them at 19 pt. It
    # does not take its fit's steps from that default; we take ours from the
    # first run (#3010).
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[1])
    title = s.shapes.title._element
    title.getparent().remove(title)
    body = s.placeholders[1]
    body.left, body.top, body.width, body.height = Pt(60), Pt(40), Pt(600), Pt(138)
    etree.SubElement(body.text_frame._txBody.bodyPr, qn("a:normAutofit"))
    body.text_frame.text = "\n".join((
        "Quarterly review of the programme",
        "Delivery against the agreed plan",
        "Risks raised by the pay centre teams",
        "Next steps and owners for each item",
        "Questions from the steering committee",
    ))
    for para in body.text_frame.paragraphs:
        para.runs[0].font.size, para.runs[0].font.name = Pt(20), "Arial"
    save(p, "autofit-placeholder-run-size", "Five 20pt bullets in a body placeholder whose default is 32pt, shrunk to 19pt; each line sits where LibreOffice draws it")

    # Slide 5 of the real deck in #1406: a 26 pt bold lead and 22 pt bold
    # sub-heads over 22 pt paragraphs, 6 pt before and after each, shrunk by
    # a stored 92.5% with lines 20% closer. Impress 24.2 settles on 19/16 pt
    # at full line spacing: its search tries 75%, 20/16 pt, which overflows,
    # and so nothing larger, though 21/18 pt at 90% spacing would fit (#3343).
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    tf = s.shapes.add_textbox(Pt(66), Pt(148), Pt(850), Pt(373)).text_frame
    tf.word_wrap = True
    body = tf._txBody.bodyPr
    for child in list(body):
        body.remove(child)
    fit = etree.SubElement(body, qn("a:normAutofit"))
    fit.set("fontScale", "92500")
    fit.set("lnSpcReduction", "20000")
    for n, (text, size, bold, indent) in enumerate((
        ("The stakeholders identified as relevant to the Virtual Assistant prototype phase include:", 26, True, False),
        ("Compensation Advisors, Pay Experts, and Management Teams", 22, True, True),
        ("This includes individual compensation advisors, pay center team leads and coaches along with the Pay Administration Branch (Pay Systems Access and Compliance Team, Reporting and Analytics Team, Pay Support and Data Integrity Team).", 22, False, False),
        ("Clients", 22, True, True),
        ("This includes individuals whose cases will be impacted by the Virtual Assistant.", 22, False, False),
        ("Government of Canada Executives at Public Services and Procurement Canada", 22, True, True),
        ("This includes the executive cadre ultimately responsible for the design and sound management of Pay Operations at PSPC.", 22, False, False),
        ("Technical and Subject Matter Experts", 22, True, True),
        ("Includes individuals and teams whether at PSPC or elsewhere, who provide technical and subject matter expertise on pay systems, data and policy.", 22, False, False),
    )):
        para = tf.paragraphs[0] if n == 0 else tf.add_paragraph()
        ppr = para._p.get_or_add_pPr()
        if indent or n == 0:
            ppr.set("marL", "457200" if indent else "0")
            ppr.set("indent", "0")
        for tag in ("a:spcBef", "a:spcAft"):
            etree.SubElement(etree.SubElement(ppr, qn(tag)), qn("a:spcPts")).set("val", "600")
        if indent or n == 0:
            etree.SubElement(ppr, qn("a:buNone"))
        r = para.add_run()
        r.text = text
        r.font.size, r.font.bold, r.font.name = Pt(size), bold, "Arial"
    save(p, "autofit-stakeholders", "A body of 26 and 22 pt paragraphs with 6 pt spacing, stored at 92.5% with lines 20% closer, is drawn at 19/16 pt with full line spacing, as LibreOffice draws it; every line is readable")

    # Reduced from slide 6 of the real deck in #1406: the title "Virtual
    # Assistant \u2013 Data sources and governance". It is a type=title
    # placeholder with a bare normAutofit, word wrap on, anchor middle,
    # default insets, 90% line spacing and a 40 pt bold Arial run in 22C2F3,
    # in a 828 x 61.1 pt box at (66, 73.3) pt. Layout 2 draws a navy banner
    # (Rectangle 8, 16283E, 960 x 137 pt) behind it; the banner's decorative
    # picture at the right (Picture 11) is added to the slide behind the
    # title, as a layout picture relationship is awkward to build here. It is
    # a dark navy gradient so the light-blue title stays readable over it.
    from pptx.enum.text import MSO_ANCHOR, PP_ALIGN
    p = deck()
    layout = p.slide_layouts[5]
    ns = 'xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"'
    layout.shapes._spTree.append(etree.fromstring(
        f"""<p:sp {ns}><p:nvSpPr><p:cNvPr id="92" name="Rectangle 8"/><p:cNvSpPr/><p:nvPr userDrawn="1"/></p:nvSpPr>
        <p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="12192000" cy="1741179"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom>
        <a:solidFill><a:srgbClr val="16283E"/></a:solidFill><a:ln><a:noFill/></a:ln></p:spPr></p:sp>"""))
    grad_path = os.path.join(d, "title-data-sources-banner.png")
    grad = Image.new("RGB", (300, 137))
    gd = ImageDraw.Draw(grad)
    for x in range(300):
        gd.line([(x, 0), (x, 136)], fill=(22 + x // 12, 40 + x // 10, 62 + x // 6))
    grad.save(grad_path)
    s = p.slides.add_slide(layout)
    pic = s.shapes.add_picture(grad_path, Emu(8356434), Emu(9244), Emu(3824680), Emu(1741179))
    s.shapes._spTree.remove(pic._element)
    s.shapes._spTree.insert(2, pic._element)  # behind the title
    title = s.shapes.title
    title.left, title.top, title.width, title.height = Emu(838200), Emu(931195), Emu(10515600), Emu(775698)
    tf = title.text_frame
    tf.word_wrap = True
    tf.vertical_anchor = MSO_ANCHOR.MIDDLE
    body = tf._txBody.bodyPr
    for child in list(body):
        body.remove(child)
    etree.SubElement(body, qn("a:normAutofit"))
    para = tf.paragraphs[0]
    para.alignment = PP_ALIGN.LEFT
    etree.SubElement(etree.SubElement(para._p.get_or_add_pPr(), qn("a:lnSpc")), qn("a:spcPct")).set("val", "90000")
    r = para.add_run()
    r.text = "Virtual Assistant \u2013 Data sources and governance"
    r.font.size, r.font.bold, r.font.name = Pt(40), True, "Arial"
    r.font.color.rgb = RGBColor(0x22, 0xC2, 0xF3)
    save(p, "title-data-sources", "LibreOffice draws the light-blue title whole and readable over the navy banner, with the picture at the right")

    from pptx.enum.text import MSO_ANCHOR, PP_ALIGN
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    for (x, y), runs in (
        ((100.3, 149.9), (("The number of presenting teams who participated in the Pilot.", False),)),
        ((303.4, 141.7), (("The number of presenting teams who decided that their documents were ", False), ("not eligible ", True), ("for OpenGov.", False))),
        ((503.7, 149.9), (("The number presenting teams who decided that their documents were ", False), ("eligible", True), (" for OpenGov.", False))),
        ((701.3, 150.9), (("The number of ", False), ("new", True), (" documents in the process of being published on the Portal", False))),
    ):
        sh = s.shapes.add_shape(MSO_SHAPE.RECTANGLE, Pt(x), Pt(y), Pt(168.2), Pt(290.5))
        sh.fill.solid()
        sh.fill.fore_color.rgb = RGBColor(0xE7, 0xE6, 0xE6)
        sh.line.fill.background()
        tf = sh.text_frame
        tf.word_wrap = True
        tf.vertical_anchor = MSO_ANCHOR.MIDDLE
        tf.margin_left = tf.margin_right = tf.margin_top = tf.margin_bottom = Pt(3)
        para = tf.paragraphs[0]
        para.alignment = PP_ALIGN.CENTER
        for text, bold in runs:
            r = para.add_run()
            r.text = text
            r.font.size = Pt(16)
            r.font.bold = bold
            r.font.color.rgb = RGBColor(0x1A, 0x1A, 0x1A)
    save(p, "centered-card-text", "Four centred 16pt card texts, one with a bold word mid-sentence, wrap at the same words as LibreOffice and every line is readable")

    # Reduced from slide 3 of the real deck in #1395: two adjacent bold 18pt
    # titles in a group, wrap="square" + spAutoFit, centred, top-anchored,
    # default insets. Offsets are the source's slide coordinates (its group
    # maps child space to slide space by a pure shift, so the group here is
    # built directly in slide space).
    from pptx.enum.text import MSO_AUTO_SIZE
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    grp = s.shapes.add_group_shape()
    for x, y, w, h, paras in (
        (6686573 + 55336, 4257120 - 74420, 1828572, 646331, (("Areas of Improvements", 18),)),
        (9325421 + 55336, 4266699 - 74420, 2382055, 784830, (("Topics Employees want to learn about", 18), ("(based on open-text comments)", 9))),
    ):
        tf = grp.shapes.add_textbox(Emu(x), Emu(y), Emu(w), Emu(h)).text_frame
        tf.word_wrap = True
        tf.auto_size = MSO_AUTO_SIZE.SHAPE_TO_FIT_TEXT
        tf.vertical_anchor = MSO_ANCHOR.TOP
        for n, (text, size) in enumerate(paras):
            para = tf.paragraphs[0] if n == 0 else tf.add_paragraph()
            para.alignment = PP_ALIGN.CENTER
            r = para.add_run()
            r.text = text
            r.font.size = Pt(size)
            r.font.bold = True
            if size == 9:
                r.font.name = "Arial"
    save(p, "autofit-wrapped-titles", "Both bold titles wrap at the same words as LibreOffice, the boxes' lines do not collide or merge, and every line is readable")

    # Reduced from slide 3 of the real deck in #1395: three narrow bold 18pt
    # titles whose longest word ("Strengths", "Improvements") is wider than
    # the box, so LibreOffice breaks inside the word. Font is set to the
    # deck's theme font, Aptos, so both renderers use the same fallback.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    for x, y, w, text in (
        (700000, 1000000, 1227537, "Strengths"),
        (2400000, 1000000, 1828572, "Areas of Improvements"),
        (4800000, 1000000, 2382055, "Topics Employees want to learn about"),
    ):
        tf = s.shapes.add_textbox(Emu(x), Emu(y), Emu(w), Emu(400000)).text_frame
        tf.word_wrap = True
        tf.auto_size = MSO_AUTO_SIZE.SHAPE_TO_FIT_TEXT
        tf.vertical_anchor = MSO_ANCHOR.TOP
        tf.margin_left = tf.margin_right = Emu(91440)
        para = tf.paragraphs[0]
        para.alignment = PP_ALIGN.CENTER
        r = para.add_run()
        r.text = text
        r.font.size = Pt(18)
        r.font.bold = True
        r.font.name = "Aptos"
    save(p, "overlong-word-break", "Each title breaks where LibreOffice breaks it, including inside a word that is wider than its box; no glyph is clipped or lost; every line is readable")

    # #3347: LibreOffice breaks lines after a hyphen before a digit, never at
    # a slash past a paragraph's first word, and never between a full stop
    # and a number, where Unicode's rules (Pango's) say the opposite. In
    # narrow boxes each such break moves every line below it.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    for i, (w, text) in enumerate((
        (1.5, "Requests received in 2018-2019, 2019-2020 and 2020-2021 by region"),
        (2.0, "Changes since COVID-19 and before Q2-2025 under review"),
        (2.0, "Name the branch/region and the manager/employee for each claim"),
        (3.2, "Department for Education (2026) School belonging survey. "
              "https://www.gov.uk/government/publications/learner-voice-surveys-for-2025-to-2026/march-2026"),
        (1.6, "Answers to question No.2025 and form Ref:1048 stay whole"),
    )):
        tf = s.shapes.add_textbox(Inches(0.5 + i % 3 * 4), Inches(0.5 + i // 3 * 3.5), Inches(w), Inches(3)).text_frame
        fixed_box(tf)
        r = tf.paragraphs[0].add_run()
        r.text = text
        r.font.size = Pt(18)
        r.font.name = "Liberation Sans"
    save(p, "line-break-punctuation", "Every line breaks at the same place as in LibreOffice: after the hyphen of a year range, not at a slash inside a sentence")

    # #3005: a link over its own solidFill draws in the theme's hyperlink
    # colour, unless it asks for the text colour (ahyp:hlinkClr val="tx").
    from pptx.oxml import parse_xml
    keep_text = (
        '<a:extLst xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">'
        '<a:ext uri="{A12FA001-AC4F-418D-AE19-62706E023703}">'
        '<ahyp:hlinkClr xmlns:ahyp="http://schemas.microsoft.com/office/drawing/2018/hyperlinkcolor" val="tx"/>'
        '</a:ext></a:extLst>'
    )
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    box = s.shapes.add_textbox(Inches(1), Inches(1), Inches(11), Inches(1.5)).text_frame
    fixed_box(box)
    for keep in (False, True):
        para = box.paragraphs[0] if not box.paragraphs[0].runs else box.add_paragraph()
        r = para.add_run()
        r.text = "Link in the text colour" if keep else "Link in the theme colour"
        r.font.size = Pt(24)
        r.font.color.rgb = RGBColor(0xC0, 0x30, 0x30)
        r.hyperlink.address = "https://example.com/"
        if keep:
            r._r.rPr.find(qn("a:hlinkClick")).append(parse_xml(keep_text))
    save(p, "hyperlink-over-fill", "In the text box, the theme-colour link is the theme's hyperlink blue and the text-colour link is red; both are underlined")

    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    sh = s.shapes.add_shape(MSO_SHAPE.RECTANGLE, Inches(5), Inches(2.5), Inches(3), Inches(2))
    sh.rotation = 30
    save(p, "rotation", "A rectangle rotated 30 degrees clockwise")

    # Reduced from slide 7 of the real deck in #1382 (#2964): phrases marked
    # with `a:highlight`, which Impress draws on a pale-blue band.
    p = deck()
    s = p.slides.add_slide(p.slide_layouts[6])
    tf = s.shapes.add_textbox(Inches(1), Inches(2), Inches(11), Inches(1)).text_frame
    fixed_box(tf)
    for text in ("Plain text before, ", "a highlighted phrase", ", then plain again."):
        r = tf.paragraphs[0].add_run()
        r.text = text
        r.font.size, r.font.name = Pt(28), "Arial"
        r.font.color.rgb = RGBColor(0, 0, 0)
    rpr = tf.paragraphs[0].runs[1]._r.get_or_add_rPr()
    mark = rpr.makeelement(qn("a:highlight"), {})
    mark.append(mark.makeelement(qn("a:srgbClr"), {"val": "B2E0F1"}))
    # CT_TextCharacterProperties order: the fill, the highlight, the fonts.
    rpr.find(qn("a:latin")).addprevious(mark)
    save(p, "text-run-highlight", "A pale-blue band behind 'a highlighted phrase' only; all the text is black and the runs beside it have no background")

    # Impress keeps prompt text in its masters ("Click to edit Master title
    # style") and page-number frames that slides switch on for themselves.
    # Neither shows here; the master's own text and bar do.
    import zipfile

    ns = " ".join(
        f'xmlns:{prefix}="urn:oasis:names:tc:opendocument:xmlns:{name}:1.0"'
        for prefix, name in (
            ("office", "office"), ("style", "style"), ("text", "text"), ("draw", "drawing"),
            ("fo", "xsl-fo-compatible"), ("svg", "svg-compatible"), ("presentation", "presentation"),
            ("table", "table"),
        )
    ) + ' xmlns:xlink="http://www.w3.org/1999/xlink"'

    def frame(cls, y, text):
        kind = f'presentation:style-name="pr1" presentation:class="{cls}"' if cls else 'draw:style-name="gr1"'
        return (
            f'<draw:frame {kind} draw:layer="layout" svg:x="2cm" svg:y="{y}cm" svg:width="21cm" svg:height="2cm">'
            f'<draw:text-box><text:p text:style-name="P1"><text:span text:style-name="T1">{text}</text:span></text:p></draw:text-box></draw:frame>'
        )

    plain = '<style:graphic-properties draw:stroke="none" draw:fill="none" draw:auto-grow-height="false" '
    plain += 'fo:padding-left="0.25cm" fo:padding-right="0.25cm" fo:padding-top="0.125cm" fo:padding-bottom="0.125cm"/>'
    looks = (
        f'<style:style style:name="pr1" style:family="presentation">{plain}</style:style>'
        f'<style:style style:name="gr1" style:family="graphic">{plain}</style:style>'
        '<style:style style:name="gr2" style:family="graphic"><style:graphic-properties draw:stroke="none" '
        'draw:fill="solid" draw:fill-color="#26a269"/></style:style>'
        '<style:style style:name="P1" style:family="paragraph"><style:paragraph-properties fo:text-align="start"/></style:style>'
        '<style:style style:name="T1" style:family="text"><style:text-properties fo:font-family="\'Liberation Sans\'" '
        'fo:font-size="28pt" fo:color="#000000"/></style:style>'
        '<style:style style:name="dp1" style:family="drawing-page"><style:drawing-page-properties draw:fill="none" '
        'presentation:background-visible="true" presentation:background-objects-visible="true" '
        'presentation:display-footer="false" presentation:display-page-number="false" '
        'presentation:display-date-time="false"/></style:style>'
    )
    master = (
        '<draw:rect draw:style-name="gr2" draw:layer="backgroundobjects" svg:x="0cm" svg:y="13.288cm" svg:width="25.4cm" svg:height="1cm"/>'
        + frame("title", 1, "Click to edit Master title style")
        + frame("outline", 5, "Click to edit Master text styles")
        + frame("page-number", 9, "<text:page-number>&lt;number&gt;</text:page-number>")
        + frame("", 11, "Text on the master")
    )
    def save_odp(name, page, expect, master="", named="", auto="", master_auto="", size=(25.4, 14.288), pages=None, master_page="dp1", files=()):
        """One slide holding `page` (or everything in office:presentation, as
        `pages`), with `named` styles in office:styles, and beside `looks`
        `auto` in content.xml and `master_auto` in styles.xml. The master is
        a page of style `master_page`; `files` are more parts, (path, bytes)."""
        pages = pages or f'<draw:page draw:name="One" draw:style-name="dp1" draw:master-page-name="Default">{page}</draw:page>'
        path = os.path.join(d, f"{name}.odp")
        with zipfile.ZipFile(path, "w") as z:
            z.writestr("mimetype", "application/vnd.oasis.opendocument.presentation", compress_type=zipfile.ZIP_STORED)
            z.writestr(
                "META-INF/manifest.xml",
                '<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3">'
                '<manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.presentation"/>'
                '<manifest:file-entry manifest:full-path="styles.xml" manifest:media-type="text/xml"/>'
                '<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>'
                + "".join(f'<manifest:file-entry manifest:full-path="{path}" manifest:media-type="image/png"/>' for path, _ in files)
                + "</manifest:manifest>",
            )
            for part in files:
                z.writestr(*part)
            z.writestr(
                "styles.xml",
                # Without <office:styles>, LibreOffice skips the masters too.
                f'<office:document-styles {ns} office:version="1.3"><office:styles>{named}</office:styles><office:automatic-styles>'
                f'<style:page-layout style:name="PM1"><style:page-layout-properties fo:page-width="{size[0]}cm" fo:page-height="{size[1]}cm" '
                'fo:margin-top="0cm" fo:margin-bottom="0cm" fo:margin-left="0cm" fo:margin-right="0cm"/></style:page-layout>'
                f'{looks}{master_auto}</office:automatic-styles><office:master-styles>'
                f'<style:master-page style:name="Default" style:page-layout-name="PM1" draw:style-name="{master_page}">{master}</style:master-page>'
                '</office:master-styles></office:document-styles>',
            )
            z.writestr(
                "content.xml",
                f'<office:document-content {ns} office:version="1.3"><office:automatic-styles>{looks}{auto}</office:automatic-styles>'
                "<office:body><office:presentation>"
                f"{pages}</office:presentation></office:body></office:document-content>",
            )
        core.add("decks", name, path, expect)

    save_odp("odp-master-prompts", frame("title", 1, "The slide's own title"),
             "The slide's title, the text on the master and a green bar; no 'Click to edit' prompt and no <number>",
             master=master)

    # The same frames as Impress itself writes them: small text sized by the
    # paragraph, in a row along the bottom. Each slide says which it shows.
    def field(cls, x, w, para, text):
        return (
            f'<draw:frame presentation:style-name="pr1" presentation:class="{cls}" draw:layer="backgroundobjects" '
            f'svg:x="{x}cm" svg:y="12.5cm" svg:width="{w}cm" svg:height="1.2cm">'
            f'<draw:text-box><text:p text:style-name="{para}">{text}</text:p></draw:text-box></draw:frame>'
        )

    small = "".join(
        f'<style:style style:name="{name}" style:family="paragraph"><style:paragraph-properties fo:text-align="{align}"/>'
        f'<style:text-properties fo:font-family="\'Liberation Sans\'" fo:font-size="{size}" fo:color="{color}"/></style:style>'
        for name, align, size, color in (("MP1", "start", "14pt", "#1c71d8"), ("MP2", "center", "14pt", "#000000"), ("MP3", "end", "20pt", "#c01c28"))
    )
    number = "<text:page-number>&lt;number&gt;</text:page-number>"
    fields = (
        field("date-time", 1.5, 6, "MP1", "<presentation:date-time/>")
        + field("footer", 8.5, 9, "MP2", "<presentation:footer/>")
        + field("page-number", 18, 6, "MP3", f"Slide {number}")
    )

    def shows(name, footer, page, date):
        return (
            f'<style:style style:name="{name}" style:family="drawing-page"><style:drawing-page-properties draw:fill="none" '
            'presentation:background-visible="true" presentation:background-objects-visible="true" '
            f'presentation:display-footer="{footer}" presentation:display-page-number="{page}" '
            f'presentation:display-date-time="{date}"/></style:style>'
        ).replace("True", "true").replace("False", "false")

    def slide(n, style, text, uses=""):
        return f'<draw:page draw:name="S{n}" draw:style-name="{style}" draw:master-page-name="Default"{uses}>{frame("title", 1, text)}</draw:page>'

    save_odp(
        "odp-page-fields", "",
        "Along the bottom, slide 1 has the date '4 May' in blue, the centred footer 'Quarterly review' and 'Slide 1' in larger red; "
        "slide 2 has only 'Slide 2'; slide 3 only the footer 'Draft & notes'; slide 4 nothing",
        master=fields,
        master_auto=small,
        auto=shows("dp2", True, True, True) + shows("dp3", False, True, False) + shows("dp4", True, False, False),
        pages='<presentation:footer-decl presentation:name="ftr1">Quarterly review</presentation:footer-decl>'
        '<presentation:footer-decl presentation:name="ftr2">Draft &amp; notes</presentation:footer-decl>'
        '<presentation:date-time-decl presentation:name="dtd1" presentation:source="fixed">4 May</presentation:date-time-decl>'
        + slide(1, "dp2", "All three", ' presentation:use-footer-name="ftr1" presentation:use-date-time-name="dtd1"')
        + slide(2, "dp3", "Number only", ' presentation:use-footer-name="ftr1"')
        + slide(3, "dp4", "Footer only", ' presentation:use-footer-name="ftr2"')
        + slide(4, "dp1", "None of them", ' presentation:use-footer-name="ftr1" presentation:use-date-time-name="dtd1"'),
    )

    # Tables, which Decks skipped in an .odp. The first is Impress's own
    # shape: a template in styles.xml naming a cell style per part, and
    # cells with styles of their own over it. The second has no template:
    # its row names the cells' style, as a table from a .pptx is saved.
    # Large type, pale rules and light fills: OCR read one word of the
    # reference with 18pt text in a grey grid, and scored a misread.
    def cell_style(name, fill, border, text="", parent="", more=""):
        parent = f' style:parent-style-name="{parent}"' if parent else ""
        fill = f'<style:graphic-properties {fill} {more}/>' if fill or more else ""
        border = f"<style:paragraph-properties {border}/>" if border else ""
        text = f"<style:text-properties {text}/>" if text else ""
        return f'<style:style style:name="{name}" style:family="table-cell"{parent}>{fill}{border}{text}</style:style>'

    def solid(colour):
        return f'draw:fill="solid" draw:fill-color="#{colour}"'

    pad = 'fo:padding-left="0.25cm" fo:padding-right="0.25cm" fo:padding-top="0.13cm" fo:padding-bottom="0.13cm"'
    named = (
        cell_style("base", solid("ffffff"), 'fo:border="1pt solid #c0bfbc"',
                   'fo:font-family="\'Liberation Sans\'" fo:font-size="24pt" fo:color="#000000"', more=pad)
        + cell_style("head", solid("1a5fb4"), "", 'fo:color="#ffffff" fo:font-weight="bold"', "base")
        + cell_style("band", solid("deddda"), "", "", "base")
        + '<table:table-template table:name="lab"><table:first-row table:style-name="head"/>'
        '<table:odd-rows table:style-name="band"/><table:even-rows table:style-name="base"/>'
        '<table:body table:style-name="base"/></table:table-template>'
    )
    auto = (
        '<style:style style:name="co1" style:family="table-column"><style:table-column-properties style:column-width="12cm"/></style:style>'
        '<style:style style:name="co2" style:family="table-column"><style:table-column-properties style:column-width="8cm"/></style:style>'
        '<style:style style:name="ro1" style:family="table-row"><style:table-row-properties style:row-height="1.7cm"/></style:style>'
        '<style:style style:name="ro2" style:family="table-row"><style:table-row-properties style:row-height="2.7cm"/></style:style>'
        '<style:style style:name="Pr" style:family="paragraph"><style:paragraph-properties fo:text-align="end"/></style:style>'
        + cell_style("ce1", 'draw:fill-color="#f9f06b"', "")
        + cell_style("ce2", "", 'fo:border="1pt solid #c0bfbc" fo:border-bottom="3pt solid #c01c28"', more='draw:textarea-vertical-align="middle"')
        + cell_style("ce3", solid("8ff0a4"), 'fo:border="none"',
                     'fo:font-family="\'Liberation Sans\'" fo:font-size="24pt"',
                     more='fo:padding-left="1cm" fo:padding-right="0.2cm" fo:padding-top="0.2cm" fo:padding-bottom="0.2cm" '
                     'draw:textarea-vertical-align="bottom"')
    )

    def tc(text, attrs="", para=""):
        return f"<table:table-cell{attrs}><text:p{para}>{text}</text:p></table:table-cell>"

    def table(y, height, attrs, columns, rows):
        return (
            f'<draw:frame draw:style-name="gr1" draw:layer="layout" svg:x="2.6cm" svg:y="{y}cm" svg:width="28cm" svg:height="{height}cm">'
            f"<table:table{attrs}>{columns}{rows}</table:table></draw:frame>"
        )

    right = ' text:style-name="Pr"'
    templated = table(
        1.3, 7.8, ' table:template-name="lab" table:use-first-row-styles="true" table:use-banding-rows-styles="true"',
        '<table:table-column table:style-name="co1"/><table:table-column table:style-name="co2" table:number-columns-repeated="2"/>',
        '<table:table-row table:style-name="ro1">' + tc("Region") + tc("Planned", para=right) + tc("Actual", para=right) + "</table:table-row>"
        '<table:table-row table:style-name="ro1">' + tc("North") + tc("120", para=right) + tc("135", ' table:style-name="ce1"', right) + "</table:table-row>"
        '<table:table-row table:style-name="ro1">' + tc("South") + tc("90", para=right) + tc("88", para=right) + "</table:table-row>"
        '<table:table-row table:style-name="ro2">' + tc("Two columns", ' table:style-name="ce2" table:number-columns-spanned="2"')
        + "<table:covered-table-cell/>" + tc("223", ' table:style-name="ce2"', right) + "</table:table-row>",
    )
    plain_table = table(
        12, 4, "",
        '<table:table-column table:style-name="co1"/><table:table-column table:style-name="co2"/><table:table-column table:style-name="co2"/>',
        '<table:table-row table:style-name="ro2" table:default-cell-style-name="ce3">' + tc("Low left") + tc("Second") + tc("Third") + "</table:table-row>",
    )
    save_odp("odp-tables", templated + plain_table,
             "Two tables. The upper has a blue header row in white bold text, a grey and a white band, one yellow cell, "
             "numbers aligned right, and a last row whose first cell spans two columns over a thick red line. "
             "The lower is one green row, its text at the bottom of each cell",
             named=named, auto=auto, size=(33.867, 19.05))

    # What Impress's own decks leave to styles. A converted deck states each
    # run's look on the run; one typed in Impress has bare paragraphs, and
    # its title is 44pt and centred, its bullets sized and indented by level,
    # because the frame's style descends from the master's.
    def style(name, family, props, parent=""):
        parent = f' style:parent-style-name="{parent}"' if parent else ""
        return f'<style:style style:name="{name}" style:family="{family}"{parent}>{props}</style:style>'

    levels = "".join(
        f'<text:list-level-style-bullet text:level="{n}" text:bullet-char="{char}"><style:list-level-properties '
        f'text:space-before="{before}cm" text:min-label-width="0.8cm"/><style:text-properties fo:font-family="\'Liberation Sans\'"/></text:list-level-style-bullet>'
        for n, char, before in ((1, "•", 0.3), (2, "–", 1.5))
    )
    named = (
        '<style:default-style style:family="graphic"><style:paragraph-properties style:font-independent-line-spacing="false"/>'
        '<style:text-properties fo:font-family="\'Liberation Sans\'" fo:font-size="20pt"/></style:default-style>'
        + style("standard", "graphic", '<style:graphic-properties draw:stroke="solid" svg:stroke-width="0.06cm" svg:stroke-color="#1a5fb4" '
                'draw:fill="solid" draw:fill-color="#99c1f1" fo:padding-left="0.25cm" fo:padding-right="0.25cm" fo:padding-top="0.125cm" fo:padding-bottom="0.125cm"/>')
        + style("Default-title", "presentation", '<style:graphic-properties draw:stroke="none" draw:fill="none" '
                'draw:textarea-vertical-align="middle"/><style:paragraph-properties fo:text-align="center"/>'
                '<style:text-properties fo:font-size="40pt" fo:font-weight="bold" fo:color="#1c71d8"/>')
        + style("Default-outline1", "presentation", '<style:graphic-properties draw:stroke="none" draw:fill="none"/>'
                '<style:paragraph-properties fo:margin-top="0.4cm"/><style:text-properties fo:font-size="28pt"/>')
        + style("Default-outline2", "presentation", '<style:paragraph-properties fo:margin-top="0.3cm"/>'
                '<style:text-properties fo:font-size="22pt" fo:color="#26a269"/>', "Default-outline1")
    )
    auto = (
        style("pr2", "presentation", "", "Default-title")
        + style("pr3", "presentation", "", "Default-outline1")
        + style("gr3", "graphic", '<style:graphic-properties draw:textarea-vertical-align="middle" draw:textarea-horizontal-align="center"/>', "standard")
        + style("gr4", "graphic", '<style:graphic-properties draw:stroke="none" draw:fill="solid" draw:fill-color="#f9f06b"/>', "standard")
        + style("T2", "text", '<style:text-properties fo:background-color="#f9f06b"/>')
        + f'<text:list-style style:name="L2">{levels}</text:list-style>'
    )

    def at(x, y, w, h):
        return f'draw:layer="layout" svg:x="{x}cm" svg:y="{y}cm" svg:width="{w}cm" svg:height="{h}cm"'

    save_odp(
        "odp-impress-styles",
        f'<draw:frame presentation:style-name="pr2" presentation:class="title" {at(1.4, 0.6, 22.6, 2.4)}><draw:text-box><text:p>Harbour survey</text:p></draw:text-box></draw:frame>'
        f'<draw:frame presentation:style-name="pr3" presentation:class="outline" {at(1.4, 3.4, 12, 9)}><draw:text-box><text:list text:style-name="L2">'
        "<text:list-item><text:p>Tides and depth</text:p><text:list><text:list-item><text:p>Measured hourly</text:p></text:list-item></text:list></text:list-item>"
        '<text:list-item><text:p>Next <text:span text:style-name="T2">steps</text:span></text:p></text:list-item></text:list></draw:text-box></draw:frame>'
        f'<draw:rect draw:style-name="gr3" {at(15, 3.6, 8, 2.4)}><text:p>North pier</text:p></draw:rect>'
        f'<draw:ellipse draw:style-name="gr3" {at(15, 7, 8, 3)}><text:p>Basin</text:p></draw:ellipse>'
        '<draw:line draw:style-name="gr3" draw:layer="layout" svg:x1="19cm" svg:y1="6cm" svg:x2="19cm" svg:y2="7cm"><text:p/></draw:line>'
        f'<draw:frame draw:style-name="gr4" {at(15, 11, 8, 1.4)}><draw:text-box><text:p>South wall</text:p></draw:text-box></draw:frame>',
        "A bold blue centred title; two large bullets with a smaller green one, a dash, indented between them, 'steps' on yellow; at the right "
        "'North pier' centred in a blue box, a short line down to 'Basin' in an ellipse, and 'South wall' in a yellow box",
        named=named, auto=auto,
    )

    # What lies behind a slide: the master's gradient and its bar, a picture
    # tiled over the slide, a colour, and a slide that leaves both out.
    def chequer():
        picture = Image.new("RGB", (40, 40), "#ffffff")
        ImageDraw.Draw(picture).rectangle((0, 0, 19, 19), fill="#99c1f1")
        ImageDraw.Draw(picture).rectangle((20, 20, 39, 39), fill="#99c1f1")
        out = io.BytesIO()
        picture.save(out, "PNG")
        return out.getvalue()

    def fill(name, props):
        return style(name, "drawing-page", f'<style:drawing-page-properties presentation:display-footer="false" '
                     f'presentation:display-page-number="false" presentation:display-date-time="false" {props}/>')

    def backed(n, page_style, text):
        return f'<draw:page draw:name="S{n}" draw:style-name="{page_style}" draw:master-page-name="Default">{frame("", 1, text)}</draw:page>'

    save_odp(
        "odp-backgrounds", "",
        "Slide 1: yellow at the top fading to blue, a green bar along the bottom. Slide 2: a pale chequered pattern, the bar. "
        "Slide 3: plain pink, the bar. Slide 4: plain white, no bar",
        master='<draw:rect draw:style-name="gr2" draw:layer="backgroundobjects" svg:x="0cm" svg:y="13.288cm" svg:width="25.4cm" svg:height="1cm"/>',
        named='<draw:gradient draw:name="Sky" draw:style="linear" draw:start-color="#f9f06b" draw:end-color="#62a0ea" draw:angle="0deg" draw:border="0%"/>'
        '<draw:fill-image draw:name="Chequer" xlink:href="Pictures/chequer.png" xlink:type="simple" xlink:show="embed" xlink:actuate="onLoad"/>',
        master_auto=fill("dp6", 'draw:fill="gradient" draw:fill-gradient-name="Sky"'),
        master_page="dp6",
        auto=fill("dp7", 'draw:fill="bitmap" draw:fill-image-name="Chequer" style:repeat="repeat" draw:fill-image-width="2.54cm" '
                  'draw:fill-image-height="2.54cm" draw:fill-image-ref-point="top-left" draw:opacity="40%"')
        + fill("dp8", 'draw:fill="solid" draw:fill-color="#f8c8dc"')
        + fill("dp9", 'presentation:background-visible="false" presentation:background-objects-visible="false"'),
        pages=backed(1, "dp1", "The master's gradient") + backed(2, "dp7", "A tiled picture") + backed(3, "dp8", "Its own colour")
        + backed(4, "dp9", "Nothing of the master"),
        files=[("Pictures/chequer.png", chequer())],
    )
