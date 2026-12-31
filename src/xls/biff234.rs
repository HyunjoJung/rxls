//! Legacy Excel 2.0 / 3.0 / 4.0 (BIFF2–BIFF4) raw record-stream reader.
//!
//! Unlike BIFF5/7/8 workbooks wrapped inside an OLE2/CFB container, BIFF2–4
//! files are flat record streams beginning directly with a legacy `BOF` record
//! (`0x0009` BIFF2, `0x0209` BIFF3, `0x0409` BIFF4). Single-sheet files carry
//! one worksheet substream (`dt = 0x0010`); BIFF4W workbooks (`dt = 0x0100`)
//! carry a workbook globals substream with `BOUNDSHEET` (`0x0085`) entries
//! followed sequentially by top-level sheet substreams.
//!
//! Reference: OpenOffice.org Excel File Format Specification (BIFF2–BIFF4):
//! §5.8 (`BOF`), §5.12 (`BOUNDSHEET`), §5.14 (`BOOLERR`), §5.17 (`CODEPAGE`),
//! §5.28 (`DATEMODE`), §5.37 (`EOF`), §5.44 (`FILEPASS`), §5.49 (`FORMAT`),
//! §5.50 (`FORMULA`), §5.60 (`INTEGER`), §5.61 (`IXFE`), §5.63 (`LABEL`),
//! §5.71 (`NUMBER`), §5.87 (`RK`), §5.100 (`STRING`), §5.115 (`XF`).

use encoding_rs::{Encoding, MACINTOSH, WINDOWS_1252};

use super::worksheet::retained_cell_text_cost;
use super::{
    f64le, resolve_encoding, u16le, u32le, CODEPAGE, DATEMODE, EOF, FILEPASS,
    MAX_XLS_STYLE_RECORDS, PROTECT,
};
use crate::format::Formats;
use crate::model::{Cell, CellEntry, CellText, Sheet, SheetType, StyleFidelity};
use crate::{Error, Result, Workbook};

// --- BIFF2–BIFF4 record opcodes (OpenOffice Excel File Format §5) ---
const BOF_BIFF2: u16 = 0x0009;
const BOF_BIFF3: u16 = 0x0209;
const BOF_BIFF4: u16 = 0x0409;

const BOUNDSHEET_BIFF4W: u16 = 0x0085;
const FORMAT_BIFF23: u16 = 0x001E;
const FORMAT_BIFF4: u16 = 0x041E;
const XF_BIFF2: u16 = 0x0043;
const XF_BIFF3: u16 = 0x0243;
const XF_BIFF4: u16 = 0x0443;
const IXFE_BIFF2: u16 = 0x0044;

const INTEGER_BIFF2: u16 = 0x0002;
const NUMBER_BIFF2: u16 = 0x0003;
const NUMBER_BIFF34: u16 = 0x0203;
const LABEL_BIFF2: u16 = 0x0004;
const LABEL_BIFF34: u16 = 0x0204;
const BOOLERR_BIFF2: u16 = 0x0005;
const BOOLERR_BIFF34: u16 = 0x0205;
const FORMULA_BIFF2: u16 = 0x0006;
const FORMULA_BIFF3: u16 = 0x0206;
const FORMULA_BIFF4: u16 = 0x0406;
const STRING_BIFF2: u16 = 0x0007;
const STRING_BIFF34: u16 = 0x0207;
const RK_BIFF34: u16 = 0x027E;

// BIFF2–4 substream document types (`BOF.dt`, §5.8).
const DT_WORKSHEET: u16 = 0x0010;
const DT_CHART: u16 = 0x0020;
const DT_MACRO: u16 = 0x0040;
const DT_WORKBOOK_GLOBALS: u16 = 0x0100;

/// How a legacy cell references its number format.
#[derive(Clone, Copy)]
enum LegacyFormatRef {
    /// Indirect via the workbook's `XF` table (`ixfe`).
    Xf(u16),
    /// Direct 6-bit format index from BIFF2 `rgbAttr[1] & 0x3F`.
    DirectIfmt(u16),
}

struct PendingStringFormula {
    row: u32,
    col: u16,
    fmt: LegacyFormatRef,
}

fn is_legacy_bof(typ: u16) -> bool {
    matches!(typ, BOF_BIFF2 | BOF_BIFF3 | BOF_BIFF4)
}

fn resolve_legacy_encoding(cp: u16) -> &'static Encoding {
    match cp {
        // OpenOffice Excel File Format §5.17: 0x8000 / 10000 = Apple Roman,
        // 0x8001 / 0x04E4 = Windows ANSI (cp1252).
        0x8000 | 10000 => MACINTOSH,
        0x8001 => WINDOWS_1252,
        _ => resolve_encoding(cp),
    }
}

fn decode_bytes(bytes: &[u8], enc: &'static Encoding) -> String {
    let (decoded, _, _) = enc.decode(bytes);
    decoded.into_owned()
}

fn sheet_type_from_dt(dt: u16) -> Option<SheetType> {
    match dt {
        DT_WORKSHEET => Some(SheetType::WorkSheet),
        DT_CHART => Some(SheetType::ChartSheet),
        DT_MACRO => Some(SheetType::MacroSheet),
        _ => None,
    }
}

fn make_sheet(name: String, sheet_type: SheetType, hidden: bool) -> Sheet {
    Sheet {
        name,
        is_worksheet: sheet_type == SheetType::WorkSheet,
        style_fidelity: StyleFidelity::Unavailable,
        sheet_type: Some(sheet_type),
        hidden,
        ..Default::default()
    }
}

/// Decode a BIFF2 `rgbAttr` (at offset 4..7) into a `LegacyFormatRef`.
///
/// Per OpenOffice Excel File Format §2.5.2, when `rgbAttr[0] & 0x3F == 0x3F`
/// and a preceding `IXFE` (`0x0044`) record supplied an XF index, that XF
/// applies; otherwise `rgbAttr[1] & 0x3F` is a direct 6-bit format index.
fn biff2_format_ref(data: &[u8], pending_ixfe: &mut Option<u16>) -> Option<LegacyFormatRef> {
    let attr0 = *data.get(4)?;
    let attr1 = *data.get(5)?;
    let ixfe = pending_ixfe.take();
    if (attr0 & 0x3F) == 0x3F {
        if let Some(xf) = ixfe {
            return Some(LegacyFormatRef::Xf(xf));
        }
    }
    Some(LegacyFormatRef::DirectIfmt(u16::from(attr1 & 0x3F)))
}

fn render_number(formats: &Formats, value: f64, fmt: LegacyFormatRef) -> (bool, CellText) {
    match fmt {
        LegacyFormatRef::Xf(ixfe) => formats.render_cell_number(value, ixfe),
        LegacyFormatRef::DirectIfmt(ifmt) => formats.render_cell_number_by_ifmt(value, ifmt),
    }
}

fn render_text(formats: &Formats, value: &str, fmt: LegacyFormatRef) -> CellText {
    match fmt {
        LegacyFormatRef::Xf(ixfe) => formats.render_cell_text(value, ixfe),
        LegacyFormatRef::DirectIfmt(ifmt) => formats.render_cell_text_by_ifmt(value, ifmt),
    }
}

fn push_cell(sheet: &mut Sheet, entry: CellEntry, wb_budget: &mut crate::limits::WorkbookBudget) {
    let cost = retained_cell_text_cost(&entry.value, &entry.text);
    if wb_budget.charge_cell(cost) {
        sheet.cells.push(entry);
    }
}

fn push_number_cell(
    sheet: &mut Sheet,
    row: u32,
    col: u16,
    value: f64,
    fmt: LegacyFormatRef,
    formats: &Formats,
    wb_budget: &mut crate::limits::WorkbookBudget,
) {
    let (is_date, text) = render_number(formats, value, fmt);
    let cell = if is_date {
        Cell::Date(value)
    } else {
        Cell::Number(value)
    };
    push_cell(
        sheet,
        CellEntry {
            row,
            col,
            value: cell,
            text,
            style_idx: None,
            direct_overlay_idx: None,
            xlsx_font_size_pt: None,
            hyperlink: None,
        },
        wb_budget,
    );
}

fn push_text_cell(
    sheet: &mut Sheet,
    row: u32,
    col: u16,
    s: String,
    fmt: LegacyFormatRef,
    formats: &Formats,
    wb_budget: &mut crate::limits::WorkbookBudget,
) {
    let text = render_text(formats, &s, fmt);
    push_cell(
        sheet,
        CellEntry {
            row,
            col,
            value: Cell::Text(s),
            text,
            style_idx: None,
            direct_overlay_idx: None,
            xlsx_font_size_pt: None,
            hyperlink: None,
        },
        wb_budget,
    );
}

fn decode_formula_cached(
    sheet: &mut Sheet,
    row: u32,
    col: u16,
    result_bytes: &[u8],
    fmt: LegacyFormatRef,
    formats: &Formats,
    wb_budget: &mut crate::limits::WorkbookBudget,
) -> Option<PendingStringFormula> {
    if result_bytes.len() < 8 {
        return None;
    }
    if result_bytes[6] == 0xFF && result_bytes[7] == 0xFF {
        match result_bytes[0] {
            0 => {
                // Cached string result follows in the next STRING record.
                return Some(PendingStringFormula { row, col, fmt });
            }
            1 => {
                let b = result_bytes[2] != 0;
                push_cell(
                    sheet,
                    CellEntry {
                        row,
                        col,
                        value: Cell::Bool(b),
                        text: CellText::SameAsValue,
                        style_idx: None,
                        direct_overlay_idx: None,
                        xlsx_font_size_pt: None,
                        hyperlink: None,
                    },
                    wb_budget,
                );
            }
            2 => {
                let err = crate::error_code(result_bytes[2]).to_string();
                push_cell(
                    sheet,
                    CellEntry {
                        row,
                        col,
                        value: Cell::Error(err),
                        text: CellText::SameAsValue,
                        style_idx: None,
                        direct_overlay_idx: None,
                        xlsx_font_size_pt: None,
                        hyperlink: None,
                    },
                    wb_budget,
                );
            }
            // Type 3 denotes an empty cached string (omitted, matching BIFF5/8).
            _ => {}
        }
    } else if let Some(v) = f64le(result_bytes, 0) {
        if v.is_finite() {
            push_number_cell(sheet, row, col, v, fmt, formats, wb_budget);
        }
    }
    None
}

/// Parse a raw BIFF2, BIFF3, or BIFF4 stream into a [`Workbook`].
///
/// Enforces the same structural framing checks, encryption rejection, sheet
/// cap, and [`crate::limits::WorkbookBudget`] caps as the BIFF5/8 reader.
pub(super) fn open_with_options(bytes: &[u8], options: &crate::OpenOptions) -> Result<Workbook> {
    if bytes.len() < 8 {
        return Err(Error::Biff("truncated BIFF2-4 stream"));
    }

    let force_codepage = options.codepage_override();
    let mut enc: &'static Encoding = force_codepage
        .map(resolve_legacy_encoding)
        .unwrap_or(WINDOWS_1252);
    let mut formats = Formats::default();
    let mut next_fmt_idx: u16 = 0;
    let mut xf_count: usize = 0;
    let mut wb_budget = crate::limits::WorkbookBudget::from_options(options);

    let mut sheets: Vec<Sheet> = Vec::new();
    let mut cur_sheet: Option<usize> = None;
    let mut is_workbook_globals = false;
    let mut protect_structure = false;
    let mut depth = 0usize;
    let mut top_count = 0usize;
    let mut saw_first_bof = false;
    let mut pending_ixfe: Option<u16> = None;
    let mut pending_string: Option<PendingStringFormula> = None;

    let last_nonzero_end = bytes
        .iter()
        .rposition(|&b| b != 0)
        .map_or(0, |index| index + 1);

    let mut pos = 0usize;
    while pos < bytes.len() {
        if saw_first_bof && depth == 0 && pos >= last_nonzero_end {
            break;
        }
        let header_end = pos
            .checked_add(4)
            .filter(|end| *end <= bytes.len())
            .ok_or(Error::Biff("truncated BIFF2-4 record header"))?;
        let typ = u16le(bytes, pos).ok_or(Error::Biff("truncated BIFF2-4 record header"))?;
        let len =
            u16le(bytes, pos + 2).ok_or(Error::Biff("truncated BIFF2-4 record header"))? as usize;
        let end = header_end
            .checked_add(len)
            .filter(|end| *end <= bytes.len())
            .ok_or(Error::Biff("truncated BIFF2-4 record"))?;
        let data = &bytes[header_end..end];
        pos = end;

        if !saw_first_bof {
            if !is_legacy_bof(typ) {
                return Err(Error::Biff(
                    "malformed BIFF2-4 stream: missing leading BOF record",
                ));
            }
            saw_first_bof = true;
        }

        // STRING records must immediately follow a string-valued FORMULA record.
        if !matches!(typ, STRING_BIFF2 | STRING_BIFF34) {
            pending_string = None;
        }
        // IXFE only applies to the immediately following BIFF2 cell record.
        if typ != IXFE_BIFF2
            && !matches!(
                typ,
                INTEGER_BIFF2 | NUMBER_BIFF2 | LABEL_BIFF2 | BOOLERR_BIFF2 | FORMULA_BIFF2
            )
        {
            pending_ixfe = None;
        }

        match typ {
            BOF_BIFF2 | BOF_BIFF3 | BOF_BIFF4 => {
                let min_len = if typ == BOF_BIFF2 { 4 } else { 6 };
                if data.len() < min_len {
                    return Err(Error::Biff("malformed BIFF2-4 BOF record"));
                }
                let dt = u16le(data, 2).ok_or(Error::Biff("malformed BIFF2-4 BOF record"))?;
                if depth == 0 {
                    top_count += 1;
                    if top_count == 1 {
                        if dt == DT_WORKBOOK_GLOBALS {
                            is_workbook_globals = true;
                            cur_sheet = None;
                        } else if let Some(sheet_type) = sheet_type_from_dt(dt) {
                            if sheets.len() >= options.sheet_limit() {
                                return Err(Error::Biff("workbook has too many sheets"));
                            }
                            let name = "Sheet 1".to_string();
                            let included = options.includes_sheet(&name);
                            sheets.push(make_sheet(name, sheet_type, false));
                            cur_sheet = included.then_some(0);
                        } else {
                            return Err(Error::Biff("unsupported BIFF2-4 substream type"));
                        }
                    } else if is_workbook_globals {
                        let sheet_idx = top_count - 2;
                        if sheet_idx < sheets.len() {
                            if let Some(sheet_type) = sheet_type_from_dt(dt) {
                                sheets[sheet_idx].sheet_type = Some(sheet_type);
                                sheets[sheet_idx].is_worksheet = sheet_type == SheetType::WorkSheet;
                            }
                            cur_sheet = options
                                .includes_sheet(&sheets[sheet_idx].name)
                                .then_some(sheet_idx);
                        } else if let Some(sheet_type) = sheet_type_from_dt(dt) {
                            if sheets.len() >= options.sheet_limit() {
                                return Err(Error::Biff("workbook has too many sheets"));
                            }
                            let name = format!("Sheet {}", sheets.len() + 1);
                            let included = options.includes_sheet(&name);
                            sheets.push(make_sheet(name, sheet_type, false));
                            cur_sheet = included.then_some(sheets.len() - 1);
                        } else {
                            cur_sheet = None;
                        }
                    } else {
                        // Ignore additional top-level substreams after a single-sheet
                        // BIFF2/3/4 file unless they are valid sheets.
                        cur_sheet = None;
                    }
                }
                depth += 1;
            }
            EOF => {
                if depth == 0 {
                    return Err(Error::Biff(
                        "malformed BIFF2-4 stream: unmatched EOF record",
                    ));
                }
                depth -= 1;
                if depth == 0 {
                    cur_sheet = None;
                }
            }
            FILEPASS => {
                return Err(Error::Encrypted);
            }
            CODEPAGE => {
                if force_codepage.is_none() {
                    if let Some(cp) = u16le(data, 0) {
                        enc = resolve_legacy_encoding(cp);
                    }
                }
            }
            DATEMODE => {
                formats.set_datemode(data);
            }
            PROTECT => {
                if u16le(data, 0) == Some(1) {
                    if is_workbook_globals && top_count == 1 && depth == 1 {
                        protect_structure = true;
                    } else if let Some(sheet) = cur_sheet.and_then(|idx| sheets.get_mut(idx)) {
                        sheet.protect = true;
                    }
                }
            }
            BOUNDSHEET_BIFF4W if is_workbook_globals && top_count == 1 && depth == 1 => {
                if sheets.len() >= options.sheet_limit() {
                    return Err(Error::Biff("workbook has too many sheets"));
                }
                // OpenOffice Excel File Format §5.12 (BIFF4W BOUNDSHEET):
                // 0..4: reserved/offset, 4: type (0=worksheet, 1=macro, 2=chart),
                // 5: visibility, 6: cch (1-byte string length), 7..: name bytes.
                if let Some(&cch) = data.get(6) {
                    let raw = data.get(7..7 + usize::from(cch)).unwrap_or(&[]);
                    let mut name = decode_bytes(raw, enc);
                    if name.is_empty() {
                        name = format!("Sheet {}", sheets.len() + 1);
                    }
                    let name = crate::limits::truncate_utf8(name, crate::limits::MAX_NAME_BYTES);
                    let sheet_type = match data.get(4).copied().unwrap_or(0) {
                        0 => SheetType::WorkSheet,
                        1 => SheetType::MacroSheet,
                        2 => SheetType::ChartSheet,
                        _ => SheetType::WorkSheet,
                    };
                    let hidden = data.get(5).copied().unwrap_or(0) != 0;
                    sheets.push(make_sheet(name, sheet_type, hidden));
                }
            }
            FORMAT_BIFF23 => {
                // OpenOffice Excel File Format §5.49: BIFF2/3 FORMAT uses a
                // 1-byte length prefix and sequential 0-based format indices.
                if usize::from(next_fmt_idx) < MAX_XLS_STYLE_RECORDS {
                    if let Some(&cch) = data.first() {
                        if let Some(raw) = data.get(1..1 + usize::from(cch)) {
                            let code = decode_bytes(raw, enc);
                            formats.insert_custom_format(next_fmt_idx, code);
                            next_fmt_idx = next_fmt_idx.saturating_add(1);
                        }
                    }
                }
            }
            FORMAT_BIFF4 => {
                // OpenOffice Excel File Format §5.49: BIFF4 FORMAT has 2 unused
                // bytes, then a 1-byte length prefix and sequential indices.
                if usize::from(next_fmt_idx) < MAX_XLS_STYLE_RECORDS {
                    if let Some(&cch) = data.get(2) {
                        if let Some(raw) = data.get(3..3 + usize::from(cch)) {
                            let code = decode_bytes(raw, enc);
                            formats.insert_custom_format(next_fmt_idx, code);
                            next_fmt_idx = next_fmt_idx.saturating_add(1);
                        }
                    }
                }
            }
            XF_BIFF2 => {
                // OpenOffice Excel File Format §5.115: BIFF2 XF stores the
                // 6-bit format index in byte 2 (`data[2] & 0x3F`).
                if xf_count < MAX_XLS_STYLE_RECORDS {
                    let ifmt = data.get(2).map_or(0, |b| u16::from(b & 0x3F));
                    formats.push_xf_ifmt(ifmt);
                    xf_count += 1;
                }
            }
            XF_BIFF3 | XF_BIFF4 => {
                // OpenOffice Excel File Format §5.115: BIFF3/4 XF stores the
                // 8-bit format index at byte 1 (`data[1]`).
                if xf_count < MAX_XLS_STYLE_RECORDS {
                    let ifmt = data.get(1).map_or(0, |&b| u16::from(b));
                    formats.push_xf_ifmt(ifmt);
                    xf_count += 1;
                }
            }
            IXFE_BIFF2 if depth == 1 => {
                pending_ixfe = u16le(data, 0);
            }
            INTEGER_BIFF2 if depth == 1 => {
                if let Some(sheet) = cur_sheet.and_then(|idx| sheets.get_mut(idx)) {
                    if let (Some(row), Some(col), Some(fmt), Some(val)) = (
                        u16le(data, 0),
                        u16le(data, 2),
                        biff2_format_ref(data, &mut pending_ixfe),
                        u16le(data, 7),
                    ) {
                        push_number_cell(
                            sheet,
                            u32::from(row),
                            col,
                            f64::from(val),
                            fmt,
                            &formats,
                            &mut wb_budget,
                        );
                    }
                }
            }
            NUMBER_BIFF2 if depth == 1 => {
                if let Some(sheet) = cur_sheet.and_then(|idx| sheets.get_mut(idx)) {
                    if let (Some(row), Some(col), Some(fmt), Some(val)) = (
                        u16le(data, 0),
                        u16le(data, 2),
                        biff2_format_ref(data, &mut pending_ixfe),
                        f64le(data, 7),
                    ) {
                        if val.is_finite() {
                            push_number_cell(
                                sheet,
                                u32::from(row),
                                col,
                                val,
                                fmt,
                                &formats,
                                &mut wb_budget,
                            );
                        }
                    }
                }
            }
            NUMBER_BIFF34 if depth == 1 => {
                if let Some(sheet) = cur_sheet.and_then(|idx| sheets.get_mut(idx)) {
                    if let (Some(row), Some(col), Some(ixfe), Some(val)) = (
                        u16le(data, 0),
                        u16le(data, 2),
                        u16le(data, 4),
                        f64le(data, 6),
                    ) {
                        if val.is_finite() {
                            push_number_cell(
                                sheet,
                                u32::from(row),
                                col,
                                val,
                                LegacyFormatRef::Xf(ixfe),
                                &formats,
                                &mut wb_budget,
                            );
                        }
                    }
                }
            }
            RK_BIFF34 if depth == 1 => {
                if let Some(sheet) = cur_sheet.and_then(|idx| sheets.get_mut(idx)) {
                    if let (Some(row), Some(col), Some(ixfe), Some(rk)) = (
                        u16le(data, 0),
                        u16le(data, 2),
                        u16le(data, 4),
                        u32le(data, 6),
                    ) {
                        let val = crate::rk_to_f64(rk);
                        if val.is_finite() {
                            push_number_cell(
                                sheet,
                                u32::from(row),
                                col,
                                val,
                                LegacyFormatRef::Xf(ixfe),
                                &formats,
                                &mut wb_budget,
                            );
                        }
                    }
                }
            }
            LABEL_BIFF2 if depth == 1 => {
                if let Some(sheet) = cur_sheet.and_then(|idx| sheets.get_mut(idx)) {
                    if let (Some(row), Some(col), Some(fmt), Some(&cch)) = (
                        u16le(data, 0),
                        u16le(data, 2),
                        biff2_format_ref(data, &mut pending_ixfe),
                        data.get(7),
                    ) {
                        if let Some(raw) = data.get(8..8 + usize::from(cch)) {
                            let s = decode_bytes(raw, enc);
                            push_text_cell(
                                sheet,
                                u32::from(row),
                                col,
                                s,
                                fmt,
                                &formats,
                                &mut wb_budget,
                            );
                        }
                    }
                }
            }
            LABEL_BIFF34 if depth == 1 => {
                if let Some(sheet) = cur_sheet.and_then(|idx| sheets.get_mut(idx)) {
                    if let (Some(row), Some(col), Some(ixfe), Some(cch)) = (
                        u16le(data, 0),
                        u16le(data, 2),
                        u16le(data, 4),
                        u16le(data, 6),
                    ) {
                        if let Some(raw) = data.get(8..8 + usize::from(cch)) {
                            let s = decode_bytes(raw, enc);
                            push_text_cell(
                                sheet,
                                u32::from(row),
                                col,
                                s,
                                LegacyFormatRef::Xf(ixfe),
                                &formats,
                                &mut wb_budget,
                            );
                        }
                    }
                }
            }
            BOOLERR_BIFF2 if depth == 1 => {
                if let Some(sheet) = cur_sheet.and_then(|idx| sheets.get_mut(idx)) {
                    let _ = biff2_format_ref(data, &mut pending_ixfe);
                    if let (Some(row), Some(col), Some(&val), Some(&is_err)) =
                        (u16le(data, 0), u16le(data, 2), data.get(7), data.get(8))
                    {
                        let cell = if is_err != 0 {
                            Cell::Error(crate::error_code(val).to_string())
                        } else {
                            Cell::Bool(val != 0)
                        };
                        push_cell(
                            sheet,
                            CellEntry {
                                row: u32::from(row),
                                col,
                                value: cell,
                                text: CellText::SameAsValue,
                                style_idx: None,
                                direct_overlay_idx: None,
                                xlsx_font_size_pt: None,
                                hyperlink: None,
                            },
                            &mut wb_budget,
                        );
                    }
                }
            }
            BOOLERR_BIFF34 if depth == 1 => {
                if let Some(sheet) = cur_sheet.and_then(|idx| sheets.get_mut(idx)) {
                    if let (Some(row), Some(col), Some(&val), Some(&is_err)) =
                        (u16le(data, 0), u16le(data, 2), data.get(6), data.get(7))
                    {
                        let cell = if is_err != 0 {
                            Cell::Error(crate::error_code(val).to_string())
                        } else {
                            Cell::Bool(val != 0)
                        };
                        push_cell(
                            sheet,
                            CellEntry {
                                row: u32::from(row),
                                col,
                                value: cell,
                                text: CellText::SameAsValue,
                                style_idx: None,
                                direct_overlay_idx: None,
                                xlsx_font_size_pt: None,
                                hyperlink: None,
                            },
                            &mut wb_budget,
                        );
                    }
                }
            }
            FORMULA_BIFF2 if depth == 1 => {
                if let Some(sheet) = cur_sheet.and_then(|idx| sheets.get_mut(idx)) {
                    if let (Some(row), Some(col), Some(fmt), Some(result_bytes)) = (
                        u16le(data, 0),
                        u16le(data, 2),
                        biff2_format_ref(data, &mut pending_ixfe),
                        data.get(7..15),
                    ) {
                        pending_string = decode_formula_cached(
                            sheet,
                            u32::from(row),
                            col,
                            result_bytes,
                            fmt,
                            &formats,
                            &mut wb_budget,
                        );
                    }
                }
            }
            FORMULA_BIFF3 | FORMULA_BIFF4 if depth == 1 => {
                if let Some(sheet) = cur_sheet.and_then(|idx| sheets.get_mut(idx)) {
                    if let (Some(row), Some(col), Some(ixfe), Some(result_bytes)) = (
                        u16le(data, 0),
                        u16le(data, 2),
                        u16le(data, 4),
                        data.get(6..14),
                    ) {
                        pending_string = decode_formula_cached(
                            sheet,
                            u32::from(row),
                            col,
                            result_bytes,
                            LegacyFormatRef::Xf(ixfe),
                            &formats,
                            &mut wb_budget,
                        );
                    }
                }
            }
            STRING_BIFF2 if depth == 1 => {
                if let (Some(pending), Some(sheet)) = (
                    pending_string.take(),
                    cur_sheet.and_then(|idx| sheets.get_mut(idx)),
                ) {
                    if let Some(&cch) = data.first() {
                        if let Some(raw) = data.get(1..1 + usize::from(cch)) {
                            let s = decode_bytes(raw, enc);
                            if !s.is_empty() {
                                push_text_cell(
                                    sheet,
                                    pending.row,
                                    pending.col,
                                    s,
                                    pending.fmt,
                                    &formats,
                                    &mut wb_budget,
                                );
                            }
                        }
                    }
                }
            }
            STRING_BIFF34 if depth == 1 => {
                if let (Some(pending), Some(sheet)) = (
                    pending_string.take(),
                    cur_sheet.and_then(|idx| sheets.get_mut(idx)),
                ) {
                    if let Some(cch) = u16le(data, 0) {
                        if let Some(raw) = data.get(2..2 + usize::from(cch)) {
                            let s = decode_bytes(raw, enc);
                            if !s.is_empty() {
                                push_text_cell(
                                    sheet,
                                    pending.row,
                                    pending.col,
                                    s,
                                    pending.fmt,
                                    &formats,
                                    &mut wb_budget,
                                );
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if !saw_first_bof || depth != 0 || sheets.is_empty() {
        return Err(Error::Biff("malformed BIFF2-4 stream: unbalanced BOF/EOF"));
    }

    if options.selected_sheet_names().is_some() {
        sheets.retain(|sheet| options.includes_sheet(&sheet.name));
    }

    Ok(Workbook {
        sheets,
        date1904: formats.date1904(),
        protect_structure,
        text_truncated: wb_budget.is_text_truncated(),
        container_parse_mode: crate::ContainerParseMode::Primary,
        ..Default::default()
    })
}
