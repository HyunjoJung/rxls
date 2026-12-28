//! Streaming `.xlsx` (OOXML SpreadsheetML) workbook metadata and worksheet
//! cell reader.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::{BufReader, Read, Seek};

use quick_xml::events::Event;
use quick_xml::Reader;
use zip::read::ZipFile;

use crate::xlsx::{
    local, normalize_part_target, office_document_path, parse_ooxml_relationships, parse_range,
    parse_ref, parse_styles, parse_workbook_with_limit, parse_xlsx_number, part_with_budget,
    sheet_rels_path, shift_formula, with_general_ref_text, workbook_related_part, CellType,
    ParsedWorkbook, RelatedPartRead, SheetRange, SheetRef, ThemeColors, Visibility,
    MAX_XLSX_COLUMN_INDEX, MAX_XLSX_ROW_INDEX,
};
use crate::ziputil::{BudgetedRead, ZipInflateBudget};
use crate::{Error, OpenOptions, Result, SheetMetadata, SheetType, SheetVisible};

use super::{
    intern_error_code, sheet_type_from_rel, SheetEntry, StreamCell, StreamNumberFormats,
    StreamValue,
};

const STREAM_BUF_CAPACITY: usize = 64 * 1024;
const MAX_SHARED_FORMULA_MASTERS: usize = 65_536;
const MAX_STREAM_FORMULA_TABLE_BYTES: usize = 16 << 20;
const COL_BUCKET_TAG: u32 = 0x8000_0000;
const MAX_ARRAY_SEARCH_WORK_PER_SHEET: usize = 16_777_216;

pub(crate) struct XlsxWorkbookMeta {
    pub(crate) shared: Vec<String>,
    pub(crate) formats: StreamNumberFormats,
}

pub(crate) fn open_xlsx_meta<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    inflate_budget: &mut ZipInflateBudget,
    options: &OpenOptions,
) -> Result<(bool, Vec<SheetMetadata>, Vec<SheetEntry>, XlsxWorkbookMeta)> {
    let discovered_workbook_path = office_document_path(zip, inflate_budget)?;
    let workbook_path = discovered_workbook_path.unwrap_or_else(|| "xl/workbook.xml".to_string());
    let workbook_xml =
        part_with_budget(zip, &workbook_path, inflate_budget).ok_or(Error::MissingWorkbook)?;
    let workbook_rels_xml =
        part_with_budget(zip, &sheet_rels_path(&workbook_path), inflate_budget).unwrap_or_default();
    let workbook_relationships = parse_ooxml_relationships(&workbook_rels_xml);

    let shared_xml = match workbook_related_part(
        zip,
        &workbook_path,
        &workbook_rels_xml,
        "sharedStrings",
        inflate_budget,
    ) {
        RelatedPartRead::Present(xml) => xml,
        RelatedPartRead::MissingRelationship => part_with_budget(
            zip,
            &normalize_part_target(&workbook_path, "sharedStrings.xml"),
            inflate_budget,
        )
        .unwrap_or_default(),
        RelatedPartRead::Invalid => {
            return Err(Error::Zip("invalid shared-strings relationship"));
        }
    };

    let styles = match workbook_related_part(
        zip,
        &workbook_path,
        &workbook_rels_xml,
        "styles",
        inflate_budget,
    ) {
        RelatedPartRead::Present(xml) => parse_styles(&xml, &ThemeColors::default()),
        RelatedPartRead::MissingRelationship => part_with_budget(
            zip,
            &normalize_part_target(&workbook_path, "styles.xml"),
            inflate_budget,
        )
        .map(|xml| parse_styles(&xml, &ThemeColors::default()))
        .unwrap_or_default(),
        RelatedPartRead::Invalid => return Err(Error::Zip("invalid styles relationship")),
    };
    let formats = StreamNumberFormats {
        xf_numfmt: styles.xf_numfmt,
        custom: styles.custom,
    };
    let shared = if shared_xml.is_empty() {
        Vec::new()
    } else {
        parse_shared_strings_plain(&shared_xml)
    };

    let ParsedWorkbook {
        sheets: sheet_refs,
        date1904,
        ..
    } = parse_workbook_with_limit(&workbook_xml, options.sheet_limit());
    if sheet_refs.len() > options.sheet_limit() {
        return Err(Error::Zip("workbook has too many sheets"));
    }

    let mut seen_sheet_parts: HashSet<String> = HashSet::new();
    let mut sheets = Vec::with_capacity(sheet_refs.len());
    let mut sheet_entries = Vec::with_capacity(sheet_refs.len());
    for SheetRef {
        name,
        rid,
        visibility,
    } in sheet_refs
    {
        let relationship = workbook_relationships
            .as_deref()
            .and_then(|rels| rels.iter().find(|rel| rel.id == rid));
        let (path, sheet_type) = sheet_type_from_rel(relationship, &workbook_path);
        let is_worksheet = sheet_type == SheetType::WorkSheet;
        if is_worksheet && !path.is_empty() && !seen_sheet_parts.insert(path.to_ascii_lowercase()) {
            return Err(Error::Zip("duplicate worksheet part reference"));
        }
        let visible = match visibility {
            Visibility::Visible => SheetVisible::Visible,
            Visibility::Hidden => SheetVisible::Hidden,
            Visibility::VeryHidden => SheetVisible::VeryHidden,
        };
        sheets.push(SheetMetadata {
            name,
            typ: sheet_type,
            visible,
        });
        sheet_entries.push(SheetEntry {
            part_path: path,
            is_worksheet,
        });
    }

    Ok((
        date1904,
        sheets,
        sheet_entries,
        XlsxWorkbookMeta { shared, formats },
    ))
}

/// Lean plain-text shared-string parser matching `xlsx::parse_shared_strings`
/// without allocating rich-text run or font structures.
fn parse_shared_strings_plain(xml: &str) -> Vec<String> {
    let mut r = Reader::from_str(xml);
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut text_element = String::new();
    let mut in_si = false;
    let mut in_t = false;
    let mut in_rph = false;
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => match local(e.name().as_ref()) {
                b"si" => {
                    in_si = true;
                    cur.clear();
                }
                b"rPh" => in_rph = true,
                b"t" => {
                    in_t = true;
                    text_element.clear();
                }
                _ => {}
            },
            Ok(Event::Empty(e)) if local(e.name().as_ref()) == b"si" => {
                out.push(String::new());
            }
            Ok(Event::End(e)) => match local(e.name().as_ref()) {
                b"si" => {
                    in_si = false;
                    out.push(std::mem::take(&mut cur));
                }
                b"rPh" => in_rph = false,
                b"t" => {
                    if in_si && in_t && !in_rph {
                        let decoded = crate::xstring::decode(&text_element);
                        cur.push_str(&decoded);
                    }
                    in_t = false;
                }
                _ => {}
            },
            Ok(Event::Text(t)) if in_si && in_t && !in_rph => {
                text_element.push_str(&t.xml10_content());
            }
            Ok(Event::GeneralRef(reference)) if in_si && in_t && !in_rph => {
                with_general_ref_text(&reference, |chunk| text_element.push_str(chunk));
            }
            Ok(Event::CData(t)) if in_si && in_t && !in_rph => {
                text_element.push_str(&t.xml10_content());
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

#[inline]
fn consume_general_refs(remaining: &mut usize, count: usize) -> bool {
    if count > *remaining {
        *remaining = 0;
        false
    } else {
        *remaining -= count;
        true
    }
}

#[inline]
fn consume_attr_refs(remaining: &mut usize, raw: &str) -> bool {
    if !raw.as_bytes().contains(&b'&') {
        return true;
    }
    let count = raw.as_bytes().iter().filter(|&&b| b == b'&').count();
    consume_general_refs(remaining, count)
}

#[inline]
fn push_bounded(out: &mut String, chunk: &str, max_bytes: usize) {
    let rem = max_bytes.saturating_sub(out.len());
    if rem == 0 {
        return;
    }
    if chunk.len() <= rem {
        out.push_str(chunk);
    } else {
        let mut end = rem;
        while end > 0 && !chunk.is_char_boundary(end) {
            end -= 1;
        }
        out.push_str(&chunk[..end]);
    }
}

/// Mutable cell-parsing state split from `reader`/`buf` for clean disjoint
/// borrows during `quick_xml::Reader::read_event_into`.
struct XlsxStreamState {
    remaining_refs: usize,
    done: bool,
    saw_sheet_data: bool,

    // Running implicit row/column position per ECMA-376 §18.3.1.4 / §18.3.1.73.
    cur_row: Option<u32>,
    cur_col: Option<u16>,
    row_started: bool,

    // Current cell capture buffers (reused across cells for zero allocation).
    rc: Option<(u32, u16)>,
    ctype: CellType,
    style_idx: usize,
    value: String,
    inline_value: String,
    inline_text_element: String,
    inline_text_seen: bool,
    formula: String,
    f_si: Option<u32>,
    f_array_ref: Option<SheetRange>,
    in_v: bool,
    in_f: bool,
    in_is_t: bool,
    in_rph: bool,

    // Bounded shared-formula and array-formula tables.
    shared_masters: HashMap<u32, (String, u32, u16)>,
    array_formulas: Vec<(SheetRange, String)>,
    formula_table_bytes_remaining: usize,
    formula_work_remaining: usize,
    array_blocks: HashMap<u32, Vec<usize>>,
    array_block_entries: usize,
    large_col_entries: usize,
    huge_arrays: Vec<usize>,
    array_search_work: usize,
    array_min_row: u32,
    array_max_row: u32,
}

impl XlsxStreamState {
    fn new() -> Self {
        Self {
            remaining_refs: crate::MAX_XML_GENERAL_REFS,
            done: false,
            saw_sheet_data: false,
            cur_row: Some(0),
            cur_col: Some(0),
            row_started: false,
            rc: None,
            ctype: CellType::Number,
            style_idx: 0,
            value: String::new(),
            inline_value: String::new(),
            inline_text_element: String::new(),
            inline_text_seen: false,
            formula: String::new(),
            f_si: None,
            f_array_ref: None,
            in_v: false,
            in_f: false,
            in_is_t: false,
            in_rph: false,
            shared_masters: HashMap::new(),
            array_formulas: Vec::new(),
            formula_table_bytes_remaining: MAX_STREAM_FORMULA_TABLE_BYTES,
            formula_work_remaining: crate::limits::MAX_WORKBOOK_FORMULA_DECOMPILE_BYTES,
            array_blocks: HashMap::new(),
            array_block_entries: 0,
            large_col_entries: 0,
            huge_arrays: Vec::new(),
            array_search_work: MAX_ARRAY_SEARCH_WORK_PER_SHEET,
            array_min_row: u32::MAX,
            array_max_row: 0,
        }
    }

    fn handle_row_attrs(&mut self, e: &quick_xml::events::BytesStart<'_>) -> bool {
        let mut r_seen = false;
        let mut r_val: Option<Option<u32>> = None;
        for attribute in e.attributes().flatten() {
            if !consume_attr_refs(&mut self.remaining_refs, attribute.value.as_ref()) {
                return false;
            }
            if !r_seen && local(attribute.key.as_ref()) == b"r" {
                if let Some(val) = crate::xmlattr::decode_cow(&attribute) {
                    r_seen = true;
                    r_val = Some(
                        val.parse::<u32>()
                            .ok()
                            .and_then(|row| row.checked_sub(1))
                            .filter(|row| *row <= MAX_XLSX_ROW_INDEX),
                    );
                }
            }
        }
        self.cur_row = match r_val {
            Some(parsed_row) => parsed_row,
            None if self.row_started => self
                .cur_row
                .and_then(|row| row.checked_add(1))
                .filter(|row| *row <= MAX_XLSX_ROW_INDEX),
            None => Some(0),
        };
        self.row_started = true;
        self.cur_col = Some(0);
        true
    }

    fn handle_cell_start(&mut self, e: &quick_xml::events::BytesStart<'_>, is_empty: bool) -> bool {
        let mut r_seen = false;
        let mut ref_pos: Option<Option<(u32, u16)>> = None;
        let mut t_seen = false;
        self.ctype = CellType::Number;
        let mut s_seen = false;
        self.style_idx = 0;

        for attribute in e.attributes().flatten() {
            if !consume_attr_refs(&mut self.remaining_refs, attribute.value.as_ref()) {
                return false;
            }
            match local(attribute.key.as_ref()) {
                b"r" if !r_seen => {
                    if let Some(val) = crate::xmlattr::decode_cow(&attribute) {
                        r_seen = true;
                        ref_pos = Some(parse_ref(&val));
                    }
                }
                b"t" if !t_seen => {
                    if let Some(val) = crate::xmlattr::decode_cow(&attribute) {
                        t_seen = true;
                        self.ctype = CellType::from_attr(&val);
                    }
                }
                b"s" if !s_seen => {
                    if let Some(val) = crate::xmlattr::decode_cow(&attribute) {
                        s_seen = true;
                        self.style_idx = val.parse().unwrap_or(0);
                    }
                }
                _ => {}
            }
        }

        let resolved_rc = match (self.cur_row, ref_pos) {
            (Some(_), Some(Some((row, col)))) => {
                self.cur_col = col
                    .checked_add(1)
                    .filter(|column| *column <= MAX_XLSX_COLUMN_INDEX);
                Some((row, col))
            }
            (Some(_), Some(None)) => {
                self.cur_col = None;
                None
            }
            (Some(row), None) => self.cur_col.map(|col| {
                self.cur_col = col
                    .checked_add(1)
                    .filter(|column| *column <= MAX_XLSX_COLUMN_INDEX);
                (row, col)
            }),
            (None, _) => None,
        };

        self.rc = if is_empty { None } else { resolved_rc };
        self.value.clear();
        self.inline_value.clear();
        self.inline_text_element.clear();
        self.inline_text_seen = false;
        self.formula.clear();
        self.f_si = None;
        self.f_array_ref = None;
        self.in_v = false;
        self.in_f = false;
        self.in_is_t = false;
        self.in_rph = false;
        true
    }

    fn handle_formula_attrs(&mut self, e: &quick_xml::events::BytesStart<'_>) -> bool {
        let mut kind_seen = false;
        let mut is_shared = false;
        let mut is_array = false;
        let mut si_seen = false;
        let mut si_val: Option<u32> = None;
        let mut ref_seen = false;
        let mut ref_val: Option<SheetRange> = None;

        for attribute in e.attributes().flatten() {
            if !consume_attr_refs(&mut self.remaining_refs, attribute.value.as_ref()) {
                return false;
            }
            match local(attribute.key.as_ref()) {
                b"t" if !kind_seen => {
                    if let Some(val) = crate::xmlattr::decode_cow(&attribute) {
                        kind_seen = true;
                        is_shared = val.as_ref() == "shared";
                        is_array = val.as_ref() == "array";
                    }
                }
                b"si" if !si_seen => {
                    if let Some(val) = crate::xmlattr::decode_cow(&attribute) {
                        si_seen = true;
                        si_val = val.parse::<u32>().ok();
                    }
                }
                b"ref" if !ref_seen => {
                    if let Some(val) = crate::xmlattr::decode_cow(&attribute) {
                        ref_seen = true;
                        ref_val = parse_range(&val);
                    }
                }
                _ => {}
            }
        }

        self.f_si = if is_shared { si_val } else { None };
        self.f_array_ref = if is_array { ref_val } else { None };
        true
    }

    fn finish_cell<'a>(
        &mut self,
        meta: &'a XlsxWorkbookMeta,
        date1904: bool,
    ) -> Option<StreamCell<'a>> {
        let (row, col) = self.rc.take()?;
        let mut resolved_formula = match self.f_si {
            Some(si) if !self.formula.is_empty() => {
                let entry_cost = self.formula.len().saturating_add(48);
                if (self.shared_masters.len() < MAX_SHARED_FORMULA_MASTERS
                    || self.shared_masters.contains_key(&si))
                    && entry_cost <= self.formula_table_bytes_remaining
                {
                    self.formula_table_bytes_remaining -= entry_cost;
                    self.shared_masters
                        .insert(si, (self.formula.clone(), row, col));
                }
                self.formula.clone()
            }
            Some(si) => match self.shared_masters.get(&si) {
                Some((mf, br, bc)) => {
                    let work_cost = mf.len().max(16);
                    if work_cost <= self.formula_work_remaining {
                        self.formula_work_remaining -= work_cost;
                        shift_formula(
                            mf,
                            i64::from(row) - i64::from(*br),
                            i64::from(col) - i64::from(*bc),
                        )
                    } else {
                        String::new()
                    }
                }
                None => self.formula.clone(),
            },
            None => {
                if self.formula.is_empty() {
                    String::new()
                } else {
                    self.formula.clone()
                }
            }
        };

        if resolved_formula.is_empty()
            && !self.array_formulas.is_empty()
            && self.array_search_work > 0
            && row >= self.array_min_row
            && row <= self.array_max_row
        {
            resolved_formula = self.lookup_array_formula(row, col);
        }

        if !self.formula.is_empty() {
            if let Some(array_ref) = self.f_array_ref.take() {
                self.register_array_formula(array_ref, &resolved_formula);
            }
        } else {
            self.f_array_ref = None;
        }

        let cell_value: Cow<'_, str> =
            if self.ctype == CellType::InlineString && self.inline_text_seen {
                Cow::Borrowed(self.inline_value.as_str())
            } else if matches!(self.ctype, CellType::FormulaString | CellType::InlineString) {
                crate::xstring::decode(&self.value)
            } else {
                Cow::Borrowed(self.value.as_str())
            };

        let mut explicit_display: Option<String> = None;
        let cached: Option<StreamValue<'a>> = match self.ctype {
            CellType::SharedString => cell_value
                .trim()
                .parse::<usize>()
                .ok()
                .and_then(|idx| meta.shared.get(idx))
                .map(|s| StreamValue::Text(Cow::Borrowed(s.as_str()))),
            CellType::FormulaString | CellType::InlineString if !cell_value.is_empty() => {
                Some(StreamValue::Text(Cow::Owned(cell_value.into_owned())))
            }
            CellType::Bool if !cell_value.trim().is_empty() => {
                Some(StreamValue::Bool(cell_value.trim() == "1"))
            }
            CellType::Error if !cell_value.is_empty() => {
                Some(StreamValue::Error(intern_error_code(cell_value.as_ref())))
            }
            CellType::IsoDate if !cell_value.is_empty() => {
                crate::format::iso_date_to_serial(cell_value.as_ref()).map(|serial| {
                    let serial = if cell_value.as_bytes().get(2) == Some(&b':') {
                        serial
                    } else if date1904 {
                        serial - 1_462.0
                    } else if (2.0..61.0).contains(&serial) {
                        serial - 1.0
                    } else {
                        serial
                    };
                    if meta.formats.custom_format(self.style_idx).is_none()
                        && !meta.formats.kind(self.style_idx).is_datetime()
                    {
                        explicit_display = Some(cell_value.into_owned());
                    }
                    StreamValue::Date(serial)
                })
            }
            CellType::FormulaString
            | CellType::InlineString
            | CellType::Bool
            | CellType::Error
            | CellType::IsoDate => None,
            CellType::Number => parse_xlsx_number(cell_value.as_ref()).map(|f| {
                let is_date = meta.formats.custom_format(self.style_idx).is_some()
                    && meta.formats.kind(self.style_idx).is_datetime()
                    || (!matches!(meta.formats.format_id(self.style_idx), 0 | 49)
                        && meta.formats.kind(self.style_idx).is_datetime());
                if is_date {
                    StreamValue::Date(f)
                } else {
                    StreamValue::Number(f)
                }
            }),
        };

        let value = match (cached, resolved_formula.is_empty()) {
            (Some(val), true) => val,
            (Some(val), false) => StreamValue::Formula {
                formula: resolved_formula,
                cached: Box::new(val),
            },
            (None, false) => StreamValue::Formula {
                formula: resolved_formula,
                cached: Box::new(StreamValue::Text(Cow::Borrowed(""))),
            },
            (None, true) => return None,
        };

        Some(StreamCell::new(
            row,
            col,
            value,
            self.style_idx,
            &meta.formats,
            date1904,
            explicit_display,
        ))
    }

    fn lookup_array_formula(&mut self, row: u32, col: u16) -> String {
        let mut best: Option<usize> = None;
        let tile_key = ((row >> 6) << 10) | u32::from(col >> 6);
        for bucket in [
            self.array_blocks
                .get(&tile_key)
                .map(Vec::as_slice)
                .unwrap_or(&[]),
            self.array_blocks
                .get(&(COL_BUCKET_TAG | u32::from(col)))
                .map(Vec::as_slice)
                .unwrap_or(&[]),
            self.huge_arrays.as_slice(),
        ] {
            for &idx in bucket.iter().rev() {
                if best.is_some_and(|b| b > idx) {
                    break;
                }
                if self.array_search_work == 0 {
                    break;
                }
                self.array_search_work -= 1;
                let (r0, c0, r1, c1) = self.array_formulas[idx].0;
                if row >= r0 && row <= r1 && col >= c0 && col <= c1 {
                    best = Some(idx);
                    break;
                }
            }
            if self.array_search_work == 0 {
                break;
            }
        }
        best.map(|idx| self.array_formulas[idx].1.clone())
            .unwrap_or_default()
    }

    fn register_array_formula(&mut self, array_ref: SheetRange, formula: &str) {
        let (r0, c0, r1, c1) = array_ref;
        let entry_cost = formula.len().saturating_add(48);
        if (r0 == r1 && c0 == c1)
            || self.array_formulas.len() >= crate::limits::MAX_ARRAY_FORMULAS_PER_SHEET
            || entry_cost > self.formula_table_bytes_remaining
        {
            return;
        }
        self.formula_table_bytes_remaining -= entry_cost;
        let idx = self.array_formulas.len();
        self.array_formulas.push((array_ref, formula.to_owned()));
        self.array_min_row = self.array_min_row.min(r0);
        self.array_max_row = self.array_max_row.max(r1);
        let rb0 = r0 >> 6;
        let rb1 = r1 >> 6;
        let cb0 = u32::from(c0 >> 6);
        let cb1 = u32::from(c1 >> 6);
        let tiles = (rb1.saturating_sub(rb0).saturating_add(1) as usize)
            .saturating_mul(cb1.saturating_sub(cb0).saturating_add(1) as usize);
        let cols = usize::from(c1.saturating_sub(c0)).saturating_add(1);
        if tiles <= 256 && self.array_block_entries.saturating_add(tiles) <= 262_144 {
            for rb in rb0..=rb1 {
                let row_bits = rb << 10;
                for cb in cb0..=cb1 {
                    self.array_blocks
                        .entry(row_bits | cb)
                        .or_default()
                        .push(idx);
                }
            }
            self.array_block_entries += tiles;
        } else if cols <= 64 && self.large_col_entries.saturating_add(cols) <= 65_536 {
            for c in c0..=c1 {
                self.array_blocks
                    .entry(COL_BUCKET_TAG | u32::from(c))
                    .or_default()
                    .push(idx);
            }
            self.large_col_entries += cols;
        } else if self.huge_arrays.len() < 256 {
            self.huge_arrays.push(idx);
        }
    }
}

/// Streaming XML reader for one `.xlsx` worksheet part.
pub(crate) struct XlsxSheetCellsReader<'a, R: Read + Seek> {
    reader: Reader<BufReader<BudgetedRead<'a, ZipFile<'a, R>>>>,
    buf: Vec<u8>,
    meta: &'a XlsxWorkbookMeta,
    date1904: bool,
    state: XlsxStreamState,
}

impl<'a, R: Read + Seek> XlsxSheetCellsReader<'a, R> {
    pub(crate) fn new(
        stream: BudgetedRead<'a, ZipFile<'a, R>>,
        meta: &'a XlsxWorkbookMeta,
        date1904: bool,
    ) -> Self {
        let reader = Reader::from_reader(BufReader::with_capacity(STREAM_BUF_CAPACITY, stream));
        Self {
            reader,
            buf: Vec::with_capacity(1024),
            meta,
            date1904,
            state: XlsxStreamState::new(),
        }
    }

    pub(crate) fn next_cell(&mut self) -> Result<Option<StreamCell<'a>>> {
        if self.state.done {
            return Ok(None);
        }
        loop {
            self.buf.clear();
            let event = match self.reader.read_event_into(&mut self.buf) {
                Ok(event) => event,
                Err(quick_xml::Error::Io(_)) => {
                    self.state.done = true;
                    if self.reader.get_ref().get_ref().budget_exceeded() {
                        return Err(Error::Zip("workbook inflated size limit exceeded"));
                    }
                    return Err(Error::Zip("ZIP package entry could not be inflated"));
                }
                Err(_) => {
                    self.state.done = true;
                    return Ok(None);
                }
            };
            match event {
                Event::Eof => {
                    self.state.done = true;
                    return Ok(None);
                }
                Event::Start(e) => match local(e.name().as_ref()) {
                    b"sheetData" => {
                        self.state.saw_sheet_data = true;
                    }
                    b"row" => {
                        if !self.state.handle_row_attrs(&e) {
                            self.state.done = true;
                            return Err(Error::Xml("xml has too many entity references"));
                        }
                    }
                    b"c" => {
                        if !self.state.handle_cell_start(&e, false) {
                            self.state.done = true;
                            return Err(Error::Xml("xml has too many entity references"));
                        }
                    }
                    b"v" => {
                        self.state.in_v = true;
                        self.state.in_f = false;
                    }
                    b"f" => {
                        self.state.in_f = true;
                        if !self.state.handle_formula_attrs(&e) {
                            self.state.done = true;
                            return Err(Error::Xml("xml has too many entity references"));
                        }
                    }
                    b"rPh" => {
                        self.state.in_rph = true;
                    }
                    b"t" => {
                        self.state.in_is_t = true;
                        self.state.inline_text_element.clear();
                        if !self.state.in_rph {
                            self.state.inline_text_seen = true;
                        }
                    }
                    _ => {}
                },
                Event::Empty(e) => match local(e.name().as_ref()) {
                    b"sheetData" => {
                        self.state.done = true;
                        return Ok(None);
                    }
                    b"row" => {
                        if !self.state.handle_row_attrs(&e) {
                            self.state.done = true;
                            return Err(Error::Xml("xml has too many entity references"));
                        }
                    }
                    b"c" => {
                        if !self.state.handle_cell_start(&e, true) {
                            self.state.done = true;
                            return Err(Error::Xml("xml has too many entity references"));
                        }
                    }
                    b"f" => {
                        if !self.state.handle_formula_attrs(&e) {
                            self.state.done = true;
                            return Err(Error::Xml("xml has too many entity references"));
                        }
                        self.state.in_f = false;
                    }
                    b"t" if !self.state.in_rph => {
                        self.state.inline_text_seen = true;
                    }
                    _ => {}
                },
                Event::Text(t) => {
                    if self.state.in_v {
                        if matches!(
                            self.state.ctype,
                            CellType::FormulaString | CellType::InlineString
                        ) {
                            push_bounded(
                                &mut self.state.value,
                                &t.xml10_content(),
                                crate::limits::MAX_CELL_TEXT_BYTES,
                            );
                        } else {
                            push_bounded(
                                &mut self.state.value,
                                t.as_ref(),
                                crate::limits::MAX_CELL_TEXT_BYTES,
                            );
                        }
                    } else if self.state.in_f {
                        push_bounded(
                            &mut self.state.formula,
                            t.as_ref(),
                            crate::limits::MAX_CELL_TEXT_BYTES,
                        );
                    } else if self.state.in_is_t && !self.state.in_rph {
                        push_bounded(
                            &mut self.state.inline_text_element,
                            &t.xml10_content(),
                            crate::limits::MAX_CELL_TEXT_BYTES,
                        );
                    }
                }
                Event::GeneralRef(reference) => {
                    if !consume_general_refs(&mut self.state.remaining_refs, 1) {
                        self.state.done = true;
                        return Err(Error::Xml("xml has too many entity references"));
                    }
                    with_general_ref_text(&reference, |text| {
                        if self.state.in_f {
                            push_bounded(
                                &mut self.state.formula,
                                text,
                                crate::limits::MAX_CELL_TEXT_BYTES,
                            );
                        } else if self.state.in_v {
                            push_bounded(
                                &mut self.state.value,
                                text,
                                crate::limits::MAX_CELL_TEXT_BYTES,
                            );
                        } else if self.state.in_is_t && !self.state.in_rph {
                            push_bounded(
                                &mut self.state.inline_text_element,
                                text,
                                crate::limits::MAX_CELL_TEXT_BYTES,
                            );
                        }
                    });
                }
                Event::CData(t) => {
                    if self.state.in_v {
                        if matches!(
                            self.state.ctype,
                            CellType::FormulaString | CellType::InlineString
                        ) {
                            push_bounded(
                                &mut self.state.value,
                                &t.xml10_content(),
                                crate::limits::MAX_CELL_TEXT_BYTES,
                            );
                        } else {
                            push_bounded(
                                &mut self.state.value,
                                t.as_ref(),
                                crate::limits::MAX_CELL_TEXT_BYTES,
                            );
                        }
                    } else if self.state.in_is_t && !self.state.in_rph {
                        push_bounded(
                            &mut self.state.inline_text_element,
                            &t.xml10_content(),
                            crate::limits::MAX_CELL_TEXT_BYTES,
                        );
                    }
                }
                Event::End(e) => match local(e.name().as_ref()) {
                    b"v" => self.state.in_v = false,
                    b"f" => self.state.in_f = false,
                    b"rPh" => self.state.in_rph = false,
                    b"t" => {
                        if self.state.in_is_t && !self.state.in_rph {
                            let decoded = crate::xstring::decode(&self.state.inline_text_element);
                            push_bounded(
                                &mut self.state.inline_value,
                                &decoded,
                                crate::limits::MAX_CELL_TEXT_BYTES,
                            );
                        }
                        self.state.in_is_t = false;
                    }
                    b"c" => {
                        if let Some(cell) = self.state.finish_cell(self.meta, self.date1904) {
                            return Ok(Some(cell));
                        }
                    }
                    b"sheetData" if self.state.saw_sheet_data => {
                        // All worksheet cells live inside `<sheetData>` (ECMA-376
                        // §18.3.1.99); stop here so trailing metadata XML is not
                        // needlessly inflated or parsed.
                        self.state.done = true;
                        return Ok(None);
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }
}
