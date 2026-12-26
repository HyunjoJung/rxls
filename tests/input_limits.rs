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
