//! Defensive regression tests for workbook-wide input limits and resource accounting.

use rxls::Workbook;

fn biff_record(id: u16, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + data.len());
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&(data.len() as u16).to_le_bytes());
    out.extend_from_slice(data);
    out
}

fn wrap_ole_workbook(biff: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut comp = cfb::CompoundFile::create(&mut cursor).unwrap();
        let mut stream = comp.create_stream("/Workbook").unwrap();
        stream.write_all(biff).unwrap();
        comp.flush().unwrap();
    }
    cursor.into_inner()
}

#[test]
fn xls_rejects_excessive_sheet_count() {
    let mut biff = Vec::new();
    // BOF (BIFF8 workbook globals)
    let mut bof = [0u8; 16];
    bof[0..2].copy_from_slice(&0x0600u16.to_le_bytes());
    bof[2..4].copy_from_slice(&0x0005u16.to_le_bytes());
    biff.extend_from_slice(&biff_record(0x0809, &bof));

    // Emit 4,097 BOUNDSHEET records (exceeds MAX_SHEETS = 4,096).
    for i in 0..4_097u32 {
        let name = format!("S{i}");
        let mut bs = Vec::with_capacity(8 + name.len());
        bs.extend_from_slice(&0u32.to_le_bytes());
        bs.push(0); // visible
        bs.push(0); // worksheet
        bs.push(name.len() as u8);
        bs.push(0); // compressed 8-bit
        bs.extend_from_slice(name.as_bytes());
        biff.extend_from_slice(&biff_record(0x0085, &bs));
    }
    biff.extend_from_slice(&biff_record(0x000A, &[]));

    let ole = wrap_ole_workbook(&biff);
    let err = Workbook::open(&ole).expect_err("excessive sheet count should be rejected");
    assert!(err.to_string().contains("too many sheets"), "got: {err}");
}

#[test]
fn xls_rejects_cyclic_ole_difat_chain() {
    // Construct a minimal 512-byte-sector OLE2 header whose first DIFAT
    // continuation sector points back to itself.
    let mut ole = vec![0u8; 512 * 3];
    ole[0..8].copy_from_slice(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
    ole[24..26].copy_from_slice(&0x003Eu16.to_le_bytes());
    ole[26..28].copy_from_slice(&0x0003u16.to_le_bytes());
    ole[28..30].copy_from_slice(&0xFFFEu16.to_le_bytes());
    ole[30..32].copy_from_slice(&9u16.to_le_bytes()); // 512-byte sectors
    ole[32..34].copy_from_slice(&6u16.to_le_bytes());
    ole[44..48].copy_from_slice(&1u32.to_le_bytes()); // num_fat_sectors
    ole[48..52].copy_from_slice(&0u32.to_le_bytes()); // first_dir_sector
    ole[56..60].copy_from_slice(&4096u32.to_le_bytes());
    ole[60..64].copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes()); // first_minifat
    ole[68..72].copy_from_slice(&1u32.to_le_bytes()); // first_difat_sector = 1
    ole[72..76].copy_from_slice(&100u32.to_le_bytes()); // num_difat_sectors
                                                        // Header DIFAT[0] = sector 0, rest FREESECT
    ole[76..80].copy_from_slice(&0u32.to_le_bytes());
    for i in 1..109 {
        ole[76 + i * 4..80 + i * 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    }
    // Sector 1 (offset 1024): next DIFAT pointer at last 4 bytes points back to sector 1.
    let sec1 = 512 * 2;
    ole[sec1 + 508..sec1 + 512].copy_from_slice(&1u32.to_le_bytes());

    let result = Workbook::open(&ole);
    assert!(result.is_err(), "cyclic OLE container should fail cleanly");
}

#[test]
fn xls_trailing_zero_padding_parses_cleanly() {
    let mut biff = Vec::new();
    let mut bof = [0u8; 16];
    bof[0..2].copy_from_slice(&0x0600u16.to_le_bytes());
    bof[2..4].copy_from_slice(&0x0005u16.to_le_bytes());
    biff.extend_from_slice(&biff_record(0x0809, &bof));
    biff.extend_from_slice(&biff_record(0x000A, &[]));
    // Append 128 KiB of trailing zero padding (well beyond typical alignment).
    biff.resize(biff.len() + 128 * 1024, 0);

    let ole = wrap_ole_workbook(&biff);
    let wb = Workbook::open(&ole).expect("zero-padded BIFF stream should open");
    assert!(wb.sheets.is_empty());
}

#[cfg(any(feature = "xlsx", feature = "ods"))]
fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    use std::io::Write;
    let mut buf = Vec::new();
    {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in entries {
            zip.start_file(*name, opts).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }
    buf
}

#[cfg(feature = "xlsx")]
#[test]
fn xlsx_rejects_excessive_sheet_count() {
    let mut wb_xml = String::from(
        r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>"#,
    );
    let mut rels_xml = String::from(
        r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    for i in 1..=4_097 {
        wb_xml.push_str(&format!(
            r#"<sheet name="S{i}" sheetId="{i}" r:id="rId{i}"/>"#
        ));
        rels_xml.push_str(&format!(
            r#"<Relationship Id="rId{i}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{i}.xml"/>"#
        ));
    }
    wb_xml.push_str("</sheets></workbook>");
    rels_xml.push_str("</Relationships>");

    let bytes = build_zip(&[
        ("xl/workbook.xml", wb_xml.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels_xml.as_bytes()),
    ]);
    let err = Workbook::open(&bytes).expect_err("excessive sheet count should be rejected");
    assert!(err.to_string().contains("too many sheets"), "got: {err}");
}

#[cfg(feature = "xlsx")]
#[test]
fn xlsx_rejects_duplicate_worksheet_part_target() {
    let wb_xml = r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="A" sheetId="1" r:id="rId1"/><sheet name="B" sheetId="2" r:id="rId2"/></sheets></workbook>"#;
    let rels_xml = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/Sheet1.xml"/></Relationships>"#;
    let sheet_xml = r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#;

    let bytes = build_zip(&[
        ("xl/workbook.xml", wb_xml.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels_xml.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
    ]);
    let err = Workbook::open(&bytes).expect_err("duplicate worksheet target should be rejected");
    assert!(
        err.to_string().contains("duplicate worksheet part"),
        "got: {err}"
    );
}

#[cfg(feature = "xlsx")]
#[test]
fn xlsx_deduplicates_table_part_targets() {
    let wb_xml = r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="A" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
    let rels_xml = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#;
    let sheet_xml = r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData><tableParts count="2"><tablePart r:id="rId1"/><tablePart r:id="rId2"/></tableParts></worksheet>"#;
    let sheet_rels_xml = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/table" Target="../tables/table1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/table" Target="../tables/TABLE1.xml"/></Relationships>"#;
    let table_xml = r#"<?xml version="1.0"?><table xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" id="1" name="T1" displayName="T1" ref="A1:A2"><tableColumns count="1"><tableColumn id="1" name="Col1"/></tableColumns></table>"#;

    let bytes = build_zip(&[
        ("xl/workbook.xml", wb_xml.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels_xml.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
        (
            "xl/worksheets/_rels/sheet1.xml.rels",
            sheet_rels_xml.as_bytes(),
        ),
        ("xl/tables/table1.xml", table_xml.as_bytes()),
    ]);
    let wb = Workbook::open(&bytes).expect("workbook with duplicate table target should open");
    assert_eq!(wb.sheets[0].tables().len(), 1);
}

#[cfg(feature = "xlsx")]
#[test]
fn xlsx_clamps_long_font_and_dxf_format_names() {
    let wb_xml = r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="A" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
    let rels_xml = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#;
    let long_font = "F".repeat(4_096);
    let long_fmt = "0".repeat(8_192);
    let styles_xml = format!(
        r#"<?xml version="1.0"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="1"><font><name val="{long_font}"/><sz val="11"/></font></fonts><fills count="1"><fill><patternFill patternType="none"/></fill></fills><borders count="1"><border/></borders><cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellXfs><dxfs count="1"><dxf><font><name val="{long_font}"/></font><numFmt numFmtId="164" formatCode="{long_fmt}"/></dxf></dxfs></styleSheet>"#
    );
    let sheet_xml = r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" s="0"><v>1</v></c></row></sheetData></worksheet>"#;

    let bytes = build_zip(&[
        ("xl/workbook.xml", wb_xml.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels_xml.as_bytes()),
        ("xl/styles.xml", styles_xml.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
    ]);
    let wb = Workbook::open(&bytes).expect("workbook with long style strings should open");
    let font_name = wb.sheets[0]
        .cell_style(0, 0)
        .and_then(|s| s.font.as_ref())
        .and_then(|f| f.name.as_deref())
        .unwrap_or("");
    assert!(font_name.len() <= 1_024, "font name should be bounded");
}

#[cfg(feature = "xlsx")]
#[test]
fn xlsx_row_indexed_array_formulas_resolve_cells() {
    let wb_xml = r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="A" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
    let rels_xml = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#;
    let mut sheet_xml = String::from(
        r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
    );
    for r in 1..=200 {
        sheet_xml.push_str(&format!(
            r#"<row r="{r}"><c r="A{r}"><f t="array" ref="A{r}:B{r}">1+{r}</f><v>{}</v></c><c r="B{r}"><v>{}</v></c></row>"#,
            r + 1,
            r + 1
        ));
    }
    sheet_xml.push_str("</sheetData></worksheet>");

    let bytes = build_zip(&[
        ("xl/workbook.xml", wb_xml.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels_xml.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
    ]);
    let wb = Workbook::open(&bytes).expect("array formula worksheet should open");
    match wb.sheets[0].cell(199, 1) {
        Some(rxls::Cell::Formula { formula, .. }) => assert_eq!(formula, "1+200"),
        other => panic!("expected array formula cell at (199, 1), got {other:?}"),
    }
}

#[cfg(feature = "ods")]
#[test]
fn ods_rejects_excessive_sheet_count() {
    let mut content = String::from(
        r#"<?xml version="1.0"?><office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"><office:body><office:spreadsheet>"#,
    );
    for i in 0..4_097 {
        content.push_str(&format!(r#"<table:table table:name="S{i}"/>"#));
    }
    content.push_str("</office:spreadsheet></office:body></office:document-content>");

    let bytes = build_zip(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.spreadsheet",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let err = Workbook::open(&bytes).expect_err("excessive ODS tables should be rejected");
    assert!(err.to_string().contains("too many sheets"), "got: {err}");
}

#[cfg(feature = "ods")]
#[test]
fn ods_bounds_repeated_space_elements_and_past_end_outlines() {
    let mut spaces = String::new();
    for _ in 0..64 {
        spaces.push_str(r#"<text:s text:c="65536"/>"#);
    }
    let content = format!(
        r#"<?xml version="1.0"?><office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:spreadsheet><table:table table:name="S1"><table:table-row><table:table-cell office:value-type="string"><text:p>{spaces}</text:p></table:table-cell></table:table-row><table:table-row table:number-rows-repeated="1048576"/><table:table-row-group><table:table-row table:number-rows-repeated="1048576"/></table:table-row-group></table:table></office:spreadsheet></office:body></office:document-content>"#
    );

    let bytes = build_zip(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.spreadsheet",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let wb = Workbook::open(&bytes).expect("bounded ODS content should open");
    let cell_text = match wb.sheets[0].cell(0, 0) {
        Some(rxls::Cell::Text(s)) => s.as_str(),
        other => panic!("expected text cell at (0, 0), got {other:?}"),
    };
    assert!(
        cell_text.len() <= (2 << 20),
        "single cell text must be bounded, got {} bytes",
        cell_text.len()
    );
}

#[cfg(feature = "ods")]
#[test]
fn ods_multisheet_trailing_empty_repeat_preserves_later_sheet_geometry() {
    let content = concat!(
        r#"<?xml version="1.0"?>"#,
        r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" "#,
        r#"xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" "#,
        r#"xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" "#,
        r#"xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">"#,
        r#"<office:automatic-styles>"#,
        r#"<style:style style:name="co1" style:family="table-column"><style:table-column-properties style:column-width="2.5cm"/></style:style>"#,
        r#"<style:style style:name="ro1" style:family="table-row"><style:table-row-properties style:row-height="18pt"/></style:style>"#,
        r#"</office:automatic-styles>"#,
        r#"<office:body><office:spreadsheet>"#,
        r#"<table:table table:name="S1">"#,
        r#"<table:table-column table:style-name="co1" table:number-columns-repeated="2"/>"#,
        r#"<table:table-row table:style-name="ro1"><table:table-cell office:value-type="string"><text:p>A</text:p></table:table-cell></table:table-row>"#,
        r#"<table:table-row table:style-name="ro1" table:number-rows-repeated="1048570"><table:table-cell table:number-columns-repeated="16384"/></table:table-row>"#,
        r#"</table:table>"#,
        r#"<table:table table:name="S2">"#,
        r#"<table:table-column table:style-name="co1" table:number-columns-repeated="3"/>"#,
        r#"<table:table-row table:style-name="ro1"><table:table-cell office:value-type="string"><text:p>B</text:p></table:table-cell></table:table-row>"#,
        r#"</table:table>"#,
        r#"<table:table table:name="S3">"#,
        r#"<table:table-column table:style-name="co1" table:number-columns-repeated="4"/>"#,
        r#"<table:table-row table:style-name="ro1" table:number-rows-repeated="2"><table:table-cell office:value-type="string"><text:p>C</text:p></table:table-cell></table:table-row>"#,
        r#"</table:table>"#,
        r#"</office:spreadsheet></office:body></office:document-content>"#,
    );
    let bytes = build_zip(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.spreadsheet",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let wb = Workbook::open(&bytes).expect("multi-sheet ODS should open");
    assert_eq!(wb.sheets.len(), 3);
    assert_eq!(wb.sheets[1].column_widths().len(), 3);
    assert_eq!(wb.sheets[1].row_heights().get(&0), Some(&18.0));
    assert_eq!(wb.sheets[2].column_widths().len(), 4);
    assert_eq!(wb.sheets[2].row_heights().get(&0), Some(&18.0));
    assert_eq!(wb.sheets[2].row_heights().get(&1), Some(&18.0));
}

#[cfg(feature = "xlsx")]
fn col_letters(mut index: usize) -> String {
    let mut out = String::new();
    index += 1;
    while index > 0 {
        let rem = (index - 1) % 26;
        out.insert(0, (b'A' + rem as u8) as char);
        index = (index - 1) / 26;
    }
    out
}

#[cfg(feature = "xlsx")]
#[test]
fn xlsx_many_tall_array_formulas_preserve_all_member_cells() {
    let wb_xml = r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="A" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
    let rels_xml = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#;
    let mut r1 = String::new();
    let mut r2 = String::new();
    for c in 0..300 {
        let col = col_letters(c);
        r1.push_str(&format!(
            r#"<c r="{col}1"><f t="array" ref="{col}1:{col}100">ROW()+{c}</f><v>1</v></c>"#
        ));
        r2.push_str(&format!(r#"<c r="{col}2"><v>2</v></c>"#));
    }
    let sheet_xml = format!(
        r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1">{r1}</row><row r="2">{r2}</row></sheetData></worksheet>"#
    );
    let bytes = build_zip(&[
        ("xl/workbook.xml", wb_xml.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels_xml.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
    ]);
    let wb = Workbook::open(&bytes).expect("300x100 array formula worksheet should open");
    let sheet = &wb.sheets[0];
    let formula_count = sheet
        .cells()
        .filter(|(_, _, cell)| matches!(cell, rxls::Cell::Formula { .. }))
        .count();
    assert_eq!(formula_count, 600);
    match sheet.cell(1, 299) {
        Some(rxls::Cell::Formula { formula, .. }) => assert_eq!(formula, "ROW()+299"),
        other => panic!("expected array formula at (1, 299), got {other:?}"),
    }
}

#[test]
fn xls_rejects_cyclic_ole_minifat_chain() {
    // Minimal 512-byte-sector OLE2 file with a cyclic miniFAT table whose
    // Workbook stream lives in the mini stream.
    let mut ole = vec![0u8; 512 * 6];
    ole[0..8].copy_from_slice(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
    ole[24..26].copy_from_slice(&0x003Eu16.to_le_bytes());
    ole[26..28].copy_from_slice(&0x0003u16.to_le_bytes());
    ole[28..30].copy_from_slice(&0xFFFEu16.to_le_bytes());
    ole[30..32].copy_from_slice(&9u16.to_le_bytes()); // sector_size = 512
    ole[32..34].copy_from_slice(&6u16.to_le_bytes()); // mini_size = 64
    ole[44..48].copy_from_slice(&1u32.to_le_bytes()); // num_fat_sectors = 1
    ole[48..52].copy_from_slice(&1u32.to_le_bytes()); // first_dir_sector = 1
    ole[56..60].copy_from_slice(&4096u32.to_le_bytes()); // mini_cutoff = 4096
    ole[60..64].copy_from_slice(&2u32.to_le_bytes()); // first_minifat_sector = 2
    ole[64..68].copy_from_slice(&1u32.to_le_bytes()); // num_minifat_sectors = 1
    ole[68..72].copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes()); // first_difat = ENDOFCHAIN
    ole[76..80].copy_from_slice(&0u32.to_le_bytes()); // DIFAT[0] = FAT sector 0
    for i in 1..109 {
        ole[76 + i * 4..80 + i * 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    }
    // Sector 0 (offset 512): FAT marking sectors 0..=3 as ENDOFCHAIN.
    let fat_off = 512;
    for s in 0..4 {
        ole[fat_off + s * 4..fat_off + s * 4 + 4].copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes());
    }
    // Sector 1 (offset 1024): Directory entries (Root at 0, Workbook at 1).
    let dir_off = 1024;
    let root_name: Vec<u16> = "Root Entry\0".encode_utf16().collect();
    for (i, ch) in root_name.iter().enumerate() {
        ole[dir_off + i * 2..dir_off + i * 2 + 2].copy_from_slice(&ch.to_le_bytes());
    }
    ole[dir_off + 64..dir_off + 66].copy_from_slice(&((root_name.len() * 2) as u16).to_le_bytes());
    ole[dir_off + 66] = 5; // Root
    ole[dir_off + 116..dir_off + 120].copy_from_slice(&3u32.to_le_bytes()); // mini stream sector 3
    ole[dir_off + 120..dir_off + 124].copy_from_slice(&512u32.to_le_bytes());

    let wb_dir = dir_off + 128;
    let wb_name: Vec<u16> = "Workbook\0".encode_utf16().collect();
    for (i, ch) in wb_name.iter().enumerate() {
        ole[wb_dir + i * 2..wb_dir + i * 2 + 2].copy_from_slice(&ch.to_le_bytes());
    }
    ole[wb_dir + 64..wb_dir + 66].copy_from_slice(&((wb_name.len() * 2) as u16).to_le_bytes());
    ole[wb_dir + 66] = 2; // Stream
    ole[wb_dir + 116..wb_dir + 120].copy_from_slice(&0u32.to_le_bytes()); // mini start = 0
    ole[wb_dir + 120..wb_dir + 124].copy_from_slice(&2048u32.to_le_bytes()); // < mini_cutoff

    // Sector 2 (offset 1536): cyclic miniFAT (0 -> 1 -> 0).
    let mf_off = 1536;
    ole[mf_off..mf_off + 4].copy_from_slice(&1u32.to_le_bytes());
    ole[mf_off + 4..mf_off + 8].copy_from_slice(&0u32.to_le_bytes());

    let result = Workbook::open(&ole);
    assert!(
        result.is_err(),
        "cyclic miniFAT container should fail cleanly"
    );
}

#[cfg(feature = "xlsx")]
#[test]
fn xlsx_cf_shared_ranges_and_rule_cap_stay_bounded() {
    let wb_xml = r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="A" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
    let rels_xml = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#;
    let sqref = (1..=2_048)
        .map(|i| format!("A{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let rules = r#"<cfRule type="expression" priority="1"/>"#.repeat(4_000);
    let sheet_xml = format!(
        r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData/><conditionalFormatting sqref="{sqref}">{rules}</conditionalFormatting></worksheet>"#
    );
    let bytes = build_zip(&[
        ("xl/workbook.xml", wb_xml.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels_xml.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
    ]);
    let wb = Workbook::open(&bytes).expect("CF sheet should open cleanly");
    assert_eq!(wb.sheets.len(), 1);
}

#[cfg(feature = "ods")]
#[test]
fn ods_database_range_table_budget_stops_building_excess_tables() {
    let mut ranges = String::new();
    for i in 0..20 {
        ranges.push_str(&format!(
            r#"<table:database-range table:name="DB{i}" table:target-range-address="S1.A1:S1.XFD2"/>"#
        ));
    }
    let content = format!(
        r#"<?xml version="1.0"?><office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"><office:body><office:spreadsheet><table:table table:name="S1"/><table:database-ranges>{ranges}</table:database-ranges></office:spreadsheet></office:body></office:document-content>"#
    );
    let bytes = build_zip(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.spreadsheet",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let wb = Workbook::open(&bytes).expect("ODS with many wide database ranges should open");
    // 65,536 total workbook table columns / 16,384 cols per table = at most 4 tables.
    assert!(wb.sheets[0].tables().len() <= 4);
}

#[cfg(feature = "xlsx")]
#[test]
fn xlsx_invalid_utf8_comment_part_is_not_reinflated_across_sheets() {
    let mut sheets_xml = String::new();
    let mut wb_rels = String::new();
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let sheet_xml = br#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#;
    let sheet_rels = br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="../comments1.xml"/></Relationships>"#;
    for i in 1..=8 {
        sheets_xml.push_str(&format!(
            r#"<sheet name="S{i}" sheetId="{i}" r:id="rId{i}"/>"#
        ));
        wb_rels.push_str(&format!(
            r#"<Relationship Id="rId{i}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{i}.xml"/>"#
        ));
        entries.push((format!("xl/worksheets/sheet{i}.xml"), sheet_xml.to_vec()));
        entries.push((
            format!("xl/worksheets/_rels/sheet{i}.xml.rels"),
            sheet_rels.to_vec(),
        ));
    }
    let wb_xml = format!(
        r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>{sheets_xml}</sheets></workbook>"#
    );
    let rels_xml = format!(
        r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{wb_rels}</Relationships>"#
    );
    entries.push(("xl/workbook.xml".to_string(), wb_xml.into_bytes()));
    entries.push((
        "xl/_rels/workbook.xml.rels".to_string(),
        rels_xml.into_bytes(),
    ));
    // Invalid UTF-8 payload in shared comments part.
    entries.push(("xl/comments1.xml".to_string(), vec![0xFF; 4096]));
    let refs: Vec<(&str, &[u8])> = entries
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();
    let bytes = build_zip(&refs);
    let wb = Workbook::open(&bytes).expect("workbook with invalid UTF-8 comments should open");
    assert_eq!(wb.sheets.len(), 8);
    assert!(wb.sheets.iter().all(|s| s.comments().is_empty()));
}

#[cfg(feature = "ods")]
#[test]
fn ods_trailing_empty_repeat_preserves_small_hidden_outline_and_heights() {
    let content = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0"
  xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
  <office:automatic-styles>
    <style:style style:name="co1" style:family="table-column">
      <style:table-column-properties style:column-width="3cm"/>
    </style:style>
    <style:style style:name="ro1" style:family="table-row">
      <style:table-row-properties style:row-height="0.5cm"/>
    </style:style>
    <style:style style:name="ro2" style:family="table-row">
      <style:table-row-properties style:row-height="1cm"/>
    </style:style>
  </office:automatic-styles>
  <office:body>
    <office:spreadsheet>
      <table:table table:name="S1">
        <table:table-column table:style-name="co1"/>
        <table:table-row table:style-name="ro1">
          <table:table-cell office:value-type="string"><text:p>hello</text:p></table:table-cell>
        </table:table-row>
        <table:table-row-group>
          <table:table-row table:style-name="ro2" table:visibility="collapse" table:number-rows-repeated="4">
            <table:table-cell/>
          </table:table-row>
          <table:table-row table:style-name="ro2" table:number-rows-repeated="6">
            <table:table-cell/>
          </table:table-row>
        </table:table-row-group>
        <table:table-row table:style-name="ro1" table:number-rows-repeated="1048500">
          <table:table-cell/>
        </table:table-row>
      </table:table>
      <table:table table:name="S2">
        <table:table-column table:style-name="co1"/>
        <table:table-row table:style-name="ro2">
          <table:table-cell office:value-type="string"><text:p>ok</text:p></table:table-cell>
        </table:table-row>
      </table:table>
    </office:spreadsheet>
  </office:body>
</office:document-content>"#;
    let bytes = build_zip(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.spreadsheet",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let wb = Workbook::open(&bytes).expect("ODS workbook with trailing repeats should open");
    assert_eq!(wb.sheets.len(), 2);

    let s1 = &wb.sheets[0];
    // Rows 1..=4 are hidden trailing rows inside the row group.
    for r in 1..=4 {
        assert!(
            s1.hidden_rows().contains(&r),
            "row {r} should remain hidden"
        );
        assert_eq!(
            s1.row_outline_levels().get(&r).copied(),
            Some(1),
            "row {r} should keep outline level 1"
        );
        assert!(
            s1.row_heights()
                .get(&r)
                .is_some_and(|h| (h - 28.346).abs() < 0.2),
            "row {r} should preserve custom height"
        );
    }
    // Rows 5..=10 are visible trailing grouped rows.
    for r in 5..=10 {
        assert!(
            !s1.hidden_rows().contains(&r),
            "row {r} should remain visible"
        );
        assert_eq!(
            s1.row_outline_levels().get(&r).copied(),
            Some(1),
            "row {r} should keep outline level 1"
        );
        assert!(
            s1.row_heights()
                .get(&r)
                .is_some_and(|h| (h - 28.346).abs() < 0.2),
            "row {r} should preserve custom height"
        );
    }
    // Million-row spacer is capped instead of exhausting workbook layout budget.
    assert!(
        s1.row_heights().len() <= 1_100,
        "trailing spacer should stay bounded, got {}",
        s1.row_heights().len()
    );

    let s2 = &wb.sheets[1];
    assert!(
        s2.column_widths().contains_key(&0),
        "second sheet column width should be preserved"
    );
    assert!(
        s2.row_heights()
            .get(&0)
            .is_some_and(|h| (h - 28.346).abs() < 0.2),
        "second sheet row height should be preserved"
    );
}

#[cfg(feature = "xlsx")]
#[test]
fn xlsx_single_cell_array_formulas_do_not_exhaust_scan_budget() {
    let wb_xml = r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="A" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
    let rels_xml = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#;

    // 4,000 rows of single-cell array formulas alongside plain value cells in
    // the same tile, followed by a multi-cell array formula on the last row.
    let mut sheet_data = String::from("<sheetData>");
    for r in 1..=4_000u32 {
        sheet_data.push_str(&format!(
            r#"<row r="{r}"><c r="A{r}"><f t="array" ref="A{r}">SUM(B{r}:K{r})</f><v>10</v></c>"#
        ));
        for col_ch in b'B'..=b'K' {
            let cn = col_ch as char;
            sheet_data.push_str(&format!(r#"<c r="{cn}{r}"><v>1</v></c>"#));
        }
        sheet_data.push_str("</row>");
    }
    sheet_data.push_str(
        r#"<row r="4001"><c r="A4001"><f t="array" ref="A4001:B4001">SUM(A1:A4000)</f><v>40000</v></c><c r="B4001"><v>40000</v></c></row></sheetData>"#,
    );
    let sheet_xml = format!(
        r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">{sheet_data}</worksheet>"#
    );
    let bytes = build_zip(&[
        ("xl/workbook.xml", wb_xml.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels_xml.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
    ]);
    let wb = Workbook::open(&bytes).expect("single-cell CSE workbook should open cleanly");
    assert!(
        !wb.text_truncated,
        "single-cell array formulas should not exhaust the array lookup budget"
    );
    assert!(
        matches!(
            wb.sheets[0].cell(4000, 1),
            Some(rxls::Cell::Formula { formula, .. }) if formula == "SUM(A1:A4000)"
        ),
        "trailing multi-cell array formula follower cell should remain intact"
    );
}

#[cfg(feature = "xlsx")]
#[test]
fn xlsx_array_formula_tile_lookup_and_search_budget_stay_bounded() {
    fn col_name(mut col: u16) -> String {
        let mut s = Vec::new();
        loop {
            s.push(b'A' + (col % 26) as u8);
            if col < 26 {
                break;
            }
            col = col / 26 - 1;
        }
        s.reverse();
        String::from_utf8(s).unwrap()
    }

    let wb_xml = r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="A" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
    let rels_xml = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#;

    // Place 10,000 multi-cell (1x2) array formulas in one 64x64 tile plus one
    // A1:A64 anchor so array_max_row covers the 2,000 value cells on rows
    // 33..=64, exceeding the per-sheet array-formula search work cap cleanly.
    let mut sheet_data = String::from("<sheetData>");
    sheet_data
        .push_str(r#"<row r="1"><c r="A1"><f t="array" ref="A1:A64">1</f><v>1</v></c></row>"#);
    for i in 0..10_000u32 {
        let r = (i % 30) + 2;
        sheet_data.push_str(&format!(
            r#"<row r="{r}"><c r="B{r}"><f t="array" ref="B{r}:C{r}">1</f><v>1</v></c></row>"#
        ));
    }
    for r in 33..=64u32 {
        sheet_data.push_str(&format!(r#"<row r="{r}">"#));
        for c in 1..64u16 {
            let cn = col_name(c);
            sheet_data.push_str(&format!(r#"<c r="{cn}{r}"><v>0</v></c>"#));
        }
        sheet_data.push_str("</row>");
    }
    sheet_data.push_str("</sheetData>");
    let sheet_xml = format!(
        r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">{sheet_data}</worksheet>"#
    );
    let bytes = build_zip(&[
        ("xl/workbook.xml", wb_xml.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels_xml.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
    ]);
    let wb = Workbook::open(&bytes).expect("dense tile array sheet should open cleanly");
    assert!(
        wb.text_truncated,
        "exceeding per-sheet array lookup budget should record truncation"
    );
}

#[cfg(feature = "xlsx")]
#[test]
fn xlsx_empty_and_valued_styled_cells_across_sheets_respect_style_budget() {
    let build_styled_workbook = |sheets: usize, xfs: usize, valued: bool| -> Vec<u8> {
        let mut wb_xml = String::from(
            r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>"#,
        );
        let mut rels_xml = String::from(
            r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
        );
        for i in 1..=sheets {
            wb_xml.push_str(&format!(
                r#"<sheet name="S{i}" sheetId="{i}" r:id="rId{i}"/>"#
            ));
            rels_xml.push_str(&format!(
                r#"<Relationship Id="rId{i}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{i}.xml"/>"#
            ));
        }
        wb_xml.push_str("</sheets></workbook>");
        rels_xml.push_str(
            r#"<Relationship Id="rs" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#,
        );

        let font_name = "F".repeat(1_000);
        let fmt_code = "0".repeat(4_000);
        let mut styles_xml = format!(
            r#"<?xml version="1.0"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><numFmts><numFmt numFmtId="200" formatCode="{fmt_code}"/></numFmts><fonts><font><sz val="11"/><name val="{font_name}"/></font></fonts><cellXfs>"#
        );
        for _ in 0..xfs {
            styles_xml.push_str(r#"<xf numFmtId="200" fontId="0" applyFont="1"/>"#);
        }
        styles_xml.push_str("</cellXfs></styleSheet>");

        let mut sheet_xml = String::from(
            r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1">"#,
        );
        for i in 0..xfs {
            if valued {
                sheet_xml.push_str(&format!(r#"<c s="{i}"><v>1</v></c>"#));
            } else {
                sheet_xml.push_str(&format!(r#"<c s="{i}"></c>"#));
            }
        }
        sheet_xml.push_str("</row></sheetData></worksheet>");

        let mut parts: Vec<(String, Vec<u8>)> = vec![
            ("xl/workbook.xml".to_string(), wb_xml.into_bytes()),
            (
                "xl/_rels/workbook.xml.rels".to_string(),
                rels_xml.into_bytes(),
            ),
            ("xl/styles.xml".to_string(), styles_xml.into_bytes()),
        ];
        let sheet_bytes = sheet_xml.into_bytes();
        for i in 1..=sheets {
            parts.push((format!("xl/worksheets/sheet{i}.xml"), sheet_bytes.clone()));
        }
        let refs: Vec<(&str, &[u8])> = parts
            .iter()
            .map(|(name, data)| (name.as_str(), data.as_slice()))
            .collect();
        build_zip(&refs)
    };

    // 1) Empty styled cells (`<c s="i"></c>`) must never intern cell styles or
    //    consume workbook budget across repeated sheets.
    let empty_bytes = build_styled_workbook(30, 3_000, false);
    let empty_wb = Workbook::open(&empty_bytes).expect("empty styled workbook should open");
    assert_eq!(empty_wb.sheets.len(), 30);
    assert!(!empty_wb.text_truncated);
    assert!(empty_wb
        .sheets
        .iter()
        .all(|sheet| sheet.cells().next().is_none() && sheet.style_losses().is_empty()));

    // 2) Valued cells referencing many heavy XFs across many sheets must stay
    //    within the workbook retained-memory budget instead of cloning styles
    //    unboundedly.
    let valued_bytes = build_styled_workbook(20, 4_000, true);
    let valued_wb = Workbook::open(&valued_bytes).expect("valued styled workbook should open");
    assert_eq!(valued_wb.sheets.len(), 20);
    let total_retained_cells: usize = valued_wb
        .sheets
        .iter()
        .map(|sheet| sheet.cells().count())
        .sum();
    let total_styled_cells: usize = valued_wb
        .sheets
        .iter()
        .map(|sheet| {
            sheet
                .display_cells()
                .filter(|cell| cell.explicit_style.is_some())
                .count()
        })
        .sum();
    let limit_losses: u64 = valued_wb
        .sheets
        .iter()
        .flat_map(|sheet| sheet.style_losses())
        .filter(|loss| loss.kind == rxls::StyleLossKind::LimitExceeded)
        .map(|loss| u64::from(loss.occurrences))
        .sum();
    assert!(
        valued_wb.text_truncated || limit_losses > 0,
        "heavy per-sheet interned styles should hit the workbook budget"
    );
    assert!(
        total_retained_cells < 20 * 4_000 && total_styled_cells < 20 * 4_000,
        "workbook budget must cap retained cells/styles across repeated sheets (cells={total_retained_cells}, styled={total_styled_cells})"
    );
}

#[cfg(feature = "xlsx")]
#[test]
fn xlsx_forged_compressed_size_header_does_not_oom_or_panic() {
    // Build a tiny valid ZIP containing `xl/workbook.xml`, then forge both the
    // local file header and central directory header to claim a 16 MiB
    // compressed stream and 256 MiB uncompressed size inside a ~200 B archive.
    let mut zip = build_zip(&[("xl/workbook.xml", b"<workbook/>")]);
    let forged_comp = (16u32 << 20).to_le_bytes();
    let forged_uncomp = (256u32 << 20).to_le_bytes();

    // Local file header: signature PK\x03\x04 at 0, compressed size at 18..22,
    // uncompressed size at 22..26, filename len at 26..28, extra len at 28..30.
    assert_eq!(&zip[0..4], b"PK\x03\x04");
    zip[18..22].copy_from_slice(&forged_comp);
    zip[22..26].copy_from_slice(&forged_uncomp);

    // Central directory header: signature PK\x01\x02, compressed size at +20..24,
    // uncompressed size at +24..28.
    let cd_pos = zip
        .windows(4)
        .position(|w| w == b"PK\x01\x02")
        .expect("central directory header");
    zip[cd_pos + 20..cd_pos + 24].copy_from_slice(&forged_comp);
    zip[cd_pos + 24..cd_pos + 28].copy_from_slice(&forged_uncomp);

    assert!(zip.len() < 1024, "forged archive should stay tiny");

    // Case 1: valid deflate block with forged huge header sizes must not
    // preallocate 256 MiB or panic.
    let wb = Workbook::open(&zip).expect("valid deflated payload with forged sizes stays bounded");
    assert!(wb.sheets.is_empty());

    // Case 2: corrupt the deflate payload immediately after the local header
    // so inflation fails after 0 bytes; must still fail cleanly without OOM.
    let name_len = usize::from(u16::from_le_bytes([zip[26], zip[27]]));
    let extra_len = usize::from(u16::from_le_bytes([zip[28], zip[29]]));
    let data_offset = 30 + name_len + extra_len;
    zip[data_offset] ^= 0xFF;
    let err = Workbook::open(&zip).expect_err("corrupted forged entry must fail cleanly");
    assert!(
        matches!(err, rxls::Error::MissingWorkbook | rxls::Error::Zip(_)),
        "unexpected error: {err:?}"
    );
}
