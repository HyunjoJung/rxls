//! Streaming `.xlsb` (BIFF12) workbook metadata and worksheet cell reader.

use std::borrow::Cow;
use std::collections::HashSet;
use std::io::{self, BufReader, Read, Seek};

use zip::read::ZipFile;

use crate::xlsb::{
    canonical_part_name, decompile_brt_formula_source, load_external_defined_names,
    parse_brt_formula_definition, parse_brt_parsed_formula, parse_shared_strings_plain,
    parse_styles, parse_workbook_bounded, part_with_budget, u32le, wide_string, xlsb_sheet_type,
    BrtFormulaDefinitions, XlsbTheme, BRT_ARR_FMLA, BRT_CELL_BOOL, BRT_CELL_ERROR, BRT_CELL_ISST,
    BRT_CELL_REAL, BRT_CELL_RK, BRT_CELL_ST, BRT_FMLA_BOOL, BRT_FMLA_ERROR, BRT_FMLA_NUM,
    BRT_FMLA_STRING, BRT_ROW_HDR, BRT_SHR_FMLA, MAX_XLSB_COL_INDEX, MAX_XLSB_FORMULA_DEFS,
    MAX_XLSB_ROW_INDEX,
};
use crate::ziputil::{BudgetedRead, ZipInflateBudget};
use crate::{rk_to_f64, Error, OpenOptions, Result, SheetMetadata, SheetType, SheetVisible};

use super::{intern_error_code, SheetEntry, StreamCell, StreamNumberFormats, StreamValue};

const STREAM_BUF_CAPACITY: usize = 64 * 1024;
/// Maximum payload bytes materialized into memory for a single BIFF12 cell or
/// formula-definition record. Unknown/non-cell records are skipped in fixed
/// 4 KiB chunks without allocating.
const MAX_XLSB_CELL_RECORD_BYTES: usize = 16 << 20;
const MAX_XLSB_FORMULA_DEF_BYTES: usize = 16 << 20;

pub(crate) struct XlsbWorkbookMeta {
    pub(crate) shared: Vec<String>,
    pub(crate) formats: StreamNumberFormats,
    pub(crate) formula_sheet_names: Vec<String>,
    pub(crate) extern_sheets: Vec<crate::ptg::ExternSheet>,
    pub(crate) external_names: Vec<Vec<String>>,
    pub(crate) formula_names: Vec<String>,
}

pub(crate) fn open_xlsb_meta<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    inflate_budget: &mut ZipInflateBudget,
    options: &OpenOptions,
) -> Result<(bool, Vec<SheetMetadata>, Vec<SheetEntry>, XlsbWorkbookMeta)> {
    let mut wb_budget = crate::limits::WorkbookBudget::from_options(options);

    let shared = part_with_budget(zip, "xl/sharedStrings.bin", inflate_budget)
        .map(|b| parse_shared_strings_plain(&b))
        .unwrap_or_default();
    let workbook_rels_xml =
        crate::xlsx::part_str_with_budget(zip, "xl/_rels/workbook.bin.rels", inflate_budget)
            .unwrap_or_default();
    let workbook_relationships = crate::xlsx::parse_ooxml_relationships(&workbook_rels_xml);
    let styles = part_with_budget(zip, "xl/styles.bin", inflate_budget)
        .map(|b| parse_styles(&b, &XlsbTheme::default()))
        .unwrap_or_default();
    let formats = StreamNumberFormats {
        xf_numfmt: styles.xf_numfmt,
        custom: styles.custom,
    };

    let workbook_bin =
        part_with_budget(zip, "xl/workbook.bin", inflate_budget).ok_or(Error::MissingWorkbook)?;
    let external_names = load_external_defined_names(
        zip,
        &workbook_bin,
        workbook_relationships.as_deref().unwrap_or(&[]),
        inflate_budget,
    );
    let (names, date1904, _, _, _, _, extern_sheets, formula_names, _) = parse_workbook_bounded(
        &workbook_bin,
        &external_names,
        &mut wb_budget,
        options.sheet_limit(),
    );
    if names.len() > options.sheet_limit() {
        return Err(Error::Zip("workbook has too many sheets"));
    }

    let formula_sheet_names: Vec<String> = names.iter().map(|(name, _, _)| name.clone()).collect();
    let mut seen_sheet_parts = HashSet::new();
    let mut sheets = Vec::with_capacity(names.len());
    let mut sheet_entries = Vec::with_capacity(names.len());
    for (name, rid, hs_state) in names {
        let relationship = workbook_relationships
            .as_deref()
            .and_then(|rels| rels.iter().find(|rel| rel.id == rid));
        let path = relationship
            .filter(|rel| !rel.external)
            .and_then(|rel| {
                crate::xlsx::resolve_internal_relationship_part("xl/workbook.bin", &rel.target)
            })
            .unwrap_or_default();
        let sheet_type = relationship
            .filter(|rel| {
                !rel.external
                    && crate::xlsx::resolve_internal_relationship_part(
                        "xl/workbook.bin",
                        &rel.target,
                    )
                    .is_some()
            })
            .map_or(SheetType::Vba, |rel| {
                xlsb_sheet_type(&rid, hs_state, rel.rel_type.as_deref())
            });
        let is_worksheet = sheet_type == SheetType::WorkSheet;
        if is_worksheet && !path.is_empty() {
            let canonical = canonical_part_name(&path).to_ascii_lowercase();
            if !seen_sheet_parts.insert(canonical) {
                return Err(Error::Zip("duplicate worksheet part reference"));
            }
        }
        let visible = match hs_state {
            1 => SheetVisible::Hidden,
            2 => SheetVisible::VeryHidden,
            _ => SheetVisible::Visible,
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
        XlsbWorkbookMeta {
            shared,
            formats,
            formula_sheet_names,
            extern_sheets,
            external_names,
            formula_names,
        },
    ))
}

#[inline]
fn is_handled_record(rt: u32) -> bool {
    matches!(
        rt,
        BRT_ROW_HDR
            | BRT_CELL_RK
            | BRT_CELL_ERROR
            | BRT_CELL_BOOL
            | BRT_CELL_REAL
            | BRT_CELL_ST
            | BRT_CELL_ISST
            | BRT_FMLA_STRING
            | BRT_FMLA_NUM
            | BRT_FMLA_BOOL
            | BRT_FMLA_ERROR
            | BRT_ARR_FMLA
            | BRT_SHR_FMLA
    )
}

/// Streaming BIFF12 record reader for one `.xlsb` worksheet part.
pub(crate) struct XlsbSheetCellsReader<'a, R: Read + Seek> {
    reader: BufReader<BudgetedRead<'a, ZipFile<'a, R>>>,
    payload: Vec<u8>,
    meta: &'a XlsbWorkbookMeta,
    date1904: bool,
    done: bool,
    cur_row: Option<u32>,
    last_formula_cell: Option<(u32, u16)>,
    formula_definitions: BrtFormulaDefinitions,
    formula_def_bytes_remaining: usize,
    formula_work_remaining: usize,
    /// One-cell lookahead buffer so a `BrtArrFmla` / `BrtShrFmla` immediately
    /// following its anchor `BrtFmla*` cell upgrades the anchor cell before it
    /// is yielded, matching DOM `Workbook::open` parity with `O(1)` memory.
    pending_anchor: Option<StreamCell<'a>>,
    queued_cell: Option<StreamCell<'a>>,
}

impl<'a, R: Read + Seek> XlsbSheetCellsReader<'a, R> {
    pub(crate) fn new(
        stream: BudgetedRead<'a, ZipFile<'a, R>>,
        meta: &'a XlsbWorkbookMeta,
        date1904: bool,
    ) -> Self {
        Self {
            reader: BufReader::with_capacity(STREAM_BUF_CAPACITY, stream),
            payload: Vec::with_capacity(256),
            meta,
            date1904,
            done: false,
            cur_row: None,
            last_formula_cell: None,
            formula_definitions: BrtFormulaDefinitions::new(),
            formula_def_bytes_remaining: MAX_XLSB_FORMULA_DEF_BYTES,
            formula_work_remaining: crate::limits::MAX_WORKBOOK_FORMULA_DECOMPILE_BYTES,
            pending_anchor: None,
            queued_cell: None,
        }
    }

    pub(crate) fn next_cell(&mut self) -> Result<Option<StreamCell<'a>>> {
        if let Some(cell) = self.queued_cell.take() {
            return Ok(Some(cell));
        }
        if self.done {
            return Ok(self.pending_anchor.take());
        }
        loop {
            let Some((rt, sz)) = self.read_record_header()? else {
                self.done = true;
                return Ok(self.pending_anchor.take());
            };
            if !is_handled_record(rt) || sz > MAX_XLSB_CELL_RECORD_BYTES {
                self.skip_bytes(sz)?;
                continue;
            }
            if !self.read_payload(sz)? {
                self.done = true;
                return Ok(self.pending_anchor.take());
            }

            match rt {
                BRT_ROW_HDR => {
                    self.cur_row = u32le(&self.payload, 0).filter(|row| *row <= MAX_XLSB_ROW_INDEX);
                    if let Some(pending) = self.pending_anchor.take() {
                        return Ok(Some(pending));
                    }
                }
                BRT_ARR_FMLA | BRT_SHR_FMLA => {
                    if let Some(def) =
                        parse_brt_formula_definition(rt, &self.payload, self.last_formula_cell)
                    {
                        let def_cost = def
                            .rgce
                            .len()
                            .saturating_add(def.rgb_extra.len())
                            .saturating_add(64);
                        if self.formula_definitions.len() < MAX_XLSB_FORMULA_DEFS
                            && def_cost <= self.formula_def_bytes_remaining
                        {
                            self.formula_def_bytes_remaining -= def_cost;
                            self.formula_definitions.insert(def.anchor, def.clone());
                        }
                        if let Some(mut pending) = self.pending_anchor.take() {
                            if (pending.row(), pending.col()) == def.anchor {
                                self.apply_formula_def_to_cell(&def, &mut pending);
                            }
                            return Ok(Some(pending));
                        }
                    } else if let Some(pending) = self.pending_anchor.take() {
                        return Ok(Some(pending));
                    }
                }
                _ => {
                    let Some(row) = self.cur_row else {
                        continue;
                    };
                    let Some(col_u32) = u32le(&self.payload, 0) else {
                        continue;
                    };
                    if col_u32 > MAX_XLSB_COL_INDEX {
                        continue;
                    }
                    let Ok(col) = u16::try_from(col_u32) else {
                        continue;
                    };
                    let style_idx = (u32le(&self.payload, 4).unwrap_or(0) & 0x00FF_FFFF) as usize;
                    let is_formula = matches!(
                        rt,
                        BRT_FMLA_NUM | BRT_FMLA_STRING | BRT_FMLA_BOOL | BRT_FMLA_ERROR
                    );
                    if is_formula {
                        self.last_formula_cell = Some((row, col));
                    }

                    let Some((cell, needs_lookahead)) =
                        self.decode_cell_record(rt, row, col, style_idx)
                    else {
                        continue;
                    };

                    if let Some(prev) = self.pending_anchor.take() {
                        if needs_lookahead {
                            self.pending_anchor = Some(cell);
                        } else {
                            self.queued_cell = Some(cell);
                        }
                        return Ok(Some(prev));
                    }

                    if needs_lookahead {
                        self.pending_anchor = Some(cell);
                    } else {
                        return Ok(Some(cell));
                    }
                }
            }
        }
    }

    fn read_var(&mut self, max_bytes: usize, eof_ok_on_first: bool) -> Result<Option<u32>> {
        let mut val: u32 = 0;
        let mut byte = [0u8; 1];
        for i in 0..max_bytes {
            let n = loop {
                match self.reader.read(&mut byte) {
                    Ok(n) => break n,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => return Err(self.map_io_err()),
                }
            };
            if n == 0 {
                if i == 0 && eof_ok_on_first {
                    return Ok(None);
                }
                return Ok(None);
            }
            val |= u32::from(byte[0] & 0x7F) << (7 * i);
            if byte[0] & 0x80 == 0 {
                return Ok(Some(val));
            }
        }
        Ok(Some(val))
    }

    fn read_record_header(&mut self) -> Result<Option<(u32, usize)>> {
        let Some(rt) = self.read_var(2, true)? else {
            return Ok(None);
        };
        let Some(sz) = self.read_var(4, false)? else {
            return Ok(None);
        };
        Ok(Some((rt, sz as usize)))
    }

    fn read_payload(&mut self, sz: usize) -> Result<bool> {
        self.payload.clear();
        if sz == 0 {
            return Ok(true);
        }
        self.payload.resize(sz, 0);
        let mut filled = 0usize;
        while filled < sz {
            match self.reader.read(&mut self.payload[filled..]) {
                Ok(0) => {
                    self.payload.truncate(filled);
                    return Ok(false);
                }
                Ok(n) => filled += n,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(self.map_io_err()),
            }
        }
        Ok(true)
    }

    fn skip_bytes(&mut self, mut remaining: usize) -> Result<()> {
        let mut scratch = [0u8; 4096];
        while remaining > 0 {
            let chunk = remaining.min(scratch.len());
            match self.reader.read(&mut scratch[..chunk]) {
                Ok(0) => {
                    self.done = true;
                    return Ok(());
                }
                Ok(n) => remaining -= n,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(self.map_io_err()),
            }
        }
        Ok(())
    }

    fn map_io_err(&mut self) -> Error {
        self.done = true;
        self.pending_anchor = None;
        self.queued_cell = None;
        if self.reader.get_ref().budget_exceeded() {
            Error::Zip("workbook inflated size limit exceeded")
        } else {
            Error::Zip("ZIP package entry could not be inflated")
        }
    }

    fn charge_formula_work(&mut self, bytes: usize) -> bool {
        if bytes > self.formula_work_remaining {
            self.formula_work_remaining = 0;
            false
        } else {
            self.formula_work_remaining -= bytes;
            true
        }
    }

    fn number_value(&self, f: f64, style_idx: usize) -> StreamValue<'a> {
        let is_date = self.meta.formats.custom_format(style_idx).is_some()
            && self.meta.formats.kind(style_idx).is_datetime()
            || (!matches!(self.meta.formats.format_id(style_idx), 0 | 49)
                && self.meta.formats.kind(style_idx).is_datetime());
        if is_date {
            StreamValue::Date(f)
        } else {
            StreamValue::Number(f)
        }
    }

    fn wrap_fmla(
        &mut self,
        value_end: usize,
        row: u32,
        col: u16,
        cached: StreamValue<'a>,
    ) -> (StreamValue<'a>, bool) {
        if self.formula_work_remaining == 0 {
            return (cached, false);
        }
        let Some((rgce, rgb_extra)) =
            parse_brt_parsed_formula(&self.payload, value_end.saturating_add(2))
        else {
            return (cached, false);
        };
        let context = crate::ptg::Context {
            biff12: true,
            biff5: false,
            name_formula: false,
            base_row: row,
            base_col: col,
            sheet_names: &self.meta.formula_sheet_names,
            extern_sheets: &self.meta.extern_sheets,
            external_names: &self.meta.external_names,
            defined_names: &self.meta.formula_names,
        };
        let (formula, work_cost) =
            decompile_brt_formula_source(rgce, rgb_extra, &context, &self.formula_definitions);
        if work_cost == 0 && crate::ptg::exp_anchor(rgce, rgb_extra, true) == Some((row, col)) {
            // Unresolved self-anchored PtgExp: the matching BrtArrFmla or
            // BrtShrFmla record typically follows immediately.
            return (cached, true);
        }
        if !self.charge_formula_work(work_cost) {
            return (cached, false);
        }
        match formula {
            Some(f) if !f.is_empty() => (
                StreamValue::Formula {
                    formula: f,
                    cached: Box::new(cached),
                },
                false,
            ),
            _ => (cached, false),
        }
    }

    fn apply_formula_def_to_cell(
        &mut self,
        definition: &crate::xlsb::BrtFormulaDefinition,
        cell: &mut StreamCell<'a>,
    ) {
        if self.formula_work_remaining == 0 {
            return;
        }
        let context = crate::ptg::Context {
            biff12: true,
            biff5: false,
            name_formula: false,
            base_row: definition.anchor.0,
            base_col: definition.anchor.1,
            sheet_names: &self.meta.formula_sheet_names,
            extern_sheets: &self.meta.extern_sheets,
            external_names: &self.meta.external_names,
            defined_names: &self.meta.formula_names,
        };
        let (formula, _, work_bytes) = crate::ptg::decompile_parsed_with_meta(
            &definition.rgce,
            &definition.rgb_extra,
            &context,
        );
        let work_cost = work_bytes
            .max(formula.len())
            .max(definition.rgce.len())
            .max(16);
        if !self.charge_formula_work(work_cost) || formula.is_empty() {
            return;
        }
        let row = cell.row();
        let col = cell.col();
        let style_idx = cell.style_idx;
        let prev = std::mem::replace(
            cell,
            StreamCell::new(
                row,
                col,
                StreamValue::Bool(false),
                style_idx,
                &self.meta.formats,
                self.date1904,
                None,
            ),
        );
        let prev_val = prev.into_value();
        let updated = match prev_val {
            StreamValue::Formula { cached, .. } => StreamValue::Formula { formula, cached },
            cached => StreamValue::Formula {
                formula,
                cached: Box::new(cached),
            },
        };
        *cell = StreamCell::new(
            row,
            col,
            updated,
            style_idx,
            &self.meta.formats,
            self.date1904,
            None,
        );
    }

    fn decode_cell_record(
        &mut self,
        rt: u32,
        row: u32,
        col: u16,
        style_idx: usize,
    ) -> Option<(StreamCell<'a>, bool)> {
        let (value, needs_lookahead) = match rt {
            BRT_CELL_REAL => {
                let bytes: [u8; 8] = self.payload.get(8..16)?.try_into().ok()?;
                (
                    self.number_value(f64::from_le_bytes(bytes), style_idx),
                    false,
                )
            }
            BRT_FMLA_NUM => {
                let bytes: [u8; 8] = self.payload.get(8..16)?.try_into().ok()?;
                let cached = self.number_value(f64::from_le_bytes(bytes), style_idx);
                self.wrap_fmla(16, row, col, cached)
            }
            BRT_CELL_RK => {
                let rk = u32le(&self.payload, 8)?;
                (self.number_value(rk_to_f64(rk), style_idx), false)
            }
            BRT_CELL_ISST => {
                let isst = u32le(&self.payload, 8)? as usize;
                let s = self.meta.shared.get(isst)?;
                (StreamValue::Text(Cow::Borrowed(s.as_str())), false)
            }
            BRT_CELL_ST => {
                let (s, _) = wide_string(&self.payload, 8)?;
                let s = crate::limits::truncate_utf8(s, crate::limits::MAX_CELL_TEXT_BYTES);
                (StreamValue::Text(Cow::Owned(s)), false)
            }
            BRT_FMLA_STRING => {
                let (s, used) = wide_string(&self.payload, 8)?;
                let s = crate::limits::truncate_utf8(s, crate::limits::MAX_CELL_TEXT_BYTES);
                self.wrap_fmla(8 + used, row, col, StreamValue::Text(Cow::Owned(s)))
            }
            BRT_CELL_BOOL => {
                let b = self.payload.get(8).copied().unwrap_or(0) != 0;
                (StreamValue::Bool(b), false)
            }
            BRT_FMLA_BOOL => {
                let b = self.payload.get(8).copied().unwrap_or(0) != 0;
                self.wrap_fmla(9, row, col, StreamValue::Bool(b))
            }
            BRT_CELL_ERROR => {
                let code = crate::error_code(self.payload.get(8).copied().unwrap_or(0));
                (StreamValue::Error(intern_error_code(code)), false)
            }
            BRT_FMLA_ERROR => {
                let code = crate::error_code(self.payload.get(8).copied().unwrap_or(0));
                self.wrap_fmla(9, row, col, StreamValue::Error(intern_error_code(code)))
            }
            _ => return None,
        };
        Some((
            StreamCell::new(
                row,
                col,
                value,
                style_idx,
                &self.meta.formats,
                self.date1904,
                None,
            ),
            needs_lookahead,
        ))
    }
}
