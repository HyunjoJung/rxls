//! Regression tests for lossless `.xlsx` editing P0/P1 fixes (EDIT-01,
//! EDIT-02, EDIT-03, EDIT-04, EDIT-05, EDIT-06).
#![cfg(feature = "xlsx")]

use std::io::{Cursor, Read, Write};

use rxls::{Cell, EditCapability, EditReadOnlyReason, Spreadsheet, Workbook};
use zip::{write::SimpleFileOptions, ZipArchive, ZipWriter};

fn seed_xlsx() -> Vec<u8> {
    let mut workbook = Workbook::new();
    let sheet = workbook.add_sheet("Data");
    sheet.write(0, 0, 1.0);
    workbook.add_sheet("Keep").write(0, 0, "untouched");
    workbook.to_xlsx_checked().unwrap()
}

fn replace_part(bytes: &[u8], name: &str, content: &[u8]) -> Vec<u8> {
    let mut source = ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut output = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    for index in 0..source.len() {
        let mut part = source.by_index(index).unwrap();
        let part_name = part.name().unwrap().into_owned();
        let mut data = Vec::new();
        part.read_to_end(&mut data).unwrap();
        output.start_file(&part_name, options).unwrap();
        if part_name == name {
            output.write_all(content).unwrap();
        } else {
            output.write_all(&data).unwrap();
        }
    }
    output.finish().unwrap().into_inner()
}

fn read_part(bytes: &[u8], name: &str) -> String {
    let mut zip = ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut xml = String::new();
    zip.by_name(name).unwrap().read_to_string(&mut xml).unwrap();
    xml
}

#[test]
fn edit_01_cell_value_formula_and_cache_insert_before_extlst() {
    let worksheet = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1"><v>1</v><extLst><ext uri="{test}"/></extLst></c><c r="B1"><f>1+1</f><v>2</v><extLst><ext uri="{cache}"/></extLst></c></row></sheetData></worksheet>"#;
    let bytes = replace_part(&seed_xlsx(), "xl/worksheets/sheet1.xml", worksheet);

    // Number value replacement keeps <v> before <extLst>.
    let mut sp = Spreadsheet::open(&bytes).unwrap();
    sp.set_cell_value("Data", 0, 0, Cell::Number(42.0)).unwrap();
    let xml = read_part(&sp.save().unwrap(), "xl/worksheets/sheet1.xml");
    assert!(
        xml.contains(r#"<c r="A1"><v>42</v><extLst><ext uri="{test}"/></extLst></c>"#),
        "{xml}"
    );

    // Inline string replacement keeps <is> before <extLst>.
    let mut sp = Spreadsheet::open(&bytes).unwrap();
    sp.set_cell_value("Data", 0, 0, Cell::Text("hi".into()))
        .unwrap();
    let xml = read_part(&sp.save().unwrap(), "xl/worksheets/sheet1.xml");
    assert!(
        xml.contains(
            r#"<c r="A1" t="inlineStr"><is><t xml:space="preserve">hi</t></is><extLst><ext uri="{test}"/></extLst></c>"#
        ),
        "{xml}"
    );

    // Formula replacement keeps <f><v> before <extLst>.
    let mut sp = Spreadsheet::open(&bytes).unwrap();
    sp.set_cell_formula("Data", 0, 0, "2+2", 4.0).unwrap();
    let xml = read_part(&sp.save().unwrap(), "xl/worksheets/sheet1.xml");
    assert!(
        xml.contains(r#"<c r="A1"><f>2+2</f><v>4</v><extLst><ext uri="{test}"/></extLst></c>"#),
        "{xml}"
    );

    // Formula cache refresh keeps <v> after <f> and before <extLst>.
    let mut sp = Spreadsheet::open(&bytes).unwrap();
    sp.set_formula_cached_values(&[("Data", 0, 1, Cell::Number(9.0))])
        .unwrap();
    let xml = read_part(&sp.save().unwrap(), "xl/worksheets/sheet1.xml");
    assert!(
        xml.contains(r#"<c r="B1"><f>1+1</f><v>9</v><extLst><ext uri="{cache}"/></extLst></c>"#),
        "{xml}"
    );
}

#[test]
fn edit_01_defined_names_and_sheet_data_insert_at_ecma_376_slots() {
    let base = seed_xlsx();
    let wb_with_calc = read_part(&base, "xl/workbook.xml")
        .replace("</workbook>", r#"<calcPr calcId="12345"/></workbook>"#);
    let with_calc = replace_part(&base, "xl/workbook.xml", wb_with_calc.as_bytes());
    let mut sp = Spreadsheet::open(&with_calc).unwrap();
    sp.set_defined_name("TaxRate", "Data!$A$1").unwrap();
    let updated_wb = read_part(&sp.save().unwrap(), "xl/workbook.xml");
    let sheets_pos = updated_wb.find("</sheets>").unwrap();
    let names_pos = updated_wb.find("<definedNames>").unwrap();
    let calc_pos = updated_wb.find("<calcPr").unwrap();
    assert!(
        sheets_pos < names_pos && names_pos < calc_pos,
        "expected <definedNames> between </sheets> and <calcPr>: {updated_wb}"
    );

    let no_sheet_data = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetViews><sheetView workbookViewId="0"/></sheetViews><mergeCells count="1"><mergeCell ref="C1:D2"/></mergeCells><pageMargins left="0.7" right="0.7" top="0.75" bottom="0.75" header="0.3" footer="0.3"/><extLst><ext uri="{ws}"/></extLst></worksheet>"#;
    let bytes = replace_part(&seed_xlsx(), "xl/worksheets/sheet1.xml", no_sheet_data);
    let mut sp = Spreadsheet::open(&bytes).unwrap();
    sp.set_cell_value("Data", 0, 0, Cell::Number(7.0)).unwrap();
    let xml = read_part(&sp.save().unwrap(), "xl/worksheets/sheet1.xml");
    let views_pos = xml.find("</sheetViews>").unwrap();
    let data_pos = xml.find("<sheetData>").unwrap();
    let merge_pos = xml.find("<mergeCells").unwrap();
    let margins_pos = xml.find("<pageMargins").unwrap();
    assert!(
        views_pos < data_pos && data_pos < merge_pos && merge_pos < margins_pos,
        "expected <sheetData> between </sheetViews> and <mergeCells>: {xml}"
    );
}

#[test]
fn edit_04_value_element_omits_xml_space_while_inline_text_preserves_it() {
    let mut sp = Spreadsheet::open(&seed_xlsx()).unwrap();
    sp.set_cell_formula("Data", 0, 0, "\"  hi  \"", Cell::Text("  hi  ".into()))
        .unwrap();
    sp.set_cell_value("Data", 0, 1, Cell::Text("  hi  ".into()))
        .unwrap();
    let saved = sp.save().unwrap();
    let xml = read_part(&saved, "xl/worksheets/sheet1.xml");
    assert!(xml.contains("<v>  hi  </v>"), "{xml}");
    assert!(!xml.contains("<v xml:space="), "{xml}");
    assert!(
        xml.contains(r#"<is><t xml:space="preserve">  hi  </t></is>"#),
        "{xml}"
    );

    let reopened = Workbook::open(&saved).unwrap();
    assert_eq!(
        reopened.sheets[0].cell(0, 0),
        Some(&Cell::Formula {
            formula: "\"  hi  \"".into(),
            cached: Box::new(Cell::Text("  hi  ".into())),
        })
    );
    assert_eq!(
        reopened.sheets[0].cell(0, 1),
        Some(&Cell::Text("  hi  ".into()))
    );
}

#[test]
fn edit_05_calc_chain_invalidation_matches_relationship_type_and_comments_escape_xstring() {
    let base = seed_xlsx();
    let mut source = ZipArchive::new(Cursor::new(&base)).unwrap();
    let mut output = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    for index in 0..source.len() {
        let mut part = source.by_index(index).unwrap();
        let name = part.name().unwrap().into_owned();
        let mut data = Vec::new();
        part.read_to_end(&mut data).unwrap();
        let edited = if name == "[Content_Types].xml" {
            String::from_utf8(data)
                .unwrap()
                .replace(
                    "</Types>",
                    r#"<Override PartName="/xl/calcChain1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.calcChain+xml"/></Types>"#,
                )
                .into_bytes()
        } else if name == "xl/_rels/workbook.xml.rels" {
            String::from_utf8(data)
                .unwrap()
                .replace(
                    "</Relationships>",
                    r#"<Relationship Id="rIdCalc1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/calcChain" Target="calcChain1.xml"/></Relationships>"#,
                )
                .into_bytes()
        } else {
            data
        };
        output.start_file(&name, options).unwrap();
        output.write_all(&edited).unwrap();
    }
    output.start_file("xl/calcChain1.xml", options).unwrap();
    output
        .write_all(
            br#"<calcChain xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><c r="A1" i="1"/></calcChain>"#,
        )
        .unwrap();
    let with_custom_calc = output.finish().unwrap().into_inner();

    let mut sp = Spreadsheet::open(&with_custom_calc).unwrap();
    sp.set_cell_value("Data", 0, 0, Cell::Number(5.0)).unwrap();
    let saved = sp.save().unwrap();
    let mut archive = ZipArchive::new(Cursor::new(&saved)).unwrap();
    assert!(archive.by_name("xl/calcChain1.xml").is_err());
    let ct = read_part(&saved, "[Content_Types].xml");
    assert!(!ct.contains("calcChain1.xml"), "{ct}");
    let rels = read_part(&saved, "xl/_rels/workbook.xml.rels");
    assert!(!rels.contains("rIdCalc1"), "{rels}");

    // Comment ST_Xstring escaping on both create and update.
    let mut sp = Spreadsheet::open(&seed_xlsx()).unwrap();
    sp.set_comment("Data", 0, 0, "literal _x0041_", Some("Alice"))
        .unwrap();
    let created = sp.save().unwrap();
    let comments_xml = read_part(&created, "xl/comments1.xml");
    assert!(
        comments_xml.contains(r#"<t xml:space="preserve">literal _x005F_x0041_</t>"#),
        "{comments_xml}"
    );

    let mut sp = Spreadsheet::open(&created).unwrap();
    sp.set_comment(
        "Data",
        0,
        0,
        "updated _x005F_x0042_",
        Some("Author _x0041_"),
    )
    .unwrap();
    let updated = sp.save().unwrap();
    let comments_xml = read_part(&updated, "xl/comments1.xml");
    assert!(
        comments_xml.contains("<author>Author _x005F_x0041_</author>"),
        "{comments_xml}"
    );
    assert!(
        comments_xml.contains(r#"<t xml:space="preserve">updated _x005F_x005F_x005F_x0042_</t>"#),
        "{comments_xml}"
    );
    // Reusing the same `_xHHHH_`-containing author must not create a duplicate `<author>`.
    let mut sp = Spreadsheet::open(&updated).unwrap();
    sp.set_comment("Data", 0, 1, "second", Some("Author _x0041_"))
        .unwrap();
    let reused = sp.save().unwrap();
    let comments_xml = read_part(&reused, "xl/comments1.xml");
    assert_eq!(
        comments_xml
            .matches("<author>Author _x005F_x0041_</author>")
            .count(),
        1,
        "{comments_xml}"
    );
}

#[test]
fn edit_02_exact_duplicate_zip_entry_fails_closed_for_editing() {
    // Build a valid 2-sheet xlsx, then patch `sheet2.xml` -> `sheet1.xml`
    // (same byte length, so ZIP offsets and CRCs stay intact) to create two
    // exact-duplicate ZIP entries named `xl/worksheets/sheet1.xml`.
    let mut bytes = seed_xlsx();
    let needle = b"xl/worksheets/sheet2.xml";
    let replacement = b"xl/worksheets/sheet1.xml";
    let mut replaced = 0usize;
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            bytes[i..i + needle.len()].copy_from_slice(replacement);
            replaced += 1;
            i += needle.len();
        } else {
            i += 1;
        }
    }
    assert!(replaced >= 2, "expected LFH + CDH entries for sheet2.xml");

    let mut sp = Spreadsheet::open(&bytes).unwrap();
    assert_eq!(
        sp.edit_capability(),
        &EditCapability::ReadOnly(EditReadOnlyReason::PackageMetadataLoss)
    );
    assert!(sp.set_cell_value("Data", 0, 0, Cell::Number(9.0)).is_err());
}

#[test]
fn edit_02_case_insensitive_content_types_remains_editable() {
    let base = seed_xlsx();
    let mut source = ZipArchive::new(Cursor::new(&base)).unwrap();
    let mut output = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    for index in 0..source.len() {
        let mut part = source.by_index(index).unwrap();
        let name = part.name().unwrap().into_owned();
        let mut data = Vec::new();
        part.read_to_end(&mut data).unwrap();
        let out_name = if name == "[Content_Types].xml" {
            "[content_types].xml"
        } else {
            name.as_str()
        };
        output.start_file(out_name, options).unwrap();
        output.write_all(&data).unwrap();
    }
    let bytes = output.finish().unwrap().into_inner();

    let mut sp = Spreadsheet::open(&bytes).unwrap();
    assert_eq!(sp.edit_capability(), &EditCapability::ReadWrite);
    sp.set_cell_value("Data", 0, 0, Cell::Number(123.0))
        .unwrap();
    let saved = sp.save().unwrap();
    assert_eq!(
        Workbook::open(&saved).unwrap().sheets[0].cell(0, 0),
        Some(&Cell::Number(123.0))
    );
}

#[test]
fn edit_03_merge_interior_guard_covers_all_cell_edit_paths_and_strips_cm_vm() {
    let worksheet = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" s="3" cm="1" vm="2"><v>10</v></c></row></sheetData><mergeCells count="1"><mergeCell ref="A1:B2"/></mergeCells></worksheet>"#;
    let bytes = replace_part(&seed_xlsx(), "xl/worksheets/sheet1.xml", worksheet);

    // Every single-cell/range/append path must reject interior cells of A1:B2.
    for (row, col) in [(0, 1), (1, 0), (1, 1)] {
        let mut sp = Spreadsheet::open(&bytes).unwrap();
        let before = sp.save().unwrap();
        assert!(sp
            .set_cell_value("Data", row, col, Cell::Number(1.0))
            .is_err());
        assert!(sp.set_cell_formula("Data", row, col, "1+1", 2.0).is_err());
        assert!(sp.clear_cell_value("Data", row, col).is_err());
        assert!(sp.clear_range("Data", row, col, row, col).is_err());
        assert!(sp
            .set_cell_range_values("Data", row, col, &[vec![Some(Cell::Number(1.0))]])
            .is_err());
        assert_eq!(sp.save().unwrap(), before);
        assert!(sp.edited_parts().is_empty());
    }

    // append_row targets row index 1 (row 2), which intersects A2:B2 interior.
    let mut sp = Spreadsheet::open(&bytes).unwrap();
    let before = sp.save().unwrap();
    assert!(sp.append_row("Data", [Cell::Number(1.0)]).is_err());
    assert_eq!(sp.save().unwrap(), before);

    // Anchor edits succeed and strip stale `cm`/`vm` while keeping `s="3"`.
    let mut sp = Spreadsheet::open(&bytes).unwrap();
    sp.set_cell_value("Data", 0, 0, Cell::Number(99.0)).unwrap();
    let xml = read_part(&sp.save().unwrap(), "xl/worksheets/sheet1.xml");
    assert!(xml.contains(r#"<c r="A1" s="3"><v>99</v></c>"#), "{xml}");
    assert!(!xml.contains("cm="), "{xml}");
    assert!(!xml.contains("vm="), "{xml}");

    // clear_cell_value on anchor also strips `cm`/`vm` while keeping `s="3"`.
    let mut sp = Spreadsheet::open(&bytes).unwrap();
    sp.clear_cell_value("Data", 0, 0).unwrap();
    let xml = read_part(&sp.save().unwrap(), "xl/worksheets/sheet1.xml");
    assert!(xml.contains(r#"<c r="A1" s="3""#), "{xml}");
    assert!(!xml.contains("cm="), "{xml}");
    assert!(!xml.contains("vm="), "{xml}");

    // set_cell_range_values clear on anchor strips `cm`/`vm` too.
    let mut sp = Spreadsheet::open(&bytes).unwrap();
    sp.set_cell_range_values("Data", 0, 0, &[vec![None]])
        .unwrap();
    let xml = read_part(&sp.save().unwrap(), "xl/worksheets/sheet1.xml");
    assert!(xml.contains(r#"<c r="A1" s="3""#), "{xml}");
    assert!(!xml.contains("cm="), "{xml}");
    assert!(!xml.contains("vm="), "{xml}");
}

#[test]
fn edit_06_save_to_path_succeeds_with_long_destination_filename() {
    let sp = Spreadsheet::open(&seed_xlsx()).unwrap();
    let long_name = format!("rxls_long_{}_{}.xlsx", std::process::id(), "a".repeat(180));
    let dest = std::env::temp_dir().join(long_name);
    let _ = std::fs::remove_file(&dest);
    sp.save_to_path(&dest).unwrap();
    let saved = std::fs::read(&dest).unwrap();
    let _ = std::fs::remove_file(&dest);
    assert_eq!(saved, sp.save().unwrap());
}
