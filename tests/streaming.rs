//! Integration and security tests for lazy loading and cell streaming
//! ([`rxls::WorkbookReader`], [`rxls::SheetCellsReader`]).

#![cfg(feature = "xlsx")]

use std::io::Write;

use rxls::{
    Cell, CellErrorType, Error, OpenOptions, SheetType, SheetVisible, StreamValue, Workbook,
    WorkbookReader,
};
use zip::write::SimpleFileOptions;

fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in entries {
        writer.start_file(*name, opts).unwrap();
        writer.write_all(data).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn minimal_xlsx(sheet_xml: &str) -> Vec<u8> {
    build_zip(&[
        (
            "xl/workbook.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#,
        ),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
    ])
}

#[test]
fn xlsx_streaming_matches_dom_across_cell_types_and_formats() {
    let mut wb = Workbook::new();
    {
        let s1 = wb.add_sheet("Data");
        s1.write_string(0, 0, "hello & <world>");
        s1.write_number(0, 1, 42.0);
        s1.write_number(0, 2, -123.456);
        s1.write_datetime(0, 3, 45_292.0);
        s1.write_boolean(0, 4, true);
        s1.write_boolean(0, 5, false);
        s1.write_error(0, 6, CellErrorType::Div0);
        s1.write_formula(0, 7, "SUM(B1:C1)", Cell::Number(-81.456));
        s1.write_string(1, 0, "second row");
    }
    {
        let s2 = wb.add_sheet("Second");
        for r in 0..50u32 {
            s2.write_number(r, 0, f64::from(r) * 1.5);
            s2.write_string(r, 1, format!("row-{r}"));
        }
    }
    let bytes = wb.to_xlsx();
    let dom = Workbook::open(&bytes).unwrap();
    let mut reader = WorkbookReader::from_bytes(&bytes).unwrap();

    assert_eq!(reader.date1904(), dom.date1904);
    assert_eq!(reader.sheet_names(), vec!["Data", "Second"]);
    assert_eq!(reader.sheet_metadata().len(), 2);
    assert_eq!(reader.sheet_metadata()[0].typ, SheetType::WorkSheet);
    assert_eq!(reader.sheet_metadata()[0].visible, SheetVisible::Visible);

    for (idx, dom_sheet) in dom.sheets.iter().enumerate() {
        let dom_cells: Vec<(u32, u16, Cell, String)> = dom_sheet
            .display_cells()
            .map(|dc| (dc.row, dc.col, dc.value.clone(), dc.formatted.to_owned()))
            .collect();
        let streamed: Vec<(u32, u16, Cell, String)> = reader
            .worksheet_cells_at(idx)
            .unwrap()
            .map(|res| {
                let cell = res.unwrap();
                let display = cell.format_display().into_owned();
                (cell.row(), cell.col(), cell.into_cell(), display)
            })
            .collect();
        assert_eq!(streamed, dom_cells, "mismatch on sheet {}", dom_sheet.name);
    }

    // Re-open by name and test early stop (first 5 cells only).
    let head: Vec<_> = reader
        .worksheet_cells("Second")
        .unwrap()
        .take(5)
        .map(|r| r.unwrap().into_cell())
        .collect();
    assert_eq!(head.len(), 5);
    assert_eq!(head[0], Cell::Number(0.0));
    assert_eq!(head[1], Cell::Text("row-0".to_string()));
}

#[test]
fn xlsx_streaming_shared_array_inline_and_iso_date_parity() {
    let sheet_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>Hello &amp; </t><rPh sb="0" eb="1"><t>RUBY</t></rPh><r><t>World</t></r></is></c>
      <c r="B1" t="d"><v>2024-03-15</v></c>
      <c r="C1"><f t="shared" ref="C1:C3" si="0">A1&amp;"!"</f><v>10</v></c>
      <c r="D1"><f t="array" ref="D1:D2">SUM(C1:C2)</f><v>30</v></c>
    </row>
    <row>
      <c><v>100</v></c>
      <c t="b"><v>1</v></c>
      <c r="C2"><f t="shared" si="0"/><v>20</v></c>
      <c r="D2"><v>30</v></c>
    </row>
    <row r="3">
      <c r="C3"><f t="shared" si="0"/><v>30</v></c>
      <c r="E3"><f>1+2</f></c>
    </row>
  </sheetData>
</worksheet>"#;
    let bytes = minimal_xlsx(sheet_xml);
    let dom = Workbook::open(&bytes).unwrap();
    let mut reader = WorkbookReader::from_bytes(&bytes).unwrap();

    let dom_cells: Vec<(u32, u16, Cell, String)> = dom.sheets[0]
        .display_cells()
        .map(|dc| (dc.row, dc.col, dc.value.clone(), dc.formatted.to_owned()))
        .collect();
    let streamed: Vec<(u32, u16, Cell, String)> = reader
        .worksheet_cells("Sheet1")
        .unwrap()
        .map(|res| {
            let cell = res.unwrap();
            let display = cell.format_display().into_owned();
            (cell.row(), cell.col(), cell.into_cell(), display)
        })
        .collect();
    assert_eq!(streamed, dom_cells);
}

#[test]
fn xlsx_streaming_fixture_parity() {
    let bytes = std::fs::read("tests/fixtures/xlsx/reader-structural.xlsx").unwrap();
    let dom = Workbook::open(&bytes).unwrap();
    let mut reader = WorkbookReader::from_bytes(&bytes).unwrap();
    assert_eq!(reader.sheet_names().len(), dom.sheets.len());
    for (idx, dom_sheet) in dom.sheets.iter().enumerate() {
        if !dom_sheet.is_worksheet {
            assert!(matches!(
                reader.worksheet_cells_at(idx),
                Err(Error::SheetOutOfRange)
            ));
            continue;
        }
        let dom_cells: Vec<(u32, u16, Cell, String)> = dom_sheet
            .display_cells()
            .map(|dc| (dc.row, dc.col, dc.value.clone(), dc.formatted.to_owned()))
            .collect();
        let streamed: Vec<(u32, u16, Cell, String)> = reader
            .worksheet_cells_at(idx)
            .unwrap()
            .map(|res| {
                let cell = res.unwrap();
                let display = cell.format_display().into_owned();
                (cell.row(), cell.col(), cell.into_cell(), display)
            })
            .collect();
        assert_eq!(streamed, dom_cells, "mismatch on {}", dom_sheet.name);
    }
}

#[cfg(feature = "xlsb")]
#[test]
fn xlsb_streaming_fixture_parity() {
    let bytes = std::fs::read("tests/fixtures/xlsb/reader-basic.xlsb").unwrap();
    let dom = Workbook::open(&bytes).unwrap();
    let mut reader = WorkbookReader::from_bytes(&bytes).unwrap();
    assert_eq!(reader.date1904(), dom.date1904);
    assert_eq!(reader.sheet_names().len(), dom.sheets.len());

    for (idx, dom_sheet) in dom.sheets.iter().enumerate() {
        if !dom_sheet.is_worksheet {
            assert!(matches!(
                reader.worksheet_cells_at(idx),
                Err(Error::SheetOutOfRange)
            ));
            continue;
        }
        let dom_cells: Vec<(u32, u16, Cell, String)> = dom_sheet
            .display_cells()
            .map(|dc| (dc.row, dc.col, dc.value.clone(), dc.formatted.to_owned()))
            .collect();
        let streamed: Vec<(u32, u16, Cell, String)> = reader
            .worksheet_cells_at(idx)
            .unwrap()
            .map(|res| {
                let cell = res.unwrap();
                let display = cell.format_display().into_owned();
                (cell.row(), cell.col(), cell.into_cell(), display)
            })
            .collect();
        assert_eq!(streamed, dom_cells, "XLSB mismatch on {}", dom_sheet.name);
    }
}

#[test]
fn xlsx_lazy_reader_does_not_open_untouched_sheets() {
    // Sheet2 has a huge entity bomb (> 1M `&amp;`), while Sheet1 is tiny and valid.
    // Opening the workbook and reading Sheet1 must succeed without touching Sheet2.
    let mut bomb = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>"#,
    );
    for _ in 0..1_050_000 {
        bomb.push_str("&amp;");
    }
    bomb.push_str("</t></is></c></row></sheetData></worksheet>");

    let bytes = build_zip(&[
        (
            "xl/workbook.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Good" sheetId="1" r:id="rId1"/>
    <sheet name="Bomb" sheetId="2" r:id="rId2"/>
  </sheets>
</workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/>
</Relationships>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1"><v>7</v></c></row></sheetData></worksheet>"#,
        ),
        ("xl/worksheets/sheet2.xml", bomb.as_bytes()),
    ]);

    let mut reader = WorkbookReader::from_bytes(&bytes).unwrap();
    assert_eq!(reader.sheet_names(), vec!["Good", "Bomb"]);

    // Reading "Good" succeeds cleanly.
    let good_cells: Vec<_> = reader
        .worksheet_cells("Good")
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(good_cells.len(), 1);
    assert_eq!(good_cells[0].value(), &StreamValue::Number(7.0));

    // Streaming "Bomb" triggers the per-worksheet entity-reference limit.
    let err = reader
        .worksheet_cells("Bomb")
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .expect_err("entity bomb sheet must fail while streaming");
    assert!(
        matches!(err, Error::Xml("xml has too many entity references")),
        "got: {err}"
    );
}

#[test]
fn streaming_enforces_max_sheets_duplicate_parts_and_inflated_budget() {
    // 1. Duplicate worksheet part reference is rejected at open time.
    let dup = build_zip(&[
        (
            "xl/workbook.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="S1" sheetId="1" r:id="rId1"/>
    <sheet name="S2" sheetId="2" r:id="rId2"/>
  </sheets>
</workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            br#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData/></worksheet>"#,
        ),
    ]);
    let err = WorkbookReader::from_bytes(&dup).expect_err("duplicate sheet part must be rejected");
    assert!(err.to_string().contains("duplicate"), "got: {err}");

    // 2. max_sheets enforced via OpenOptions.
    let mut wb = Workbook::new();
    wb.add_sheet("A").write_number(0, 0, 1.0);
    wb.add_sheet("B").write_number(0, 0, 2.0);
    let two_sheet = wb.to_xlsx();
    let err =
        WorkbookReader::from_bytes_with_options(&two_sheet, &OpenOptions::new().max_sheets(1))
            .expect_err("max_sheets(1) must reject 2-sheet workbook");
    assert!(err.to_string().contains("too many sheets"), "got: {err}");

    // 3. Cumulative inflated budget enforced across repeated worksheet reads:
    // opening succeeds when declared sizes fit the budget, and re-reading the
    // same sheet repeatedly eventually exhausts the cumulative inflate budget.
    let mut big = Workbook::new();
    let s = big.add_sheet("Big");
    for r in 0..400u32 {
        s.write_number(r, 0, f64::from(r));
        s.write_string(r, 1, format!("row-data-{r:06}-padding-text"));
    }
    let big_bytes = big.to_xlsx();
    // Choose a budget large enough to open & read once, but too small to read
    // the sheet 10 times cumulatively.
    let opts = OpenOptions::new().max_inflated_bytes(128 * 1024);
    let mut reader = WorkbookReader::from_bytes_with_options(&big_bytes, &opts).unwrap();
    let mut saw_budget_error = false;
    for _ in 0..20 {
        match reader.worksheet_cells("Big") {
            Ok(iter) => {
                for item in iter {
                    if let Err(err) = item {
                        assert!(
                            matches!(err, Error::Zip(_)),
                            "expected Error::Zip on inflate exhaustion, got: {err}"
                        );
                        saw_budget_error = true;
                        break;
                    }
                }
            }
            Err(err) => {
                assert!(
                    matches!(err, Error::Zip(_)),
                    "expected Error::Zip on inflate exhaustion, got: {err}"
                );
                saw_budget_error = true;
            }
        }
        if saw_budget_error {
            break;
        }
    }
    assert!(
        saw_budget_error,
        "cumulative inflate budget should eventually stop repeated streaming reads"
    );
}

#[test]
fn streaming_missing_sheet_and_non_zip_errors() {
    let mut wb = Workbook::new();
    wb.add_sheet("Only").write_number(0, 0, 1.0);
    let bytes = wb.to_xlsx();
    let mut reader = WorkbookReader::from_bytes(&bytes).unwrap();
    assert!(matches!(
        reader.worksheet_cells("Missing"),
        Err(Error::SheetOutOfRange)
    ));
    assert!(matches!(
        reader.worksheet_cells_at(99),
        Err(Error::SheetOutOfRange)
    ));

    // Legacy XLS is not a ZIP package.
    let xls = std::fs::read("tests/fixtures/xls/reader-basic.xls").unwrap();
    assert!(matches!(
        WorkbookReader::from_bytes(&xls),
        Err(Error::Zip(_))
    ));
}

#[test]
fn streaming_rejects_excessive_eocd_entries_and_formula_attr_entity_bombs() {
    // 1. Synthetic ZIP64 EOCD declaring 100,000 entries (exceeds MAX_ZIP_ENTRIES = 65,536)
    // must be rejected before ZipArchive parses the central directory.
    let mut z64_zip = vec![0u8; 56 + 20 + 22];
    z64_zip[0..4].copy_from_slice(&[0x50, 0x4B, 0x06, 0x06]);
    z64_zip[32..40].copy_from_slice(&100_000u64.to_le_bytes());
    z64_zip[56..60].copy_from_slice(&[0x50, 0x4B, 0x06, 0x07]);
    z64_zip[64..72].copy_from_slice(&0u64.to_le_bytes());
    z64_zip[76..80].copy_from_slice(&[0x50, 0x4B, 0x05, 0x06]);
    z64_zip[86..88].copy_from_slice(&0xFFFFu16.to_le_bytes());
    let err = WorkbookReader::from_bytes(&z64_zip)
        .expect_err("ZIP64 EOCD declaring >65,536 entries must be rejected");
    assert!(err.to_string().contains("too many entries"), "got: {err}");

    // 2. Entity references inside `<f>` attributes count against MAX_XML_GENERAL_REFS.
    let mut attr_bomb = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1"><f t="array" ref=""#,
    );
    for _ in 0..1_050_000 {
        attr_bomb.push_str("&amp;");
    }
    attr_bomb.push_str(r#"">1+1</f><v>2</v></c></row></sheetData></worksheet>"#);
    let bytes = minimal_xlsx(&attr_bomb);
    let mut reader = WorkbookReader::from_bytes(&bytes).unwrap();
    let err = reader
        .worksheet_cells("Sheet1")
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .expect_err("formula attribute entity bomb must fail");
    assert!(
        matches!(err, Error::Xml("xml has too many entity references")),
        "got: {err}"
    );
}

#[test]
fn streaming_eocd_ignores_forged_signature_in_zip_comment() {
    // Real EOCD declaring 100,000 entries (via ZIP64 EOCD) followed by a ZIP
    // archive comment that embeds a forged `PK\x05\x06` signature claiming 1
    // entry. The EOCD scanner must match `pos + 22 + comment_len == len` and
    // still find the real EOCD, rejecting > 65,536 entries.
    let mut forged_comment = vec![0u8; 22];
    forged_comment[0..4].copy_from_slice(&[0x50, 0x4B, 0x05, 0x06]);
    forged_comment[10..12].copy_from_slice(&1u16.to_le_bytes());
    // Set forged comment_len = 5 (does not reach EOF) so it fails the length check.
    forged_comment[20..22].copy_from_slice(&5u16.to_le_bytes());
    forged_comment.push(0xAA); // extra byte so forged pos + 22 + 5 != end

    let comment_len = forged_comment.len() as u16;
    let mut z64_zip = vec![0u8; 56 + 20 + 22];
    z64_zip[0..4].copy_from_slice(&[0x50, 0x4B, 0x06, 0x06]);
    z64_zip[32..40].copy_from_slice(&100_000u64.to_le_bytes());
    z64_zip[56..60].copy_from_slice(&[0x50, 0x4B, 0x06, 0x07]);
    z64_zip[64..72].copy_from_slice(&0u64.to_le_bytes());
    z64_zip[76..80].copy_from_slice(&[0x50, 0x4B, 0x05, 0x06]);
    z64_zip[86..88].copy_from_slice(&0xFFFFu16.to_le_bytes());
    z64_zip[96..98].copy_from_slice(&comment_len.to_le_bytes());
    z64_zip.extend_from_slice(&forged_comment);

    let err = WorkbookReader::from_bytes(&z64_zip)
        .expect_err("real EOCD with >65,536 entries must not be masked by comment");
    assert!(err.to_string().contains("too many entries"), "got: {err}");
}

#[test]
fn streaming_budget_queries_and_into_inner() {
    let mut wb = Workbook::new();
    let s = wb.add_sheet("Budget");
    for r in 0..50u32 {
        s.write_number(r, 0, f64::from(r));
        s.write_string(r, 1, format!("val-{r}"));
    }
    let bytes = wb.to_xlsx();
    let limit = 1 << 20;
    let mut reader = WorkbookReader::open_with_options(
        std::io::Cursor::new(bytes.clone()),
        &OpenOptions::new().max_inflated_bytes(limit),
    )
    .unwrap();

    let after_open_used = reader.inflated_bytes_used();
    let after_open_rem = reader.remaining_inflated_bytes();
    assert!(after_open_used > 0);
    assert_eq!(after_open_used + after_open_rem, limit);

    let count = reader.worksheet_cells("Budget").unwrap().count();
    assert_eq!(count, 100);

    let after_sheet_used = reader.inflated_bytes_used();
    let after_sheet_rem = reader.remaining_inflated_bytes();
    assert!(after_sheet_used > after_open_used);
    assert_eq!(after_sheet_used + after_sheet_rem, limit);

    let cursor = reader.into_inner();
    assert_eq!(cursor.into_inner(), bytes);
}

#[test]
fn streaming_types_are_send_and_formula_variant_is_non_exhaustive() {
    fn assert_send<T: Send>() {}

    assert_send::<WorkbookReader<std::io::Cursor<Vec<u8>>>>();
    assert_send::<WorkbookReader<std::io::Cursor<&'static [u8]>>>();
    assert_send::<rxls::SheetCellsReader<'static, std::io::Cursor<Vec<u8>>>>();
    assert_send::<rxls::SheetCellsReader<'static, std::io::Cursor<&'static [u8]>>>();

    let mut wb = Workbook::new();
    wb.add_sheet("Formula")
        .write_formula(0, 0, "1+2", Cell::Number(3.0));
    let bytes = wb.to_xlsx();
    let mut reader = WorkbookReader::from_bytes(&bytes).unwrap();
    let cell = reader
        .worksheet_cells("Formula")
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    assert!(matches!(
        cell.value(),
        StreamValue::Formula {
            formula,
            cached,
            ..
        } if formula == "1+2" && cached.as_f64() == Some(3.0)
    ));
}

#[cfg(feature = "xlsb")]
#[test]
fn xlsb_streaming_handles_eintr_on_every_read() {
    use std::io::{self, Cursor, Read, Seek, SeekFrom};

    /// Reader wrapper that alternates `ErrorKind::Interrupted` with 1-byte
    /// reads so every multi-byte BIFF12 varint exercises `EINTR` retry logic.
    struct InterruptingReader<R> {
        inner: R,
        interrupt_next: bool,
    }

    impl<R: Read> Read for InterruptingReader<R> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            if self.interrupt_next {
                self.interrupt_next = false;
                return Err(io::Error::from(io::ErrorKind::Interrupted));
            }
            self.interrupt_next = true;
            let cap = buf.len().min(1);
            self.inner.read(&mut buf[..cap])
        }
    }

    impl<R: Seek> Seek for InterruptingReader<R> {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            self.inner.seek(pos)
        }
    }

    let bytes = std::fs::read("tests/fixtures/xlsb/reader-basic.xlsb").unwrap();
    let dom = Workbook::open(&bytes).unwrap();
    let wrapped = InterruptingReader {
        inner: Cursor::new(bytes),
        interrupt_next: true,
    };
    let mut reader = WorkbookReader::open(wrapped).unwrap();

    for (idx, dom_sheet) in dom.sheets.iter().enumerate() {
        if !dom_sheet.is_worksheet {
            continue;
        }
        let dom_cells: Vec<(u32, u16, Cell, String)> = dom_sheet
            .display_cells()
            .map(|dc| (dc.row, dc.col, dc.value.clone(), dc.formatted.to_owned()))
            .collect();
        let streamed: Vec<(u32, u16, Cell, String)> = reader
            .worksheet_cells_at(idx)
            .unwrap()
            .map(|res| {
                let cell = res.unwrap();
                let display = cell.format_display().into_owned();
                (cell.row(), cell.col(), cell.into_cell(), display)
            })
            .collect();
        assert_eq!(
            streamed, dom_cells,
            "XLSB EINTR mismatch on {}",
            dom_sheet.name
        );
    }
}

#[test]
fn xlsx_streaming_custom_general_borrows_and_matches_dom_fast_paths() {
    use std::borrow::Cow;

    let big_shared = "x".repeat(4_096);
    let styles_xml = concat!(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
        r#"<numFmts count="3">"#,
        r#"<numFmt numFmtId="164" formatCode="GENERAL"/>"#,
        r#"<numFmt numFmtId="165" formatCode="0;0;0;&quot;[&quot;@&quot;]&quot;"/>"#,
        r#"<numFmt numFmtId="166" formatCode="dd\.mm\.yyyy"/>"#,
        r#"</numFmts>"#,
        r#"<fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts>"#,
        r#"<cellStyleXfs count="1"><xf numFmtId="165" fontId="0"/></cellStyleXfs>"#,
        r#"<cellXfs count="4">"#,
        r#"<xf numFmtId="164"/>"#,
        r#"<xf numFmtId="165"/>"#,
        r#"<xf numFmtId="166"/>"#,
        r#"<xf numFmtId="0"/>"#,
        r#"</cellXfs>"#,
        r#"<dxfs count="1"><dxf><numFmt numFmtId="164" formatCode="0;0;0;&quot;BAD&quot;@"/></dxf></dxfs>"#,
        r#"</styleSheet>"#,
    );
    let sst_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="2" uniqueCount="2"><si><t>{big_shared}</t></si><si><t>hello</t></si></sst>"#
    );
    let sheet_xml = concat!(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
        r#"<row r="1">"#,
        r#"<c r="A1" s="0" t="s"><v>0</v></c>"#,
        r#"<c r="B1" s="1" t="s"><v>1</v></c>"#,
        r#"<c r="C1" s="2"><v>45366</v></c>"#,
        r#"<c r="D1" s="0"><v>42</v></c>"#,
        r#"<c r="E1" s="3"><v>-0</v></c>"#,
        r#"</row>"#,
        r#"<row r="2">"#,
        r#"<c r="B2" s="3"/>"#,
        r#"<c s="3"><v>7</v></c>"#,
        r#"<c r="D2" s="3"><f t="shared" ref="D2:D4" si="0">$A2*D$1</f><v>10</v></c>"#,
        r#"</row>"#,
        r#"<row r="3">"#,
        r#"<c r="D3" s="3"><f t="shared" si="0"/><v>20</v></c>"#,
        r#"</row>"#,
        r#"<row r="4">"#,
        r#"<c r="D4" s="3"><f t="shared" si="0"/><v>30</v></c>"#,
        r#"</row>"#,
        r#"</sheetData></worksheet>"#,
    );
    let bytes = build_zip(&[
        (
            "[Content_Types].xml",
            br#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
        ),
        (
            "xl/workbook.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="S1" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#,
        ),
        ("xl/styles.xml", styles_xml.as_bytes()),
        ("xl/sharedStrings.xml", sst_xml.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
    ]);

    let dom = Workbook::open(&bytes).unwrap();
    let dom_cells: Vec<(u32, u16, Cell, String)> = dom.sheets[0]
        .display_cells()
        .map(|dc| (dc.row, dc.col, dc.value.clone(), dc.formatted.to_owned()))
        .collect();

    let mut reader = WorkbookReader::from_bytes(&bytes).unwrap();
    let mut streamed = Vec::new();
    for cell_res in reader.worksheet_cells_at(0).unwrap() {
        let cell = cell_res.unwrap();
        let disp = cell.format_display();
        match (cell.row(), cell.col()) {
            // Custom GENERAL on shared string must borrow without allocating.
            (0, 0) => assert!(matches!(disp, Cow::Borrowed(_))),
            // Custom 4th text section must render owned "[hello]".
            (0, 1) => assert_eq!(disp.as_ref(), "[hello]"),
            // Small General integer and -0 borrow statically.
            (0, 3) => assert!(matches!(disp, Cow::Borrowed("42"))),
            (0, 4) => assert!(matches!(disp, Cow::Borrowed("0"))),
            // Cell following deferred empty `<c r="B2"/>` lands at C2 (col 2).
            (1, 2) => assert!(matches!(disp, Cow::Borrowed("7"))),
            _ => {}
        }
        let disp_owned = disp.into_owned();
        streamed.push((cell.row(), cell.col(), cell.into_cell(), disp_owned));
    }
    assert_eq!(streamed, dom_cells);
}

#[test]
fn xlsx_streaming_untrusted_unique_count_respects_tight_open_options() {
    let sst_xml = concat!(
        r#"<?xml version="1.0"?>"#,
        r#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" uniqueCount="1048576"></sst>"#,
    );
    let sheet_xml = concat!(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
        r#"<row r="1"><c r="A1"><v>42</v></c></row>"#,
        r#"</sheetData></worksheet>"#,
    );
    let bytes = build_zip(&[
        (
            "[Content_Types].xml",
            br#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
        ),
        (
            "xl/workbook.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="S1" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/></Relationships>"#,
        ),
        ("xl/sharedStrings.xml", sst_xml.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
    ]);

    let opts = OpenOptions::default()
        .max_inflated_bytes(8_192)
        .max_retained_bytes(8_192);
    let mut reader = WorkbookReader::from_bytes_with_options(&bytes, &opts).unwrap();
    let cells: Vec<(u32, u16, Cell)> = reader
        .worksheet_cells_at(0)
        .unwrap()
        .map(|res| {
            let cell = res.unwrap();
            (cell.row(), cell.col(), cell.into_cell())
        })
        .collect();
    assert_eq!(cells, vec![(0, 0, Cell::Number(42.0))]);
}

#[test]
fn xlsx_streaming_empty_cell_ref_with_whitespace_matches_dom() {
    // Raw LF/TAB/CR inside `<c r="..."/>` must advance the implicit column
    // identically in DOM and streaming readers (XML 1.0 §3.3.3).
    let sheet_xml = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>",
        "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><sheetData>",
        "<row r=\"1\">",
        "<c r=\"A1\"><v>1</v></c>",
        "<c r=\"Z1\n\"/>",
        "<c><v>7</v></c>",
        "<c r=\"\tAB1\r\n\"/>",
        "<c><v>9</v></c>",
        "</row>",
        "</sheetData></worksheet>",
    );
    let bytes = build_zip(&[
        (
            "[Content_Types].xml",
            br#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
        ),
        (
            "xl/workbook.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="S1" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
        ),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
    ]);

    let dom = Workbook::open(&bytes).unwrap();
    let dom_cells: Vec<(u32, u16, Cell)> = dom.sheets[0]
        .cells()
        .map(|(r, c, cell)| (r, c, cell.clone()))
        .collect();
    assert_eq!(
        dom_cells,
        vec![
            (0, 0, Cell::Number(1.0)),
            (0, 26, Cell::Number(7.0)),
            (0, 28, Cell::Number(9.0)),
        ]
    );

    let mut reader = WorkbookReader::from_bytes(&bytes).unwrap();
    let streamed: Vec<(u32, u16, Cell)> = reader
        .worksheet_cells_at(0)
        .unwrap()
        .map(|res| {
            let cell = res.unwrap();
            (cell.row(), cell.col(), cell.into_cell())
        })
        .collect();
    assert_eq!(streamed, dom_cells);
}

#[test]
fn xlsx_shared_formula_entity_ref_si_matches_dom_and_streaming() {
    let sheet_xml = concat!(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
        r#"<row r="2"><c r="D2"><f t="shared" ref="D2:D3" si="0">$A2*D$1</f><v>10</v></c></row>"#,
        r#"<row r="3"><c r="D3"><f t="shared" si="&#48;"/><v>20</v></c></row>"#,
        r#"</sheetData></worksheet>"#,
    );
    let bytes = build_zip(&[
        (
            "[Content_Types].xml",
            br#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
        ),
        (
            "xl/workbook.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="S1" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
        ),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
    ]);

    let dom = Workbook::open(&bytes).unwrap();
    let dom_cells: Vec<(u32, u16, Cell)> = dom.sheets[0]
        .cells()
        .map(|(r, c, cell)| (r, c, cell.clone()))
        .collect();
    assert_eq!(
        dom_cells,
        vec![
            (
                1,
                3,
                Cell::Formula {
                    formula: "$A2*D$1".to_string(),
                    cached: Box::new(Cell::Number(10.0)),
                }
            ),
            (
                2,
                3,
                Cell::Formula {
                    formula: "$A3*D$1".to_string(),
                    cached: Box::new(Cell::Number(20.0)),
                }
            ),
        ]
    );

    let mut reader = WorkbookReader::from_bytes(&bytes).unwrap();
    let streamed: Vec<(u32, u16, Cell)> = reader
        .worksheet_cells_at(0)
        .unwrap()
        .map(|res| {
            let cell = res.unwrap();
            (cell.row(), cell.col(), cell.into_cell())
        })
        .collect();
    assert_eq!(streamed, dom_cells);
}
