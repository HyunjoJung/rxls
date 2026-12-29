//! Integration tests for [`rxls::OpenOptions`] across XLS, XLSX, XLSB, and ODS.

use rxls::{OpenOptions, Workbook};

#[test]
fn open_options_defaults_and_builders() {
    let defaults = OpenOptions::new();
    assert_eq!(defaults, OpenOptions::default());
    assert_eq!(defaults.codepage_override(), None);
    assert_eq!(defaults.retained_bytes_limit(), 256 << 20);
    assert_eq!(defaults.inflated_bytes_limit(), 512 << 20);
    assert_eq!(defaults.style_bytes_limit(), 64 << 20);
    assert_eq!(defaults.image_bytes_limit(), 256 << 20);
    assert_eq!(defaults.sheet_limit(), 4_096);
    assert_eq!(defaults.selected_sheet_names(), None);

    let custom = OpenOptions::new()
        .codepage(949)
        .max_retained_bytes(1 << 20)
        .max_inflated_bytes(4 << 20)
        .max_style_bytes(64 * 1024)
        .max_image_bytes(128 * 1024)
        .max_sheets(8)
        .sheet_names(["Summary", "Data"]);
    assert_eq!(custom.codepage_override(), Some(949));
    assert_eq!(custom.retained_bytes_limit(), 1 << 20);
    assert_eq!(custom.inflated_bytes_limit(), 4 << 20);
    assert_eq!(custom.style_bytes_limit(), 64 * 1024);
    assert_eq!(custom.image_bytes_limit(), 128 * 1024);
    assert_eq!(custom.sheet_limit(), 8);
    assert_eq!(
        custom.selected_sheet_names(),
        Some(&["Summary".to_string(), "Data".to_string()][..])
    );
}

#[test]
fn xls_open_options_codepage_sheets_budget_and_filter() {
    let cp949 = std::fs::read("tests/fixtures/xls/korean-cp949-biff5.xls").unwrap();
    let expected = Workbook::open_with_codepage(&cp949, Some(949)).unwrap();
    let via_opts = OpenOptions::new().codepage(949).open(&cp949).unwrap();
    assert_eq!(via_opts.text(), expected.text());

    let basic = std::fs::read("tests/fixtures/xls/reader-basic.xls").unwrap();
    let full = Workbook::open(&basic).unwrap();
    assert!(full.sheets.len() >= 2, "fixture should have >= 2 sheets");

    // Tight sheet limit rejects the workbook even when filtering to 1 sheet.
    let second_name = full.sheets[1].name.clone();
    let err = OpenOptions::new()
        .max_sheets(1)
        .sheet_names([second_name.as_str()])
        .open(&basic)
        .expect_err("max_sheets(1) should reject multi-sheet XLS");
    assert!(err.to_string().contains("too many sheets"), "got: {err}");

    // Selective sheet filter keeps only the chosen sheet and preserves its data.
    let filtered = OpenOptions::new()
        .sheet_names([second_name.as_str()])
        .open(&basic)
        .unwrap();
    assert_eq!(filtered.sheets.len(), 1);
    assert_eq!(filtered.sheets[0].name, second_name);
    assert_eq!(
        filtered.sheets[0].cells().count(),
        full.sheets[1].cells().count()
    );
    assert_eq!(filtered.metadata().active_sheet, Some(0));

    // Tight retained-bytes budget truncates cells cleanly.
    let tight = OpenOptions::new()
        .max_retained_bytes(64)
        .open(&basic)
        .unwrap();
    assert!(tight.text_truncated);
    assert!(
        tight
            .sheets
            .iter()
            .map(|s| s.cells().count())
            .sum::<usize>()
            < full.sheets.iter().map(|s| s.cells().count()).sum::<usize>()
    );
}

#[cfg(feature = "xlsx")]
#[test]
fn xlsx_open_options_limits_and_sheet_filter() {
    let mut wb = Workbook::new();
    for s in 0..3 {
        let sheet = wb.add_sheet(format!("Sheet{}", s + 1));
        for r in 0..20u32 {
            sheet.write_string(r, 0, format!("sheet-{s}-row-{r}-payload"));
            sheet.write_number(r, 1, f64::from(r));
        }
    }
    let bytes = wb.to_xlsx();
    let full = Workbook::open(&bytes).unwrap();
    assert_eq!(full.sheets.len(), 3);

    // max_sheets rejects > 2 sheets.
    let err = OpenOptions::new()
        .max_sheets(2)
        .open(&bytes)
        .expect_err("max_sheets(2) should reject 3-sheet XLSX");
    assert!(err.to_string().contains("too many sheets"), "got: {err}");

    // max_inflated_bytes rejects small budget.
    let err = OpenOptions::new()
        .max_inflated_bytes(512)
        .open(&bytes)
        .expect_err("max_inflated_bytes(512) should reject XLSX");
    assert!(
        err.to_string().contains("too large") || err.to_string().contains("workbook"),
        "got: {err}"
    );

    // max_retained_bytes truncates cleanly.
    let tight = OpenOptions::new()
        .max_retained_bytes(1024)
        .open(&bytes)
        .unwrap();
    assert!(tight.text_truncated);
    let tight_cells: usize = tight.sheets.iter().map(|s| s.cells().count()).sum();
    let full_cells: usize = full.sheets.iter().map(|s| s.cells().count()).sum();
    assert!(tight_cells < full_cells);

    // sheet_names selects only Sheet2.
    let filtered =
        Workbook::open_with_options(&bytes, &OpenOptions::new().sheet_names(["Sheet2"])).unwrap();
    assert_eq!(filtered.sheets.len(), 1);
    assert_eq!(filtered.sheets[0].name, "Sheet2");
    assert_eq!(filtered.sheets[0].cells().count(), 40);
    assert_eq!(filtered.sheets[0].cell(0, 0), full.sheets[1].cell(0, 0));
    assert_eq!(filtered.metadata().active_sheet, Some(0));
}

#[cfg(feature = "xlsx")]
#[test]
fn xlsx_open_options_sheet_filter_prunes_unselected_local_defined_names() {
    let mut wb = Workbook::new();
    wb.add_sheet("Alpha").write_number(0, 0, 10.0);
    wb.add_sheet("Beta").write_number(0, 0, 20.0);
    wb.define_name("GlobalRate", "Alpha!$A$1");
    wb.define_local_name("Alpha", "LocalRate", "Alpha!$A$1");
    wb.define_local_name("Beta", "LocalRate", "Beta!$A$1");
    let bytes = wb.to_xlsx_checked().unwrap();

    let filtered = OpenOptions::new()
        .sheet_names(["Beta"])
        .open(&bytes)
        .unwrap();
    assert_eq!(filtered.sheets.len(), 1);
    assert_eq!(filtered.sheets[0].name, "Beta");
    assert_eq!(filtered.local_defined_names().len(), 1);
    assert_eq!(filtered.local_defined_names()[0].sheet, "Beta");
    assert_eq!(filtered.local_defined_names()[0].name, "LocalRate");

    // Re-exporting via to_xlsx_checked() must succeed without UnknownDefinedNameSheet.
    let reexported = filtered.to_xlsx_checked().unwrap();
    let reopened = Workbook::open(&reexported).unwrap();
    assert_eq!(reopened.sheets.len(), 1);
    assert_eq!(reopened.local_defined_names().len(), 1);
    assert_eq!(reopened.local_defined_names()[0].sheet, "Beta");
}

#[cfg(feature = "xlsx")]
#[test]
fn xlsx_open_options_image_budget() {
    use rxls::{Image, ImageFmt};

    // Minimal valid 1x1 PNG.
    let png: Vec<u8> = vec![
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, b'I', b'D', b'A', b'T', 0x08, 0xD7, 0x63, 0xF8,
        0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00,
        0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
    ];
    let mut wb = Workbook::new();
    let sheet = wb.add_sheet("Img");
    sheet.add_image(Image {
        data: png,
        format: ImageFmt::Png,
        from: (0, 0),
        to: Some((2, 2)),
    });
    let bytes = wb.to_xlsx();

    let with_img = OpenOptions::new().open(&bytes).unwrap();
    assert_eq!(with_img.sheets[0].images().len(), 1);

    let no_img = OpenOptions::new().max_image_bytes(16).open(&bytes).unwrap();
    assert!(no_img.sheets[0].images().is_empty());
}

#[cfg(feature = "xlsb")]
#[test]
fn xlsb_open_options_limits_and_sheet_filter() {
    let bytes = std::fs::read("tests/fixtures/xlsb/reader-basic.xlsb").unwrap();
    let full = Workbook::open(&bytes).unwrap();
    assert!(!full.sheets.is_empty());

    // Tight sheet limit rejects.
    let err = OpenOptions::new()
        .max_sheets(0)
        .open(&bytes)
        .expect_err("max_sheets(0) should reject XLSB");
    assert!(err.to_string().contains("too many sheets"), "got: {err}");

    // Tight inflated limit rejects.
    let err = OpenOptions::new()
        .max_inflated_bytes(128)
        .open(&bytes)
        .expect_err("max_inflated_bytes(128) should reject XLSB");
    assert!(
        err.to_string().contains("too large") || err.to_string().contains("workbook"),
        "got: {err}"
    );

    // Tight retained-bytes budget truncates cleanly.
    let tight = OpenOptions::new()
        .max_retained_bytes(128)
        .open(&bytes)
        .unwrap();
    assert!(tight.text_truncated);

    // Selective sheet filter preserves chosen sheet.
    let target = full.sheets[0].name.clone();
    let filtered = OpenOptions::new()
        .sheet_names([target.as_str()])
        .open(&bytes)
        .unwrap();
    assert_eq!(filtered.sheets.len(), 1);
    assert_eq!(filtered.sheets[0].name, target);
    assert_eq!(
        filtered.sheets[0].cells().count(),
        full.sheets[0].cells().count()
    );
}

#[cfg(feature = "ods")]
#[test]
fn ods_open_options_limits_and_sheet_filter() {
    let bytes = std::fs::read("tests/fixtures/ods/repeated-hidden.ods").unwrap();
    let full = Workbook::open(&bytes).unwrap();
    assert!(!full.sheets.is_empty());

    // Tight sheet limit rejects.
    let err = OpenOptions::new()
        .max_sheets(0)
        .open(&bytes)
        .expect_err("max_sheets(0) should reject ODS");
    assert!(err.to_string().contains("too many sheets"), "got: {err}");

    // Tight inflated limit rejects.
    let err = OpenOptions::new()
        .max_inflated_bytes(128)
        .open(&bytes)
        .expect_err("max_inflated_bytes(128) should reject ODS");
    assert!(
        err.to_string().contains("too large") || err.to_string().contains("workbook"),
        "got: {err}"
    );

    // Tight retained-bytes budget truncates cleanly.
    let tight = OpenOptions::new()
        .max_retained_bytes(64)
        .open(&bytes)
        .unwrap();
    assert!(tight.text_truncated);

    // Selective sheet filter keeps only matching sheet, or empty when unmatched.
    let target = full.sheets[0].name.clone();
    let filtered = OpenOptions::new()
        .sheet_names([target.as_str()])
        .open(&bytes)
        .unwrap();
    assert_eq!(filtered.sheets.len(), 1);
    assert_eq!(filtered.sheets[0].name, target);

    let none_selected = OpenOptions::new()
        .sheet_names(["__NonExistent__"])
        .open(&bytes)
        .unwrap();
    assert!(none_selected.sheets.is_empty());
}
