//! Independent native Rust oracle used by the Node.js binding parity suite.
//!
//! Calls `rxls` directly (without Node.js or napi-rs) so the Node.js addon's
//! text, CSV, CSV-range, HTML, Markdown, diagnose JSON, authored `.xlsx`, and
//! package-preserving `.xlsx`/`.xlsm` edit outputs can be verified 1:1 against
//! native Rust.

use std::env;
use std::fs;
use std::path::PathBuf;

use rxls::{CsvOptions, Format, Spreadsheet, Workbook, WorkbookReport};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args();
    let _program = args.next();
    let mode = args
        .next()
        .ok_or("usage: native_parity <inspect|author|edit-cell|csv-sheet-options> ...")?;

    match mode.as_str() {
        "inspect" => {
            let output_dir = PathBuf::from(args.next().ok_or("missing output_dir")?);
            let format = args.next().ok_or("missing format")?;
            let input_path = PathBuf::from(args.next().ok_or("missing input_path")?);
            let bytes = fs::read(&input_path)?;
            let wb = Workbook::open(&bytes)?;
            let text = rxls::extract_text(&bytes)?;
            let sheet = wb
                .sheets
                .first()
                .filter(|s| s.is_worksheet)
                .ok_or("fixture has no worksheet 0")?;
            let csv = rxls::export_csv(sheet, CsvOptions::default())?;
            let html = rxls::export_html(sheet, rxls::DEFAULT_EXPORT_MAX_BYTES)?;
            let markdown = rxls::export_markdown(sheet, rxls::DEFAULT_EXPORT_MAX_BYTES)?;
            let report = WorkbookReport::from_workbook_with_package(&format, &wb, &bytes);

            fs::create_dir_all(&output_dir)?;
            fs::write(output_dir.join("text.txt"), text)?;
            fs::write(output_dir.join("sheet0.csv"), csv)?;
            fs::write(output_dir.join("sheet0.html"), html)?;
            fs::write(output_dir.join("sheet0.md"), markdown)?;
            fs::write(output_dir.join("report.json"), report.to_json())?;
            Ok(())
        }
        "author" => {
            let output_path = PathBuf::from(args.next().ok_or("missing output_path")?);
            let mut wb = Workbook::new();
            wb.properties = wb
                .properties
                .with_title("Parity Report")
                .with_creator("rxls-oracle");
            let header = Format::new().bold().num_fmt("@");
            let sheet = wb.add_sheet("Summary");
            sheet.write_with_format(0, 0, "Metric", &header);
            sheet.write_with_format(0, 1, "Value", &header);
            sheet.write(1, 0, "Revenue");
            sheet.write(1, 1, 1250.5);
            sheet.write_formula(2, 1, "B2*2", 2501.0);
            sheet.merge(3, 0, 3, 1);
            sheet.write(3, 0, "Merged Note");
            sheet.set_col_width(0, 18.0);
            sheet.set_row_height(0, 22.0);
            sheet.freeze_panes(1, 0);
            sheet.autofilter(0, 0, 2, 1);
            let bytes = wb.to_xlsx_checked()?;
            fs::write(output_path, bytes)?;
            Ok(())
        }
        "edit-cell" => {
            let input_path = PathBuf::from(args.next().ok_or("missing input_path")?);
            let sheet_name = args.next().ok_or("missing sheet_name")?;
            let row: u32 = args.next().ok_or("missing row")?.parse()?;
            let col: u16 = args.next().ok_or("missing col")?.parse()?;
            let new_value = args.next().ok_or("missing value")?;
            let output_path = PathBuf::from(args.next().ok_or("missing output_path")?);

            let bytes = fs::read(&input_path)?;
            let mut sp = Spreadsheet::open(&bytes)?;
            sp.set_cell_value(&sheet_name, row, col, rxls::Cell::Text(new_value))?;
            let saved = sp.save()?;
            fs::write(output_path, saved)?;
            Ok(())
        }
        "csv-sheet-options" => {
            let input_path = PathBuf::from(args.next().ok_or("missing input_path")?);
            let sheet_name = args.next().ok_or("missing sheet_name")?;
            let output_path = PathBuf::from(args.next().ok_or("missing output_path")?);
            let bytes = fs::read(&input_path)?;
            let wb = Workbook::open(&bytes)?;
            let sheet = wb.sheet_by_name(&sheet_name).ok_or("unknown sheet name")?;
            let csv = rxls::export_csv(
                sheet,
                CsvOptions {
                    delimiter: ';',
                    newline: rxls::CsvNewline::CrLf,
                    bom: true,
                    formula_policy: rxls::CsvFormulaPolicy::Escape,
                    ..CsvOptions::default()
                },
            )?;
            fs::write(output_path, csv)?;
            Ok(())
        }
        other => Err(format!("unknown mode {other:?}").into()),
    }
}
