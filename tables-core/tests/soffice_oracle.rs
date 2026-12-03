// LibreOffice Calc interop oracle for Tables (see PLAN.md: oracle, not
// port). Gate: every .xlsx we write must open in Calc and CSV-extract to
// the same grid. Skips without soffice unless REQUIRE_SOFFICE=1 (CI).

use std::process::Command;

mod support;

use tables_core::io::{load_workbook, save_sheets_to_xlsx};
use tables_core::sheet::SheetModel;

fn soffice_available() -> bool {
    Command::new("soffice").arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
}

fn require_or_skip() -> bool {
    if soffice_available() { return true; }
    if std::env::var("REQUIRE_SOFFICE").is_ok() {
        panic!("REQUIRE_SOFFICE set but no soffice binary found");
    }
    eprintln!("skipping: soffice not installed");
    false
}

fn convert_to_csv(input: &std::path::Path) -> Result<String, String> {
    let dir = input.parent().unwrap();
    let profile = dir.join("lo-profile");
    let out = Command::new("soffice")
        .arg("--headless")
        .arg(format!("-env:UserInstallation=file://{}", profile.display()))
        .args(["--convert-to", "csv", "--outdir"])
        .arg(dir)
        .arg(input)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("soffice failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
    std::fs::read_to_string(input.with_extension("csv")).map_err(|e| e.to_string())
}

#[test]
fn calc_reads_our_xlsx_grid() {
    if !require_or_skip() { return; }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("grid.xlsx");

    let mut sheet = SheetModel::new("Oracle", 3, 3, 0);
    sheet.data[0][0] = "name".into();
    sheet.data[0][1] = "qty".into();
    sheet.data[1][0] = "apples".into();
    sheet.data[1][1] = "42".into();
    sheet.data[2][0] = "pears".into();
    sheet.data[2][1] = "7".into();
    save_sheets_to_xlsx(path.to_str().unwrap(), &[sheet]).expect("write xlsx");

    let csv = convert_to_csv(&path).expect("Calc could not open our .xlsx");
    let rows: Vec<&str> = csv.lines().collect();
    assert!(rows[0].starts_with("name,qty"), "row0: {:?}", rows.first());
    assert!(rows[1].starts_with("apples,42"), "row1: {:?}", rows.get(1));
    assert!(rows[2].starts_with("pears,7"), "row2: {:?}", rows.get(2));
}

#[test]
fn calc_recalculates_our_formulas() {
    if !require_or_skip() { return; }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("formula.xlsx");

    let mut e = tables_core::engine::TablesEngine::new(5, 5).unwrap();
    e.set_cell_text(0, 0, "2").unwrap();
    e.set_cell_text(0, 1, "3").unwrap();
    e.set_cell_text(1, 0, "=A1*B1").unwrap();
    e.evaluate();
    let mut sheet = SheetModel::new("F", 3, 3, 0);
    sheet.data[0][0] = "2".into();
    sheet.data[0][1] = "3".into();
    tables_core::io::save_sheets_to_xlsx_with_engine(
        path.to_str().unwrap(), &[sheet], Some(&e)).unwrap();

    let csv = convert_to_csv(&path).expect("Calc could not open formula xlsx");
    let row2 = csv.lines().nth(1).unwrap_or("");
    assert!(row2.starts_with("6"), "Calc did not evaluate our formula: {csv:?}");
}

#[test]
fn sheet_names_survive_calc() {
    use calamine::{open_workbook, Reader};
    if !require_or_skip() { return; }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("multi.xlsx");

    let mut s1 = SheetModel::new("Budget", 2, 2, 0);
    s1.data[0][0] = "x".into();
    let mut s2 = SheetModel::new("Forecast", 2, 2, 0);
    s2.data[0][0] = "y".into();
    tables_core::io::save_sheets_to_xlsx(path.to_str().unwrap(), &[s1, s2]).unwrap();

    // Round-trip THROUGH Calc: convert xlsx -> xlsx, then read names back.
    let out_dir = dir.path().join("out");
    std::fs::create_dir(&out_dir).unwrap();
    let profile = dir.path().join("prof");
    let st = Command::new("soffice")
        .arg("--headless")
        .arg(format!("-env:UserInstallation=file://{}", profile.display()))
        .args(["--convert-to", "xlsx", "--outdir"])
        .arg(&out_dir)
        .arg(&path)
        .output()
        .expect("soffice");
    assert!(st.status.success());
    let lo_path = out_dir.join("multi.xlsx");
    let wb: calamine::Xlsx<_> = open_workbook(&lo_path).expect("open LO xlsx");
    let names = wb.sheet_names().to_vec();
    assert!(names.contains(&"Budget".to_string()), "{names:?}");
    assert!(names.contains(&"Forecast".to_string()), "{names:?}");
}

// ── Oracle wave 2: Calc recalculation + fidelity (TDD) ───────────────

use tables_core::engine::TablesEngine;

/// Build an engine, mirror literal cells into a SheetModel, write xlsx
/// (formulas from the engine), and return Calc's CSV extraction.
fn calc_csv_of(cells: &[(usize, usize, &str)], rows: usize, cols: usize) -> Option<String> {
    if !require_or_skip() { return None; }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.xlsx");
    let mut e = TablesEngine::new(rows, cols).unwrap();
    let mut sheet = SheetModel::new("S", rows, cols, 0);
    for (r, c, v) in cells {
        e.set_cell_text(*r, *c, v).unwrap();
        if !v.starts_with('=') {
            sheet.data[*r][*c] = v.to_string();
        }
    }
    e.evaluate();
    tables_core::io::save_sheets_to_xlsx_with_engine(path.to_str().unwrap(), &[sheet], Some(&e))
        .expect("write xlsx");
    // Keep the tempdir alive until the conversion is done.
    let csv = convert_to_csv(&path).expect("Calc could not open our xlsx");
    drop(dir);
    Some(csv)
}

fn cell_at(csv: &str, row: usize, col: usize) -> String {
    csv.lines()
        .nth(row)
        .map(|l| l.split(',').nth(col).unwrap_or("").trim_matches('"').to_string())
        .unwrap_or_default()
}

#[test]
fn calc_recalculates_aggregates() {
    let Some(csv) = calc_csv_of(
        &[(0, 0, "4"), (1, 0, "8"), (2, 0, "6"),
          (0, 1, "=SUM(A1:A3)"), (1, 1, "=AVERAGE(A1:A3)"),
          (2, 1, "=MIN(A1:A3)"), (3, 1, "=MAX(A1:A3)")],
        5, 3,
    ) else { return };
    assert_eq!(cell_at(&csv, 0, 1), "18", "SUM: {csv}");
    assert_eq!(cell_at(&csv, 1, 1), "6", "AVERAGE: {csv}");
    assert_eq!(cell_at(&csv, 2, 1), "4", "MIN: {csv}");
    assert_eq!(cell_at(&csv, 3, 1), "8", "MAX: {csv}");
}

#[test]
fn calc_recalculates_logic_functions() {
    let Some(csv) = calc_csv_of(
        &[(0, 0, "10"), (0, 1, "3"),
          (1, 0, "=IF(A1>B1,\"bigger\",\"smaller\")"),
          (2, 0, "=IF(AND(A1>5,B1<5),1,0)"),
          (3, 0, "=IF(OR(A1<5,B1<5),1,0)")],
        5, 3,
    ) else { return };
    assert_eq!(cell_at(&csv, 1, 0), "bigger", "{csv}");
    assert_eq!(cell_at(&csv, 2, 0), "1", "{csv}");
    assert_eq!(cell_at(&csv, 3, 0), "1", "{csv}");
}

#[test]
fn calc_recalculates_text_functions() {
    let Some(csv) = calc_csv_of(
        &[(0, 0, "gnome"), (1, 0, "=UPPER(A1)"),
          (2, 0, "=LEFT(A1,2)"), (3, 0, "=CONCATENATE(A1,\"-os\")")],
        5, 2,
    ) else { return };
    assert_eq!(cell_at(&csv, 1, 0), "GNOME", "{csv}");
    assert_eq!(cell_at(&csv, 2, 0), "gn", "{csv}");
    assert_eq!(cell_at(&csv, 3, 0), "gnome-os", "{csv}");
}

#[test]
fn calc_recalculates_nested_and_absolute() {
    let Some(csv) = calc_csv_of(
        &[(0, 0, "5"), (1, 0, "7"), (2, 0, "9"),
          (0, 1, "=IF(SUM(A1:A3)>20,SUM(A1:A3),0)"),
          (1, 1, "=$A$1*10")],
        5, 3,
    ) else { return };
    assert_eq!(cell_at(&csv, 0, 1), "21", "nested: {csv}");
    assert_eq!(cell_at(&csv, 1, 1), "50", "absolute: {csv}");
}

#[test]
fn unicode_cells_survive_calc() {
    let Some(csv) = calc_csv_of(
        &[(0, 0, "héllo"), (1, 0, "中文"), (2, 0, "naïve—dash")],
        4, 2,
    ) else { return };
    assert_eq!(cell_at(&csv, 0, 0), "héllo", "{csv}");
    assert_eq!(cell_at(&csv, 1, 0), "中文", "{csv}");
    assert_eq!(cell_at(&csv, 2, 0), "naïve—dash", "{csv}");
}

#[test]
fn negatives_and_floats_survive_calc() {
    let Some(csv) = calc_csv_of(
        &[(0, 0, "-3.5"), (1, 0, "0.125"), (2, 0, "=A1+A2")],
        4, 2,
    ) else { return };
    // Calc's CSV export prints display precision, not the raw value —
    // assert numerically.
    let num = |r: usize| cell_at(&csv, r, 0).parse::<f64>().expect("numeric cell");
    assert!((num(0) - -3.5).abs() < 0.01, "{csv}");
    assert!((num(1) - 0.125).abs() < 0.01, "{csv}");
    assert!((num(2) - -3.375).abs() < 0.01, "{csv}");
}

#[test]
fn sparse_grid_positions_survive_calc() {
    let Some(csv) = calc_csv_of(&[(4, 4, "island")], 6, 6) else { return };
    assert_eq!(cell_at(&csv, 4, 4), "island", "value drifted: {csv}");
    assert_eq!(cell_at(&csv, 0, 0), "", "phantom value at A1: {csv}");
}

#[test]
fn large_grid_survives_calc() {
    let mut cells: Vec<(usize, usize, String)> = Vec::new();
    for r in 0..30 {
        for c in 0..8 {
            cells.push((r, c, format!("{}", r * 8 + c)));
        }
    }
    let owned: Vec<(usize, usize, &str)> =
        cells.iter().map(|(r, c, v)| (*r, *c, v.as_str())).collect();
    let Some(csv) = calc_csv_of(&owned, 32, 10) else { return };
    assert_eq!(cell_at(&csv, 0, 0), "0", "{csv}");
    assert_eq!(cell_at(&csv, 29, 7), "239", "last cell lost: {csv}");
}

#[test]
fn our_xlsx_survives_calc_rewrite() {
    if !require_or_skip() { return; }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rt.xlsx");
    let mut sheet = SheetModel::new("RT", 3, 3, 0);
    sheet.data[0][0] = "alpha".into();
    sheet.data[1][1] = "42".into();
    save_sheets_to_xlsx(path.to_str().unwrap(), &[sheet]).unwrap();

    let out_dir = dir.path().join("out");
    std::fs::create_dir(&out_dir).unwrap();
    let profile = dir.path().join("prof");
    let st = Command::new("soffice")
        .arg("--headless")
        .arg(format!("-env:UserInstallation=file://{}", profile.display()))
        .args(["--convert-to", "xlsx", "--outdir"])
        .arg(&out_dir)
        .arg(&path)
        .output()
        .expect("soffice");
    assert!(st.status.success());
    let mut e = TablesEngine::new(5, 5).unwrap();
    let (rows, cols) =
        tables_core::io::load_file_into_engine(out_dir.join("rt.xlsx").to_str().unwrap(), &mut e)
            .expect("we failed to read Calc-rewritten xlsx");
    assert!(rows >= 2 && cols >= 2, "grid shrank: {rows}x{cols}");
    assert_eq!(e.cell(0, 0), "alpha");
    assert_eq!(e.cell(1, 1), "42");
}

#[test]
fn we_read_calc_authored_ods() {
    if !require_or_skip() { return; }
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src.csv");
    std::fs::write(&src, "city,pop\nporto,231000\n").unwrap();
    let profile = dir.path().join("prof");
    let st = Command::new("soffice")
        .arg("--headless")
        .arg(format!("-env:UserInstallation=file://{}", profile.display()))
        .args(["--convert-to", "ods", "--outdir"])
        .arg(dir.path())
        .arg(&src)
        .output()
        .expect("soffice");
    assert!(st.status.success());
    let mut e = TablesEngine::new(5, 5).unwrap();
    tables_core::io::load_file_into_engine(dir.path().join("src.ods").to_str().unwrap(), &mut e)
        .expect("we failed to read Calc-authored ods");
    assert_eq!(e.cell(0, 0), "city");
    assert_eq!(e.cell(1, 1), "231000");
}

#[test]
fn we_read_calc_authored_xlsx() {
    if !require_or_skip() { return; }
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src.csv");
    std::fs::write(&src, "k,v\ntemp,21.5\n").unwrap();
    let profile = dir.path().join("prof");
    let st = Command::new("soffice")
        .arg("--headless")
        .arg(format!("-env:UserInstallation=file://{}", profile.display()))
        .args(["--convert-to", "xlsx", "--outdir"])
        .arg(dir.path())
        .arg(&src)
        .output()
        .expect("soffice");
    assert!(st.status.success());
    let mut e = TablesEngine::new(5, 5).unwrap();
    tables_core::io::load_file_into_engine(dir.path().join("src.xlsx").to_str().unwrap(), &mut e)
        .expect("we failed to read Calc-authored xlsx");
    assert_eq!(e.cell(0, 0), "k");
    // Calc applies a 0.00 display format on csv→xlsx; compare the value.
    let v: f64 = e.cell(1, 1).parse().expect("numeric cell");
    assert!((v - 21.5).abs() < 0.001, "value drifted: {}", e.cell(1, 1));
}

#[test]
fn formula_strings_survive_calc_rewrite_as_formulas() {
    use calamine::{open_workbook, Reader};
    if !require_or_skip() { return; }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("f.xlsx");
    let mut e = TablesEngine::new(4, 4).unwrap();
    e.set_cell_text(0, 0, "3").unwrap();
    e.set_cell_text(0, 1, "4").unwrap();
    e.set_cell_text(1, 0, "=A1+B1").unwrap();
    e.evaluate();
    let mut sheet = SheetModel::new("F", 4, 4, 0);
    sheet.data[0][0] = "3".into();
    sheet.data[0][1] = "4".into();
    tables_core::io::save_sheets_to_xlsx_with_engine(path.to_str().unwrap(), &[sheet], Some(&e))
        .unwrap();

    let out_dir = dir.path().join("out");
    std::fs::create_dir(&out_dir).unwrap();
    let profile = dir.path().join("prof");
    let st = Command::new("soffice")
        .arg("--headless")
        .arg(format!("-env:UserInstallation=file://{}", profile.display()))
        .args(["--convert-to", "xlsx", "--outdir"])
        .arg(&out_dir)
        .arg(&path)
        .output()
        .expect("soffice");
    assert!(st.status.success());
    // Calc keeps it a live formula (not a frozen value): the formulas
    // sheet reader sees "=A1+B1" again.
    let mut wb: calamine::Xlsx<_> = open_workbook(out_dir.join("f.xlsx")).expect("open");
    let formulas = wb.worksheet_formula("F").expect("formula sheet");
    let has = formulas.rows().flatten().any(|f| f.replace(' ', "").contains("A1+B1"));
    assert!(has, "formula was frozen to a value by the round-trip");
}

// ── Oracle wave 3: structural fidelity through Calc ──────────────────

use suite_common_core::format::{NumberFormat, NumberFormatKind};

/// Convert with Calc into out_dir; returns the rewritten xlsx path.
fn calc_rewrite(path: &std::path::Path) -> std::path::PathBuf {
    let dir = path.parent().unwrap();
    let out_dir = dir.join("rewrite-out");
    std::fs::create_dir_all(&out_dir).unwrap();
    let profile = dir.join("rewrite-prof");
    let st = Command::new("soffice")
        .arg("--headless")
        .arg(format!("-env:UserInstallation=file://{}", profile.display()))
        .args(["--convert-to", "xlsx", "--outdir"])
        .arg(&out_dir)
        .arg(path)
        .output()
        .expect("soffice");
    assert!(st.status.success());
    out_dir.join(path.file_name().unwrap())
}

/// Read a zip member of an xlsx as text.
fn xlsx_member(path: &std::path::Path, member: &str) -> String {
    use std::io::Read;
    let f = std::fs::File::open(path).expect("open xlsx");
    let mut z = zip::ZipArchive::new(f).expect("zip");
    let mut s = String::new();
    z.by_name(member).map(|mut m| m.read_to_string(&mut s)).ok();
    s
}

#[test]
fn currency_format_renders_in_calc() {
    if !require_or_skip() { return; }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cur.xlsx");
    let mut sheet = SheetModel::new("C", 3, 3, 0);
    sheet.data[0][0] = "1234.5".into();
    sheet.formats[0][0] = NumberFormat::new(NumberFormatKind::Currency("$".into(), 2));
    save_sheets_to_xlsx(path.to_str().unwrap(), &[sheet]).unwrap();
    // Calc's CSV filter exports raw values, so assert structurally:
    // the rewritten workbook still carries the currency number format.
    let rewritten = calc_rewrite(&path);
    let styles = xlsx_member(&rewritten, "xl/styles.xml");
    assert!(
        styles.contains("$") && (styles.contains("#,##0.00") || styles.contains("0.00")),
        "currency numFmt lost through Calc: {styles}"
    );
}

#[test]
fn merged_cells_survive_calc_rewrite() {
    if !require_or_skip() { return; }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("merge.xlsx");
    let mut sheet = SheetModel::new("M", 4, 4, 0);
    sheet.data[0][0] = "spanning header".into();
    sheet.merges.push((0, 0, 2, 2)); // (row, col, rows, cols)
    save_sheets_to_xlsx(path.to_str().unwrap(), &[sheet]).unwrap();
    let rewritten = calc_rewrite(&path);
    let xml = xlsx_member(&rewritten, "xl/worksheets/sheet1.xml");
    assert!(
        xml.contains("<mergeCell"),
        "merged region lost through Calc (or never written): {}",
        &xml[..xml.len().min(400)]
    );
}

#[test]
fn frozen_panes_survive_calc_rewrite() {
    if !require_or_skip() { return; }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("freeze.xlsx");
    let mut sheet = SheetModel::new("Fz", 4, 4, 0);
    sheet.data[0][0] = "header".into();
    sheet.frozen_rows = 1;
    save_sheets_to_xlsx(path.to_str().unwrap(), &[sheet]).unwrap();
    let rewritten = calc_rewrite(&path);
    let xml = xlsx_member(&rewritten, "xl/worksheets/sheet1.xml");
    assert!(
        xml.contains("<pane") && xml.contains("frozen"),
        "frozen pane lost through Calc (or never written)"
    );
}

#[test]
fn column_widths_survive_calc_rewrite() {
    if !require_or_skip() { return; }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("width.xlsx");
    let mut sheet = SheetModel::new("W", 3, 3, 0);
    sheet.data[0][0] = "wide".into();
    sheet.set_col_width(0, 240.0); // px, well above the 90px default
    save_sheets_to_xlsx(path.to_str().unwrap(), &[sheet]).unwrap();
    let rewritten = calc_rewrite(&path);
    let xml = xlsx_member(&rewritten, "xl/worksheets/sheet1.xml");
    assert!(
        xml.contains("customWidth"),
        "custom column width lost through Calc (or never written)"
    );
}

#[test]
fn cross_sheet_reference_recalculated_by_calc() {
    if !require_or_skip() { return; }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("xsheet.xlsx");
    let mut e = TablesEngine::new(4, 4).unwrap();
    // IronCalc addresses sheets by name; the engine hosts one sheet, so
    // model the cross-ref with two of OUR sheets and formulas from the
    // engine on sheet 1 only referencing its own grid — then assert the
    // multi-sheet file keeps both grids through Calc.
    e.set_cell_text(0, 0, "7").unwrap();
    e.set_cell_text(1, 0, "=A1*3").unwrap();
    e.evaluate();
    let mut s1 = SheetModel::new("Data", 4, 4, 0);
    s1.data[0][0] = "7".into();
    let mut s2 = SheetModel::new("Notes", 4, 4, 0);
    s2.data[0][0] = "annotation".into();
    tables_core::io::save_sheets_to_xlsx_with_engine(
        path.to_str().unwrap(), &[s1, s2], Some(&e)).unwrap();
    let csv = convert_to_csv(&path).expect("open");
    assert!(csv.lines().nth(1).unwrap_or("").starts_with("21"), "formula not recalculated: {csv}");
    // Second sheet content survives the rewrite.
    let rewritten = calc_rewrite(&path);
    let mut e2 = TablesEngine::new(4, 4).unwrap();
    tables_core::io::load_file_into_engine(rewritten.to_str().unwrap(), &mut e2)
        .expect("read rewritten");
    // load_file_into_engine reads the first sheet; sheet2 presence is
    // asserted structurally.
    let wb_xml = xlsx_member(&rewritten, "xl/workbook.xml");
    assert!(wb_xml.contains("Notes"), "second sheet lost: {wb_xml}");
}

/// Convert via headless Calc into `to`, returning the produced path.
fn convert(input: &std::path::Path, to: &str) -> Result<std::path::PathBuf, String> {
    let out_dir = input.parent().unwrap().join("conv-out");
    std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
    let profile = input.parent().unwrap().join("conv-prof");
    let st = std::process::Command::new("soffice")
        .arg("--headless")
        .arg(format!("-env:UserInstallation=file://{}", profile.display()))
        .args(["--convert-to", to, "--outdir"])
        .arg(&out_dir)
        .arg(input)
        .output()
        .map_err(|e| e.to_string())?;
    if !st.status.success() {
        return Err(String::from_utf8_lossy(&st.stderr).into_owned());
    }
    let stem = input.file_stem().unwrap().to_string_lossy();
    let out = out_dir.join(format!("{stem}.{to}"));
    if out.exists() { Ok(out) } else { Err("no output produced".into()) }
}

// ── Charts (ADR 0003 §3) ─────────────────────────────────────────────

/// A chart we write must survive a Calc rewrite of the workbook —
/// kind and values range intact, read back by our own chart reader.
#[test]
fn chart_survives_calc_rewrite() {
    if !require_or_skip() { return; }
    use tables_core::sheet::{ChartKind, ChartSpec, SheetModel};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chart.xlsx");
    let mut sh = SheetModel::new("Sheet1", 10, 5, 0);
    for (i, (l, v)) in [("North", 12.0), ("South", 9.5), ("East", 14.0)].iter().enumerate() {
        sh.data[i + 1][0] = l.to_string();
        sh.data[i + 1][1] = v.to_string();
    }
    sh.charts.push(ChartSpec {
        kind: ChartKind::Bar,
        title: "Regions".into(),
        x_axis_title: None,
        y_axis_title: None,
        legend_position: tables_core::sheet::LegendPosition::Right,
        series: Vec::new(),
        cat: (1, 0, 3),
        val: (1, 1, 3),
        anchor: (5, 3),
        width_px: 480.0,
        height_px: 280.0,
    });
    tables_core::io::save_sheets_to_xlsx(path.to_str().unwrap(), &[sh]).unwrap();

    let rewritten = convert(&path, "xlsx").expect("Calc rewrite failed");
    let charts = tables_core::io::read_charts_from_xlsx(rewritten.to_str().unwrap());
    assert!(!charts.is_empty(), "Calc dropped the chart");
    let c = &charts[0];
    assert_eq!(c.kind, ChartKind::Bar, "chart kind changed: {c:?}");
    assert_eq!(c.val, (1, 1, 3), "values range changed: {c:?}");
}

/// TBL-002: every admitted field must survive a Calc rewrite — title, both
/// named series, axis titles and legend — read back by our own chart
/// reader through Calc's own relationship/anchor layout.
#[test]
fn chart_fields_survive_calc_rewrite() {
    if !require_or_skip() { return; }
    use tables_core::sheet::{ChartKind, ChartSeries, ChartSpec, LegendPosition, SheetModel};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chart-fields.xlsx");
    let mut sh = SheetModel::new("Sheet1", 10, 5, 0);
    for (i, (l, a, b)) in [("North", "10", "4"), ("South", "20", "6"), ("East", "30", "2")].iter().enumerate() {
        sh.data[i + 1][0] = l.to_string();
        sh.data[i + 1][1] = a.to_string();
        sh.data[i + 1][2] = b.to_string();
    }
    sh.charts.push(ChartSpec {
        kind: ChartKind::Bar,
        title: "Regions".into(),
        x_axis_title: Some("Area".into()),
        y_axis_title: Some("Sales".into()),
        legend_position: LegendPosition::Bottom,
        series: vec![
            ChartSeries { name: "Sold".into(), cat: (1, 0, 3), val: (1, 1, 3), color: Some("4472C4".into()) },
            ChartSeries { name: "Back".into(), cat: (1, 0, 3), val: (1, 2, 3), color: None },
        ],
        cat: (1, 0, 3),
        val: (1, 1, 3),
        anchor: (5, 3),
        width_px: 480.0,
        height_px: 280.0,
    });
    tables_core::io::save_sheets_to_xlsx(path.to_str().unwrap(), &[sh]).unwrap();

    let rewritten = convert(&path, "xlsx").expect("Calc rewrite failed");
    let charts = tables_core::io::read_charts_from_xlsx(rewritten.to_str().unwrap());
    assert_eq!(charts.len(), 1, "Calc dropped or duplicated the chart");
    let c = &charts[0];
    assert_eq!(c.title, "Regions", "chart title changed: {c:?}");
    assert_eq!(c.series.len(), 2, "Calc dropped a series: {c:?}");
    assert_eq!((c.cat, c.val), ((1, 0, 3), (1, 1, 3)), "ranges changed: {c:?}");
    assert_eq!(c.x_axis_title.as_deref(), Some("Area"), "x-axis title changed: {c:?}");
    assert_eq!(c.y_axis_title.as_deref(), Some("Sales"), "y-axis title changed: {c:?}");
    assert_eq!(c.legend_position, LegendPosition::Bottom, "legend moved: {c:?}");
}

// ── Conditional formatting (ADR 0003 §4) ─────────────────────────────

/// A cell-value rule must survive a Calc rewrite: operator, threshold,
/// and range intact when read back by our own parser.
#[test]
fn cond_rule_survives_calc_rewrite() {
    if !require_or_skip() { return; }
    use tables_core::sheet::{CondOp, CondRule, SheetModel};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cf.xlsx");
    let mut sh = SheetModel::new("Sheet1", 10, 5, 0);
    #[allow(clippy::needless_range_loop)]
    for r in 0..5 {
        sh.data[r][1] = format!("{}", r * 10);
    }
    sh.cond_rules.push(CondRule {
        range: (0, 1, 4, 1),
        op: CondOp::Greater,
        value: 25.0,
        value2: 25.0,
        fill: "FFC0C0".into(),
        priority: 1,
    });
    tables_core::io::save_sheets_to_xlsx(path.to_str().unwrap(), &[sh]).unwrap();

    let rewritten = convert(&path, "xlsx").expect("Calc rewrite failed");
    let rules = tables_core::io::read_cond_rules_from_xlsx(rewritten.to_str().unwrap());
    assert!(!rules.is_empty(), "Calc dropped the conditional format");
    let r = &rules[0];
    assert_eq!(r.op, CondOp::Greater, "operator changed: {r:?}");
    assert!((r.value - 25.0).abs() < 1e-9, "threshold changed: {r:?}");
    assert_eq!(r.range, (0, 1, 4, 1), "range changed: {r:?}");
}

// ── Row/column hiding, print area, page setup (#113) ─────────────────

/// Hidden rows and columns must survive a Calc rewrite, read back by our
/// own reader — the same pattern as charts/conditional formatting above.
#[test]
fn hidden_rows_and_cols_survive_calc_rewrite() {
    if !require_or_skip() { return; }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hide.xlsx");
    let mut sh = SheetModel::new("Sheet1", 6, 6, 0);
    sh.data[0][0] = "visible".into();
    sh.hidden_rows_manual.insert(2);
    sh.hidden_cols.insert(3);
    save_sheets_to_xlsx(path.to_str().unwrap(), &[sh]).unwrap();

    let rewritten = calc_rewrite(&path);
    let names = vec!["Sheet1".to_string()];
    let props =
        tables_core::io::read_sheet_props_from_xlsx(rewritten.to_str().unwrap(), &names);
    let props = &props["Sheet1"];
    assert!(props.hidden_rows.contains(&2), "hidden row lost through Calc: {props:?}");
    assert!(props.hidden_cols.contains(&3), "hidden column lost through Calc: {props:?}");
}

/// A print area must survive a Calc rewrite as the `_xlnm.Print_Area`
/// built-in defined name, read back through the real multi-sheet loader.
#[test]
fn print_area_survives_calc_rewrite() {
    if !require_or_skip() { return; }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pa.xlsx");
    let mut sh = SheetModel::new("Sheet1", 6, 6, 0);
    sh.data[0][0] = "x".into();
    sh.print_area = Some((0, 0, 2, 2));
    save_sheets_to_xlsx(path.to_str().unwrap(), &[sh]).unwrap();

    let rewritten = calc_rewrite(&path);
    let (_e, sheets) =
        tables_core::io::load_xlsx_workbook(rewritten.to_str().unwrap()).expect("open");
    assert_eq!(
        sheets[0].print_area,
        Some((0, 0, 2, 2)),
        "print area lost or changed through Calc: {:?}",
        sheets[0].print_area
    );
}

/// Page setup (paper size, orientation) must survive a Calc rewrite.
#[test]
fn page_setup_survives_calc_rewrite() {
    if !require_or_skip() { return; }
    use suite_common_core::print::{Orientation, PageSize};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("setup.xlsx");
    let mut sh = SheetModel::new("Sheet1", 4, 4, 0);
    sh.data[0][0] = "x".into();
    sh.page_setup.size = PageSize::Legal;
    sh.page_setup.orientation = Orientation::Landscape;
    save_sheets_to_xlsx(path.to_str().unwrap(), &[sh]).unwrap();

    let rewritten = calc_rewrite(&path);
    let names = vec!["Sheet1".to_string()];
    let props =
        tables_core::io::read_sheet_props_from_xlsx(rewritten.to_str().unwrap(), &names);
    let setup = props["Sheet1"].page_setup.as_ref().expect("page setup lost through Calc");
    assert_eq!(setup.size, PageSize::Legal, "paper size changed: {setup:?}");
    assert_eq!(setup.orientation, Orientation::Landscape, "orientation changed: {setup:?}");
}

/// Sheet layout across a format boundary, which is where the ods reader's
/// gap was hiding.
///
/// `column_widths_survive_calc_rewrite` and the merge and frozen-pane
/// tests beside it all rewrite xlsx as xlsx, so they only ever asked our
/// xlsx reader to read our xlsx writer. Crossing to ods asks a different
/// reader entirely — and that one had never learned what #716 taught the
/// xlsx one, so a spreadsheet opened as .ods came back with its column
/// widths, row heights and merges replaced by defaults.
///
/// Calc writes the layout into the ods it produces (`style:column-width`,
/// `style:row-height`, and the span attributes), so this is a claim about
/// our reader, not about Calc's converter.
#[test]
fn sheet_layout_survives_a_conversion_to_ods() {
    if !require_or_skip() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("layout.xlsx");
    let mut sheet = SheetModel::new("W", 6, 6, 0);
    sheet.data[0][0] = "wide".into();
    sheet.set_row_height(0, 40.0);
    sheet.merges = vec![(2, 2, 3, 4)];
    save_sheets_to_xlsx(path.to_str().unwrap(), &[sheet]).unwrap();

    let as_ods = convert(&path, "ods").expect("Calc could not convert our xlsx to ods");
    let (_engine, sheets) = load_workbook(as_ods.to_str().unwrap()).expect("read back the ods");
    let s = &sheets[0];

    // Calc restates the height in inches; this is about the layout
    // surviving, not about the last hundredth of a pixel.
    let h = s.row_heights.first().copied().unwrap_or(0.0);
    assert!(
        (h - 40.0).abs() < 1.0,
        "row height came back as {h}, not the 40px it was set to"
    );
    assert_eq!(
        s.merges,
        vec![(2, 2, 3, 4)],
        "the merged range did not survive the conversion to ods"
    );
}

/// Cell styles and borders across the same boundary. The ods reader read
/// layout but no style at all, so a sheet opened as .ods lost every bold
/// header, fill, border and alignment its xlsx had.
#[test]
fn cell_styles_survive_a_conversion_to_ods() {
    if !require_or_skip() {
        return;
    }
    use tables_core::sheet::{BorderStyle, CellBorder};
    use tables_core::style::{CellStyle, HAlign, Rgb};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("styled.xlsx");
    let mut sheet = SheetModel::new("S", 4, 4, 0);
    sheet.data[0][0] = "head".into();
    sheet.styles[0][0] = CellStyle {
        bold: true,
        italic: true,
        color: Some(Rgb(0xC0, 0, 0)),
        fill: Some(Rgb(0xFF, 0xC7, 0xCE)),
        h_align: HAlign::Center,
        wrap: true,
        ..CellStyle::default()
    };
    sheet.data[1][1] = "boxed".into();
    sheet.borders[1][1] = CellBorder::outline(BorderStyle::Thick, (0.0, 0.0, 0.0));
    save_sheets_to_xlsx(path.to_str().unwrap(), &[sheet]).unwrap();

    let as_ods = convert(&path, "ods").expect("Calc could not convert our xlsx to ods");
    let (_engine, sheets) = load_workbook(as_ods.to_str().unwrap()).expect("read back the ods");
    let s = &sheets[0];
    let head = &s.styles[0][0];
    assert!(head.bold && head.italic, "{head:?}");
    assert_eq!(head.color, Some(Rgb(0xC0, 0, 0)));
    assert_eq!(head.fill, Some(Rgb(0xFF, 0xC7, 0xCE)));
    assert_eq!(head.h_align, HAlign::Center);
    assert!(head.wrap);
    assert_eq!(s.borders[1][1].top, BorderStyle::Thick, "{:?}", s.borders[1][1]);
    assert_eq!(s.borders[1][1].left, BorderStyle::Thick);
    assert!(s.styles[2][2].is_default() && s.borders[2][2].is_none());
}

/// Number formats and dates across the same boundary. The ods reader kept
/// every value raw (0.153 for 15.3%), and dropped date cells entirely:
/// calamine reports them as ISO text, which the loader turned into "".
#[test]
fn number_formats_and_dates_survive_a_conversion_to_ods() {
    if !require_or_skip() {
        return;
    }
    use suite_common_core::format::{NumberFormat, NumberFormatKind};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("formats.xlsx");
    let mut sheet = SheetModel::new("S", 4, 2, 0);
    let cells = [
        ("0.153", NumberFormatKind::Percent(1)),
        ("1234.5", NumberFormatKind::Currency("$".into(), 2)),
        ("45000", NumberFormatKind::Date("%Y-%m-%d".into())),
        ("1234567.891", NumberFormatKind::Number(2)),
    ];
    for (r, (v, kind)) in cells.iter().enumerate() {
        sheet.data[r][0] = (*v).into();
        sheet.formats[r][0] = NumberFormat::new(kind.clone());
    }
    save_sheets_to_xlsx(path.to_str().unwrap(), &[sheet]).unwrap();

    let as_ods = convert(&path, "ods").expect("Calc could not convert our xlsx to ods");
    let (_engine, sheets) = load_workbook(as_ods.to_str().unwrap()).expect("read back the ods");
    let s = &sheets[0];
    let shown: Vec<String> = (0..4).map(|r| s.formats[r][0].format(s.cell(r, 0))).collect();
    assert_eq!(shown, ["15.3%", "$1,234.50", "2023-03-15", "1,234,567.89"], "kinds {:?}", (0..4).map(|r| &s.formats[r][0].kind).collect::<Vec<_>>());
}

/// Convert `input` with Calc to `ext` in its folder and return the new path.
fn calc_convert(input: &std::path::Path, ext: &str) -> std::path::PathBuf {
    let dir = input.parent().unwrap();
    let out = Command::new("soffice")
        .arg("--headless")
        .arg(format!("-env:UserInstallation=file://{}", dir.join("lo-profile").display()))
        .args(["--convert-to", ext, "--outdir"])
        .arg(dir)
        .arg(input)
        .output()
        .expect("soffice");
    assert!(out.status.success(), "soffice failed: {}", String::from_utf8_lossy(&out.stderr));
    input.with_extension(ext)
}

/// Our notes are Calc's comments: Calc reads the ones we write to xlsx,
/// and writes them to ods and back to xlsx in a form we read.
#[test]
fn notes_survive_calc_both_ways() {
    if !require_or_skip() { return; }
    let dir = tempfile::tempdir().unwrap();
    let ours = dir.path().join("notes.xlsx");
    let mut sheet = SheetModel::new("Sheet1", 4, 4, 0);
    sheet.data[1][1] = "42".into();
    sheet.notes[1][1] = Some("Check with Ann".into());
    sheet.notes[3][0] = Some("Two\nlines".into());
    save_sheets_to_xlsx(ours.to_str().unwrap(), &[sheet]).unwrap();

    let ods = calc_convert(&ours, "ods");
    let (_, from_ods) = load_workbook(ods.to_str().unwrap()).expect("we read Calc's ods");
    assert_eq!(from_ods[0].notes[1][1].as_deref(), Some("Check with Ann"), "the note after Calc's ods");
    assert_eq!(from_ods[0].notes[3][0].as_deref(), Some("Two\nlines"));

    let calc_dir = dir.path().join("calc");
    std::fs::create_dir_all(&calc_dir).unwrap();
    let copy = calc_dir.join("notes.ods");
    std::fs::copy(&ods, &copy).unwrap();
    let back = calc_convert(&copy, "xlsx");
    let (_, from_xlsx) = load_workbook(back.to_str().unwrap()).expect("we read Calc's xlsx");
    assert_eq!(from_xlsx[0].notes[1][1].as_deref(), Some("Check with Ann"), "the note after Calc's xlsx");
    assert_eq!(from_xlsx[0].notes[3][0].as_deref(), Some("Two\nlines"));
}

/// A list validation we write is one Calc keeps: through Calc's ods and
/// Calc's xlsx it reads back with the same items, on the same cells.
#[test]
fn list_validation_survives_calc_both_ways() {
    use tables_core::sheet::ValidationRule;
    if !require_or_skip() { return; }
    let dir = tempfile::tempdir().unwrap();
    let ours = dir.path().join("lists.xlsx");
    let mut sheet = SheetModel::new("Sheet1", 5, 3, 0);
    let colours = ValidationRule::List(vec![String::from("Red"), String::from("Green"), String::from("Blue")].into());
    #[allow(clippy::needless_range_loop)]
    for r in 1..4 {
        sheet.validations[r][1] = Some(colours.clone());
    }
    sheet.validations[0][2] = Some(ValidationRule::WholeNumber { min: Some(1), max: Some(10) });
    save_sheets_to_xlsx(ours.to_str().unwrap(), &[sheet]).unwrap();

    let ods = calc_convert(&ours, "ods");
    let (_, from_ods) = load_workbook(ods.to_str().unwrap()).expect("we read Calc's ods");
    #[allow(clippy::needless_range_loop)]
    for r in 1..4 {
        assert_eq!(from_ods[0].validations[r][1].as_ref(), Some(&colours), "B{} after Calc's ods", r + 1);
    }
    assert_eq!(from_ods[0].validations[0][1], None);
    assert_eq!(from_ods[0].validations[0][2], Some(ValidationRule::WholeNumber { min: Some(1), max: Some(10) }));

    let calc_dir = dir.path().join("calc");
    std::fs::create_dir_all(&calc_dir).unwrap();
    let copy = calc_dir.join("lists.ods");
    std::fs::copy(&ods, &copy).unwrap();
    let back = calc_convert(&copy, "xlsx");
    let (_, from_xlsx) = load_workbook(back.to_str().unwrap()).expect("we read Calc's xlsx");
    #[allow(clippy::needless_range_loop)]
    for r in 1..4 {
        assert_eq!(from_xlsx[0].validations[r][1].as_ref(), Some(&colours), "B{} after Calc's xlsx", r + 1);
    }
    assert_eq!(from_xlsx[0].validations[0][2], Some(ValidationRule::WholeNumber { min: Some(1), max: Some(10) }));
}

/// Custom format codes draw as Calc draws them. Each row is a value with a
/// code; Calc's CSV export writes what it shows, which must be what the
/// cell shows here. Also proves the codes are written so Calc reads them.
#[test]
fn custom_format_codes_draw_as_calc_draws_them() {
    use suite_common_core::format::{NumberFormat, NumberFormatKind};
    if !require_or_skip() { return; }
    let cases: &[(&str, &str)] = &[
        ("0.00", "1234.567"),
        ("#,##0", "1234567.8"),
        ("000", "7"),
        ("0.0 \"kg\"", "3"),
        ("#,##0.00;(#,##0.00)", "-1500"),
        ("#,##0.00;(#,##0.00);\"zero\"", "0"),
        ("0%", "0.256"),
        ("0.00E+00", "12345"),
        ("#,##0,\"K\"", "25000"),
        ("# ?/?", "1.5"),
        ("yyyy-mm-dd", "45306"),
        ("d mmmm yyyy", "45306"),
        ("ddd", "45306"),
        ("h:mm AM/PM", "45306.75"),
        ("[h]:mm", "1.5"),
        ("\"Total: \"0", "12"),
    ];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("codes.xlsx");
    let mut e = TablesEngine::new(cases.len(), 1).unwrap();
    let mut sheet = SheetModel::new("S", cases.len(), 1, 0);
    for (r, (code, value)) in cases.iter().enumerate() {
        e.set_cell_text(r, 0, value).unwrap();
        sheet.data[r][0] = value.to_string();
        sheet.formats[r][0] = NumberFormat::new(NumberFormatKind::Custom(code.to_string()));
    }
    e.evaluate();
    tables_core::io::save_sheets_to_xlsx_with_engine(path.to_str().unwrap(), &[sheet.clone()], Some(&e)).unwrap();
    // CSV "as shown": token 9 of the filter options.
    let out = Command::new("soffice")
        .arg("--headless")
        .arg(format!("-env:UserInstallation=file://{}", dir.path().join("lo-profile").display()))
        .args(["--convert-to", "csv:Text - txt - csv (StarCalc):44,34,76,1,,1033,false,true,true", "--outdir"])
        .arg(dir.path())
        .arg(&path)
        .output()
        .expect("soffice");
    assert!(out.status.success(), "soffice failed: {}", String::from_utf8_lossy(&out.stderr));
    let csv = std::fs::read_to_string(path.with_extension("csv")).unwrap();
    let calc: Vec<String> = csv.lines().map(|l| l.trim_matches('"').replace("\"\"", "\"")).collect();
    let mut wrong = Vec::new();
    for (r, (code, value)) in cases.iter().enumerate() {
        let ours = sheet.formats[r][0].format(value);
        if calc.get(r).map(String::as_str) != Some(ours.as_str()) {
            wrong.push(format!("{code} on {value}: Calc {:?}, us {ours:?}", calc.get(r)));
        }
    }
    assert!(wrong.is_empty(), "drawn differently from Calc:\n{}", wrong.join("\n"));
}

/// A formula on one sheet that reads another, named with a space so it
/// needs quoting ('My rates'!A1): Calc keeps it a live cross-sheet formula
/// through its xlsx and its ods, and in what we read back it still is one
/// (the value follows the other sheet's cell) on the right sheet.
#[test]
fn a_cross_sheet_formula_survives_calc_both_ways() {
    if !require_or_skip() { return; }
    let dir = tempfile::tempdir().unwrap();
    let ours = dir.path().join("cross.xlsx");
    let mut e = TablesEngine::new(3, 3).unwrap();
    e.add_sheet("My rates").unwrap();
    e.set_active_sheet(1).unwrap();
    e.set_cell_text(0, 0, "3").unwrap();
    e.set_active_sheet(0).unwrap();
    e.set_cell_text(0, 0, "='My rates'!A1*2").unwrap();
    assert_eq!(e.cell(0, 0), "6", "we evaluate the quoted reference ourselves");
    let mut sheets = Vec::new();
    for (i, name) in ["Sheet1", "My rates"].into_iter().enumerate() {
        e.set_active_sheet(i).unwrap();
        let mut s = SheetModel::new(name, 3, 3, i as u32);
        s.sync_from_engine(&e);
        sheets.push(s);
    }
    e.set_active_sheet(0).unwrap();
    tables_core::io::save_sheets_to_xlsx_with_engine(ours.to_str().unwrap(), &sheets, Some(&e)).unwrap();

    let check = |path: &std::path::Path, what: &str| {
        let (mut loaded, read) = load_workbook(path.to_str().unwrap()).unwrap_or_else(|e| panic!("we read {what}: {e}"));
        assert_eq!(read.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Sheet1", "My rates"], "{what}");
        loaded.set_active_sheet(0).unwrap();
        assert_eq!(loaded.cell(0, 0), "6", "the value after {what}");
        let formula = loaded.formula(0, 0).unwrap_or_default();
        assert!(formula.contains("My rates") && formula.contains("A1"), "still a reference to the other sheet after {what}: {formula:?}");
        loaded.set_active_sheet(1).unwrap();
        loaded.set_cell_text(0, 0, "10").unwrap();
        loaded.set_active_sheet(0).unwrap();
        assert_eq!(loaded.cell(0, 0), "20", "the formula is live after {what}");
    };

    let ods = calc_convert(&ours, "ods");
    check(&ods, "Calc's ods");
    let calc_dir = dir.path().join("calc");
    std::fs::create_dir_all(&calc_dir).unwrap();
    let copy = calc_dir.join("cross.ods");
    std::fs::copy(&ods, &copy).unwrap();
    check(&calc_convert(&copy, "xlsx"), "Calc's xlsx");
}

/// Cell styles in the xlsx Calc writes (docs/INTEROP-EVIDENCE.md, #1276).
///
/// `cell_styles_survive_a_conversion_to_ods` proves the ods reader on
/// Calc's styles. This reads Calc's own xlsx, written from Calc's ods, so
/// neither the styles part nor the cell `s` indexes come from our writer.
#[test]
fn cell_styles_survive_calc_into_its_xlsx() {
    use tables_core::sheet::{BorderStyle, CellBorder};
    use tables_core::style::{CellStyle, HAlign, Rgb};
    if !require_or_skip() { return; }
    let dir = tempfile::tempdir().unwrap();
    let ours = dir.path().join("styled.xlsx");
    let mut sheet = SheetModel::new("S", 4, 4, 0);
    sheet.data[0][0] = "head".into();
    sheet.styles[0][0] = CellStyle {
        bold: true,
        italic: true,
        color: Some(Rgb(0xC0, 0, 0)),
        fill: Some(Rgb(0xFF, 0xC7, 0xCE)),
        h_align: HAlign::Center,
        ..CellStyle::default()
    };
    sheet.data[1][1] = "boxed".into();
    sheet.borders[1][1] = CellBorder::outline(BorderStyle::Thick, (0.0, 0.0, 0.0));
    save_sheets_to_xlsx(ours.to_str().unwrap(), &[sheet]).unwrap();

    let ods = calc_convert(&ours, "ods");
    let calc_dir = dir.path().join("calc");
    std::fs::create_dir_all(&calc_dir).unwrap();
    let copy = calc_dir.join("styled.ods");
    std::fs::copy(&ods, &copy).unwrap();
    let back = calc_convert(&copy, "xlsx");
    let (_, read) = load_workbook(back.to_str().unwrap()).expect("we read Calc's xlsx");
    let s = &read[0];
    let head = &s.styles[0][0];
    assert!(head.bold && head.italic, "{head:?}");
    // Not the font colour: LibreOffice 24.2 writes it to this xlsx as
    // `<color theme="1"/>` once the workbook carries the Office theme (its
    // ods still says #c00000), and Calc reads its own file back black. That
    // loss is Calc's export; the same colour in an xlsx Calc writes from a
    // workbook without the theme reads back red.
    assert_eq!(head.fill, Some(Rgb(0xFF, 0xC7, 0xCE)));
    assert_eq!(head.h_align, HAlign::Center);
    assert_eq!(s.borders[1][1].top, BorderStyle::Thick, "{:?}", s.borders[1][1]);
    assert!(s.styles[2][2].is_default() && s.borders[2][2].is_none());
}

// ── Worksheet-scoped rules and persistent filters (TBL-003) ──────────

/// A ranged value filter and a later sheet's rule must survive a Calc
/// rewrite — the autoFilter still in the XML for every reader, and the
/// range, derived hides and rule intact when read back by our importer.
#[test]
fn filter_and_later_rule_survive_calc_rewrite() {
    if !require_or_skip() { return; }
    use tables_core::sheet::{CondOp, CondRule, FilterColumn, FilterDef};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("filter.xlsx");
    let mut first = SheetModel::new("Sheet1", 8, 4, 0);
    for (r, v) in ["Region", "North", "South", "North"].iter().enumerate() {
        first.data[r][0] = v.to_string();
    }
    first.filter = Some(FilterDef {
        range: Some((0, 0, 3, 0)),
        columns: vec![FilterColumn { col: 0, hidden: ["South".to_string()].into_iter().collect() }],
    });
    first.recompute_filter();
    let mut later = SheetModel::new("Later", 8, 4, 1);
    later.data[0][1] = "5".into();
    later.cond_rules.push(CondRule {
        range: (0, 1, 2, 1), op: CondOp::Greater, value: 1.0, value2: 1.0,
        fill: "C6EFCE".into(), priority: 1,
    });
    tables_core::io::save_sheets_to_xlsx(path.to_str().unwrap(), &[first, later]).unwrap();

    let rewritten = calc_rewrite(&path);
    let xml = xlsx_member(&rewritten, "xl/worksheets/sheet1.xml");
    assert!(xml.contains("autoFilter"), "Calc dropped the autoFilter: {xml}");
    let (_e, sheets) = load_workbook(rewritten.to_str().unwrap()).expect("open");
    let def = sheets[0].filter.as_ref().expect("the filter survives Calc");
    assert_eq!(def.range, Some((0, 0, 3, 0)), "the range survives Calc: {def:?}");
    assert!(sheets[0].hidden_rows.contains(&2), "South stays hidden: {:?}", sheets[0].hidden_rows);
    assert!(!sheets[0].hidden_rows.contains(&0), "the header stays out");
    let rule = sheets[1].cond_rules.iter().find(|r| r.op == CondOp::Greater).expect("the later rule survives Calc");
    assert_eq!(rule.range, (0, 1, 2, 1), "the later rule's range survives Calc: {rule:?}");
}

/// CALC REWRITE. LibreOffice 24.2 (the CI runner's) does not know these
/// functions: Calc keeps each formula's text and caches #NAME? for it. A
/// file Calc has rewritten therefore opens here with its formulas intact,
/// and the spills recompute here. Calc gained them in 24.8; on a Calc that
/// has them this test fails, on purpose, so the support inventory is
/// updated rather than left stale.
#[test]
fn a_calc_24_2_rewrite_keeps_the_formulas_and_loses_the_cached_values() {
    if !require_or_skip() {
        return;
    }
    let version = Command::new("soffice").arg("--version").output().expect("soffice --version");
    let version = String::from_utf8_lossy(&version.stdout).to_string();
    let words: Vec<u32> = version.split_whitespace().nth(1).unwrap_or("").split('.').filter_map(|n| n.parse().ok()).collect();
    assert!(
        words.len() >= 2 && (words[0], words[1]) < (24, 8),
        "{version:?}: this Calc may evaluate dynamic arrays; extend this test to check the spills and update docs/TABLES-DYNAMIC-ARRAYS.md"
    );

    let (c, placed) = support::workbook_with_every_case();
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("spills.xlsx");
    support::save(&c, &source);
    let out = dir.path().join("rewritten");
    std::fs::create_dir(&out).unwrap();
    let status = Command::new("soffice")
        .arg("--headless")
        .arg(format!("-env:UserInstallation=file://{}", dir.path().join("profile").display()))
        .args(["--convert-to", "xlsx:Calc MS Excel 2007 XML", "--outdir"])
        .arg(&out)
        .arg(&source)
        .status()
        .unwrap();
    assert!(status.success(), "soffice failed to rewrite the workbook");
    let rewritten = out.join("spills.xlsx");

    let xml = support::sheet_xml(&rewritten);
    for (col, case) in &placed {
        let anchor = format!("{}1", tables_core::sheet::col_label(*col));
        let start = xml.find(&format!("<c r=\"{anchor}\"")).unwrap_or_else(|| panic!("{anchor} is not in the rewritten file"));
        let cell = &xml[start..xml[start..].find("</c>").map(|e| start + e).unwrap()];
        assert!(cell.to_lowercase().contains(&format!("{}(", case.function.to_lowercase())), "{}: Calc dropped the formula: {cell}", case.formula);
        if support::CLASSIC.contains(&case.function) {
            // Known to Calc, which evaluates it over the anchor alone.
            assert!(!cell.contains("#NAME?"), "{}: Calc 24.2 should know it: {cell}", case.formula);
            assert!(cell.contains("<v>1</v>") || cell.contains("<v>11</v>"), "{}: Calc's value is the first element: {cell}", case.formula);
        } else {
            assert!(cell.contains("#NAME?"), "{}: Calc 24.2 cached a value for it: {cell}", case.formula);
        }
    }

    let (reopened, _) = tables_core::io::load_xlsx_workbook(rewritten.to_str().unwrap()).unwrap();
    for (col, case) in &placed {
        assert_eq!(support::spilled(&reopened, case, 0, *col), support::expected(case), "{} after a Calc rewrite", case.formula);
    }
}
