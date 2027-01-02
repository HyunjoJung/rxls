//! Lazy workbook loading and constant-memory cell streaming for `.xlsx` and
//! `.xlsb` packages.
//!
//! [`WorkbookReader`] parses only workbook-level metadata (sheet list,
//! relationships, number formats, and shared strings) when opened, without
//! inflating or parsing any worksheet parts. Calling
//! [`WorkbookReader::worksheet_cells`] or [`WorkbookReader::worksheet_cells_at`]
//! streams cells directly from that single worksheet ZIP entry with `O(1)`
//! retained cell memory, making multi-million-cell files and selective
//! single-sheet or prefix reads fast and bounded while enforcing the same ZIP,
//! XML entity, formula, and text-length security limits as [`crate::Workbook::open`].

#[cfg(feature = "xlsb")]
mod xlsb;
mod xlsx;

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::io::{Cursor, Read, Seek};

use crate::{Cell, Error, OpenOptions, Result, SheetMetadata, SheetType};

/// Number-format table extracted from `styles.xml` / `styles.bin` for on-demand
/// cell display formatting and date classification.
#[derive(Debug, Default)]
pub(crate) struct StreamNumberFormats {
    pub(crate) xf_numfmt: Vec<u16>,
    xf_kind: Vec<crate::format::Kind>,
    xf_compiled_custom: Vec<Option<u32>>,
    compiled_custom_slots: Vec<crate::format::CompiledCustomFormat>,
    has_text_section: bool,
}

impl StreamNumberFormats {
    /// Build a dense, pre-compiled streaming number-format lookup table from
    /// per-XF format IDs and custom format-code strings.
    pub(crate) fn from_parts(xf_numfmt: Vec<u16>, custom: HashMap<u16, String>) -> Self {
        let mut id_to_slot: HashMap<u16, u32> = HashMap::with_capacity(custom.len());
        let mut compiled_custom_slots = Vec::with_capacity(custom.len());
        let mut has_text_section = false;
        for (id, code) in &custom {
            let compiled = crate::format::CompiledCustomFormat::compile(code);
            if compiled
                .compiled
                .as_ref()
                .is_some_and(crate::format::CompiledNumberFormat::has_text_section)
            {
                has_text_section = true;
            }
            if let Ok(slot) = u32::try_from(compiled_custom_slots.len()) {
                id_to_slot.insert(*id, slot);
                compiled_custom_slots.push(compiled);
            }
        }
        let mut xf_compiled_custom = Vec::with_capacity(xf_numfmt.len());
        let mut xf_kind = Vec::with_capacity(xf_numfmt.len());
        for &numfmt_id in &xf_numfmt {
            let slot = id_to_slot.get(&numfmt_id).copied();
            let kind = match slot {
                Some(slot) => compiled_custom_slots[slot as usize].kind,
                None => crate::format::classify(numfmt_id, None),
            };
            xf_compiled_custom.push(slot);
            xf_kind.push(kind);
        }
        Self {
            xf_numfmt,
            xf_kind,
            xf_compiled_custom,
            compiled_custom_slots,
            has_text_section,
        }
    }

    #[inline]
    pub(crate) fn format_id(&self, style_idx: usize) -> u16 {
        self.xf_numfmt.get(style_idx).copied().unwrap_or(0)
    }

    #[inline]
    pub(crate) fn compiled_custom(
        &self,
        style_idx: usize,
    ) -> Option<&crate::format::CompiledCustomFormat> {
        let slot = self.xf_compiled_custom.get(style_idx).copied().flatten()?;
        self.compiled_custom_slots.get(slot as usize)
    }

    #[inline]
    pub(crate) fn has_custom_format(&self, style_idx: usize) -> bool {
        self.xf_compiled_custom
            .get(style_idx)
            .copied()
            .flatten()
            .is_some()
    }

    #[inline]
    pub(crate) fn kind(&self, style_idx: usize) -> crate::format::Kind {
        self.xf_kind
            .get(style_idx)
            .copied()
            .unwrap_or(crate::format::Kind::Plain)
    }

    #[inline]
    pub(crate) fn is_datetime(&self, style_idx: usize) -> bool {
        self.kind(style_idx).is_datetime()
    }

    pub(crate) fn format_numeric(
        &self,
        value: f64,
        style_idx: usize,
        date1904: bool,
    ) -> Cow<'static, str> {
        if let Some(compiled) = self.compiled_custom(style_idx) {
            if compiled.is_bare_general() && value.to_bits() != (-0.0_f64).to_bits() {
                return format_general_cow(value);
            }
            Cow::Owned(compiled.render_number(value, date1904))
        } else {
            let fmt_id = self.format_id(style_idx);
            if crate::format::is_plain_general_builtin(fmt_id) {
                format_general_cow(value)
            } else {
                Cow::Owned(crate::format::render_indexed(value, fmt_id, date1904))
            }
        }
    }

    #[inline]
    pub(crate) fn format_text<'s>(&self, text: &'s str, style_idx: usize) -> Cow<'s, str> {
        if !self.has_text_section {
            return Cow::Borrowed(text);
        }
        match self
            .compiled_custom(style_idx)
            .and_then(|compiled| compiled.render_text(text))
        {
            Some(rendered) => Cow::Owned(rendered),
            None => Cow::Borrowed(text),
        }
    }
}

/// Typed value yielded by [`SheetCellsReader`], borrowing shared strings and
/// standard error codes without per-cell heap allocation.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum StreamValue<'a> {
    /// Text cell value (borrowed directly from the shared-string table when
    /// backed by an SST entry).
    Text(Cow<'a, str>),
    /// Numeric cell value.
    Number(f64),
    /// Excel serial date/time value (number with a date/time number format or
    /// ISO-8601 `t="d"` cell).
    Date(f64),
    /// Boolean cell value.
    Bool(bool),
    /// Excel error code such as `#REF!` or `#N/A`.
    Error(Cow<'a, str>),
    /// Formula cell with its formula expression (without leading `=`) and
    /// cached result value.
    #[non_exhaustive]
    Formula {
        /// Formula source text without a leading `=`.
        formula: String,
        /// Cached result value stored in the worksheet.
        cached: Box<StreamValue<'a>>,
    },
}

impl<'a> StreamValue<'a> {
    /// Return the underlying text slice for [`StreamValue::Text`] (or a formula
    /// whose cached value is text).
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text.as_ref()),
            Self::Formula { cached, .. } => cached.as_str(),
            _ => None,
        }
    }

    /// Return the underlying `f64` for [`StreamValue::Number`] or
    /// [`StreamValue::Date`] (or a formula whose cached value is numeric/date).
    #[must_use]
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(value) | Self::Date(value) => Some(*value),
            Self::Formula { cached, .. } => cached.as_f64(),
            _ => None,
        }
    }

    /// Return the underlying boolean for [`StreamValue::Bool`] (or a formula
    /// whose cached value is boolean).
    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            Self::Formula { cached, .. } => cached.as_bool(),
            _ => None,
        }
    }

    /// Return the formula expression if this is a [`StreamValue::Formula`].
    #[must_use]
    pub fn formula(&self) -> Option<&str> {
        match self {
            Self::Formula { formula, .. } => Some(formula.as_str()),
            _ => None,
        }
    }

    /// Convert this borrowed/streaming value into an owned [`Cell`].
    #[must_use]
    pub fn into_cell(self) -> Cell {
        match self {
            Self::Text(text) => Cell::Text(text.into_owned()),
            Self::Number(value) => Cell::Number(value),
            Self::Date(serial) => Cell::Date(serial),
            Self::Bool(value) => Cell::Bool(value),
            Self::Error(code) => Cell::Error(code.into_owned()),
            Self::Formula { formula, cached } => Cell::Formula {
                formula,
                cached: Box::new(cached.into_cell()),
            },
        }
    }

    /// Clone this streaming value into an owned [`Cell`].
    #[must_use]
    pub fn to_cell(&self) -> Cell {
        match self {
            Self::Text(text) => Cell::Text(text.as_ref().to_owned()),
            Self::Number(value) => Cell::Number(*value),
            Self::Date(serial) => Cell::Date(*serial),
            Self::Bool(value) => Cell::Bool(*value),
            Self::Error(code) => Cell::Error(code.as_ref().to_owned()),
            Self::Formula { formula, cached } => Cell::Formula {
                formula: formula.clone(),
                cached: Box::new(cached.to_cell()),
            },
        }
    }
}

/// One cell streamed from a worksheet via [`SheetCellsReader`].
#[derive(Clone)]
pub struct StreamCell<'a> {
    row: u32,
    col: u16,
    value: StreamValue<'a>,
    style_idx: usize,
    formats: &'a StreamNumberFormats,
    date1904: bool,
    explicit_display: Option<String>,
}

impl fmt::Debug for StreamCell<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamCell")
            .field("row", &self.row)
            .field("col", &self.col)
            .field("value", &self.value)
            .finish()
    }
}

impl PartialEq for StreamCell<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.row == other.row && self.col == other.col && self.value == other.value
    }
}

impl<'a> StreamCell<'a> {
    #[inline]
    pub(crate) fn new(
        row: u32,
        col: u16,
        value: StreamValue<'a>,
        style_idx: usize,
        formats: &'a StreamNumberFormats,
        date1904: bool,
        explicit_display: Option<String>,
    ) -> Self {
        Self {
            row,
            col,
            value,
            style_idx,
            formats,
            date1904,
            explicit_display,
        }
    }

    /// Zero-based row index.
    #[inline]
    #[must_use]
    pub fn row(&self) -> u32 {
        self.row
    }

    /// Zero-based column index.
    #[inline]
    #[must_use]
    pub fn col(&self) -> u16 {
        self.col
    }

    /// Borrowed typed value of this cell.
    #[inline]
    #[must_use]
    pub fn value(&self) -> &StreamValue<'a> {
        &self.value
    }

    /// Consume this cell and return its typed [`StreamValue`].
    #[inline]
    #[must_use]
    pub fn into_value(self) -> StreamValue<'a> {
        self.value
    }

    /// Consume this cell and convert its value into an owned [`Cell`].
    #[inline]
    #[must_use]
    pub fn into_cell(self) -> Cell {
        self.value.into_cell()
    }

    /// Format this cell's value as Excel displays it, applying the workbook's
    /// number format and date epoch on demand.
    ///
    /// Plain text, boolean, and error values borrow without allocating; numbers,
    /// dates, and custom text formats render lazily on call.
    #[must_use]
    pub fn format_display(&self) -> Cow<'_, str> {
        if let Some(display) = self.explicit_display.as_deref() {
            return Cow::Borrowed(display);
        }
        self.format_value_display(&self.value)
    }

    fn format_value_display<'s>(&'s self, value: &'s StreamValue<'a>) -> Cow<'s, str> {
        match value {
            StreamValue::Text(text) => self.formats.format_text(text.as_ref(), self.style_idx),
            StreamValue::Number(n) | StreamValue::Date(n) => {
                self.formats
                    .format_numeric(*n, self.style_idx, self.date1904)
            }
            StreamValue::Bool(true) => Cow::Borrowed("TRUE"),
            StreamValue::Bool(false) => Cow::Borrowed("FALSE"),
            StreamValue::Error(code) => Cow::Borrowed(code.as_ref()),
            StreamValue::Formula { cached, .. } => self.format_value_display(cached),
        }
    }
}

/// Zero-allocation static borrow for small General integer display values
/// (`0..=99`), avoiding per-cell `String` heap allocations during streaming.
#[inline]
fn format_general_cow(value: f64) -> Cow<'static, str> {
    const SMALL_INTS: [&str; 100] = [
        "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16",
        "17", "18", "19", "20", "21", "22", "23", "24", "25", "26", "27", "28", "29", "30", "31",
        "32", "33", "34", "35", "36", "37", "38", "39", "40", "41", "42", "43", "44", "45", "46",
        "47", "48", "49", "50", "51", "52", "53", "54", "55", "56", "57", "58", "59", "60", "61",
        "62", "63", "64", "65", "66", "67", "68", "69", "70", "71", "72", "73", "74", "75", "76",
        "77", "78", "79", "80", "81", "82", "83", "84", "85", "86", "87", "88", "89", "90", "91",
        "92", "93", "94", "95", "96", "97", "98", "99",
    ];
    if value == 0.0 {
        return Cow::Borrowed("0");
    }
    if value.is_finite() && (0.0..100.0).contains(&value) && value.fract() == 0.0 {
        return Cow::Borrowed(SMALL_INTS[value as usize]);
    }
    Cow::Owned(crate::format_number(value))
}

/// Static borrow for standard Excel error literals to avoid per-cell `String`
/// allocations while streaming.
#[inline]
pub(crate) fn intern_error_code(raw: &str) -> Cow<'static, str> {
    match raw {
        "#NULL!" => Cow::Borrowed("#NULL!"),
        "#DIV/0!" => Cow::Borrowed("#DIV/0!"),
        "#VALUE!" => Cow::Borrowed("#VALUE!"),
        "#REF!" => Cow::Borrowed("#REF!"),
        "#NAME?" => Cow::Borrowed("#NAME?"),
        "#NUM!" => Cow::Borrowed("#NUM!"),
        "#N/A" => Cow::Borrowed("#N/A"),
        "#GETTING_DATA" => Cow::Borrowed("#GETTING_DATA"),
        other => Cow::Owned(other.to_owned()),
    }
}

pub(crate) struct SheetEntry {
    pub(crate) part_path: String,
    pub(crate) is_worksheet: bool,
}

enum WorkbookMeta {
    Xlsx(xlsx::XlsxWorkbookMeta),
    #[cfg(feature = "xlsb")]
    Xlsb(xlsb::XlsbWorkbookMeta),
}

/// Lazy workbook reader for `.xlsx` and `.xlsb` packages.
///
/// Opening a `WorkbookReader` reads only package-level metadata (the sheet
/// list, relationships, number formats, and shared strings) without inflating
/// or parsing any worksheet parts. Worksheets are streamed on demand via
/// [`Self::worksheet_cells`] or [`Self::worksheet_cells_at`].
pub struct WorkbookReader<R: Read + Seek> {
    zip: zip::ZipArchive<R>,
    inflate_budget: crate::ziputil::ZipInflateBudget,
    date1904: bool,
    sheets: Vec<SheetMetadata>,
    sheet_entries: Vec<SheetEntry>,
    meta: WorkbookMeta,
}

impl<R: Read + Seek> fmt::Debug for WorkbookReader<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkbookReader")
            .field("date1904", &self.date1904)
            .field("sheets", &self.sheets)
            .finish()
    }
}

impl<'a> WorkbookReader<Cursor<&'a [u8]>> {
    /// Open a `.xlsx` or `.xlsb` byte slice lazily with default [`OpenOptions`].
    ///
    /// # Errors
    ///
    /// Returns a typed [`Error`] for malformed, encrypted, unsupported, or
    /// over-budget packages.
    ///
    /// # Panics
    ///
    /// This function does not intentionally panic for malformed input.
    pub fn from_bytes(bytes: &'a [u8]) -> Result<Self> {
        Self::open_with_options(Cursor::new(bytes), &OpenOptions::default())
    }

    /// Open a `.xlsx` or `.xlsb` byte slice lazily with caller-supplied
    /// [`OpenOptions`].
    ///
    /// # Errors
    ///
    /// Returns a typed [`Error`] for malformed, encrypted, unsupported, or
    /// over-budget packages.
    ///
    /// # Panics
    ///
    /// This function does not intentionally panic for malformed input.
    pub fn from_bytes_with_options(bytes: &'a [u8], options: &OpenOptions) -> Result<Self> {
        Self::open_with_options(Cursor::new(bytes), options)
    }
}

impl<R: Read + Seek> WorkbookReader<R> {
    /// Open a `.xlsx` or `.xlsb` workbook lazily from any seekable reader with
    /// default [`OpenOptions`].
    ///
    /// # Errors
    ///
    /// Returns a typed [`Error`] for malformed, encrypted, unsupported, or
    /// over-budget packages.
    ///
    /// # Panics
    ///
    /// This function does not intentionally panic for malformed input.
    pub fn open(reader: R) -> Result<Self> {
        Self::open_with_options(reader, &OpenOptions::default())
    }

    /// Open a `.xlsx` or `.xlsb` workbook lazily from any seekable reader with
    /// caller-supplied [`OpenOptions`].
    ///
    /// Enforces EOCD entry limits, compression method validation,
    /// `max_inflated_bytes`, `max_sheets`, and duplicate worksheet part
    /// rejection before returning.
    ///
    /// # Options scope
    ///
    /// - **Applied by `WorkbookReader`**: [`OpenOptions::max_inflated_bytes`]
    ///   (cumulative ZIP inflation limit across metadata and streamed sheets,
    ///   plus central-directory declared-size pre-validation) and
    ///   [`OpenOptions::max_sheets`] (worksheet manifest cap). For `.xlsb`
    ///   workbooks, [`OpenOptions::max_retained_bytes`] also bounds
    ///   workbook-level metadata retained while parsing `xl/workbook.bin`
    ///   (such as defined names and formula decompilation), whereas streamed
    ///   worksheet cells stay `O(1)` in memory.
    /// - **DOM-only (ignored by `WorkbookReader`)**: [`OpenOptions::codepage`],
    ///   [`OpenOptions::max_style_bytes`], [`OpenOptions::max_image_bytes`],
    ///   and [`OpenOptions::sheet_names`] (streaming readers do not retain
    ///   cells/styles/images in memory and select worksheets explicitly via
    ///   [`Self::worksheet_cells`] or [`Self::worksheet_cells_at`]; for `.xlsx`
    ///   workbooks [`OpenOptions::max_retained_bytes`] is also unused).
    ///
    /// # Errors
    ///
    /// Returns a typed [`Error`] for malformed, encrypted, unsupported, or
    /// over-budget packages.
    ///
    /// # Panics
    ///
    /// This function does not intentionally panic for malformed input.
    pub fn open_with_options(mut reader: R, options: &OpenOptions) -> Result<Self> {
        crate::ziputil::check_zip_entry_budget_reader(
            &mut reader,
            crate::ziputil::MAX_ZIP_ENTRIES,
        )?;
        let source_len = reader.seek(std::io::SeekFrom::End(0)).ok();
        let mut zip = zip::ZipArchive::new(reader)
            .map_err(|_| Error::Zip("not a valid spreadsheet ZIP container"))?;
        crate::ziputil::validate_compression_with_limit(&mut zip, options.inflated_bytes_limit())?;
        let mut inflate_budget = match source_len {
            Some(len) => crate::ziputil::ZipInflateBudget::with_limit_and_source_len(
                options.inflated_bytes_limit(),
                len,
            ),
            None => crate::ziputil::ZipInflateBudget::with_limit(options.inflated_bytes_limit()),
        };

        #[cfg(feature = "xlsb")]
        if crate::xlsb::part_index(&mut zip, "xl/workbook.bin").is_some() {
            let (date1904, sheets, sheet_entries, meta) =
                xlsb::open_xlsb_meta(&mut zip, &mut inflate_budget, options)?;
            return Ok(Self {
                zip,
                inflate_budget,
                date1904,
                sheets,
                sheet_entries,
                meta: WorkbookMeta::Xlsb(meta),
            });
        }

        let (date1904, sheets, sheet_entries, meta) =
            xlsx::open_xlsx_meta(&mut zip, &mut inflate_budget, options)?;
        Ok(Self {
            zip,
            inflate_budget,
            date1904,
            sheets,
            sheet_entries,
            meta: WorkbookMeta::Xlsx(meta),
        })
    }

    /// Return `true` when the workbook uses the 1904 date system.
    #[must_use]
    pub fn date1904(&self) -> bool {
        self.date1904
    }

    /// Return all sheet names in workbook order.
    #[must_use]
    pub fn sheet_names(&self) -> Vec<&str> {
        self.sheets
            .iter()
            .map(|sheet| sheet.name.as_str())
            .collect()
    }

    /// Return sheet metadata (name, type, visibility) in workbook order.
    #[must_use]
    pub fn sheet_metadata(&self) -> &[SheetMetadata] {
        &self.sheets
    }

    /// Return the cumulative number of ZIP-inflated bytes consumed so far
    /// across workbook metadata and streamed worksheet reads.
    ///
    /// Callers processing multiple spreadsheets under a shared budget can pass
    /// the remaining allowance into the next workbook's
    /// [`OpenOptions::max_inflated_bytes`].
    #[must_use]
    pub fn inflated_bytes_used(&self) -> u64 {
        self.inflate_budget.used()
    }

    /// Return the remaining ZIP inflated-byte allowance for this reader before
    /// [`OpenOptions::max_inflated_bytes`] is exhausted.
    #[must_use]
    pub fn remaining_inflated_bytes(&self) -> u64 {
        self.inflate_budget.remaining()
    }

    /// Consume this reader and return the underlying seekable reader `R`.
    #[must_use]
    pub fn into_inner(self) -> R {
        self.zip.into_inner()
    }

    /// Open a streaming cell reader for the first sheet matching `name`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::SheetOutOfRange`] if no sheet with `name` exists or if
    /// the sheet is not a grid worksheet (e.g. a chart sheet), or [`Error::Zip`]
    /// if the worksheet ZIP entry is over budget or cannot be inflated.
    pub fn worksheet_cells(&mut self, name: &str) -> Result<SheetCellsReader<'_, R>> {
        let index = self
            .sheets
            .iter()
            .position(|sheet| sheet.name == name)
            .ok_or(Error::SheetOutOfRange)?;
        self.worksheet_cells_at(index)
    }

    /// Open a streaming cell reader for the worksheet at zero-based `index`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::SheetOutOfRange`] if `index` is out of bounds or does
    /// not refer to a grid worksheet, or [`Error::Zip`] if the worksheet ZIP
    /// entry is over budget or cannot be inflated.
    pub fn worksheet_cells_at(&mut self, index: usize) -> Result<SheetCellsReader<'_, R>> {
        let entry = self
            .sheet_entries
            .get(index)
            .ok_or(Error::SheetOutOfRange)?;
        if !entry.is_worksheet {
            return Err(Error::SheetOutOfRange);
        }
        let date1904 = self.date1904;
        match &self.meta {
            WorkbookMeta::Xlsx(meta) => {
                if entry.part_path.is_empty() {
                    return Ok(SheetCellsReader {
                        inner: SheetCellsReaderInner::Empty,
                    });
                }
                let Some(part_idx) = meta.parts.index(&entry.part_path) else {
                    return Ok(SheetCellsReader {
                        inner: SheetCellsReaderInner::Empty,
                    });
                };
                if self.inflate_budget.is_failed(part_idx) {
                    return Err(Error::Zip("ZIP package entry could not be inflated"));
                }
                let file = self
                    .zip
                    .by_index(part_idx)
                    .map_err(|_| Error::Zip("ZIP package entry could not be inflated"))?;
                let declared_size = file.size();
                let budgeted = self
                    .inflate_budget
                    .wrap_stream(file, part_idx, declared_size)?;
                Ok(SheetCellsReader {
                    inner: SheetCellsReaderInner::Xlsx(Box::new(xlsx::XlsxSheetCellsReader::new(
                        budgeted, meta, date1904,
                    ))),
                })
            }
            #[cfg(feature = "xlsb")]
            WorkbookMeta::Xlsb(meta) => {
                if entry.part_path.is_empty() {
                    return Ok(SheetCellsReader {
                        inner: SheetCellsReaderInner::Empty,
                    });
                }
                let Some(part_idx) = crate::xlsb::part_index(&mut self.zip, &entry.part_path)
                else {
                    return Ok(SheetCellsReader {
                        inner: SheetCellsReaderInner::Empty,
                    });
                };
                if self.inflate_budget.is_failed(part_idx) {
                    return Err(Error::Zip("ZIP package entry could not be inflated"));
                }
                let file = self
                    .zip
                    .by_index(part_idx)
                    .map_err(|_| Error::Zip("ZIP package entry could not be inflated"))?;
                let declared_size = file.size();
                let budgeted = self
                    .inflate_budget
                    .wrap_stream(file, part_idx, declared_size)?;
                Ok(SheetCellsReader {
                    inner: SheetCellsReaderInner::Xlsb(Box::new(xlsb::XlsbSheetCellsReader::new(
                        budgeted, meta, date1904,
                    ))),
                })
            }
        }
    }
}

enum SheetCellsReaderInner<'a, R: Read + Seek> {
    Empty,
    Xlsx(Box<xlsx::XlsxSheetCellsReader<'a, R>>),
    #[cfg(feature = "xlsb")]
    Xlsb(Box<xlsb::XlsbSheetCellsReader<'a, R>>),
}

/// Constant-memory streaming cell iterator over one `.xlsx` or `.xlsb`
/// worksheet, created by [`WorkbookReader::worksheet_cells`] or
/// [`WorkbookReader::worksheet_cells_at`].
///
/// # Early termination and ZIP CRC-32 verification
///
/// For `.xlsx` worksheets, streaming stops immediately once `</sheetData>` is
/// reached (so trailing XML metadata is never inflated), and callers may also
/// drop the reader early (for example after reading the first `N` rows).
/// Because `zip` verifies an entry's CRC-32 only when the entry reaches EOF,
/// trailing CRC-32 mismatches past `</sheetData>` or past an early caller stop
/// are not observed. Use [`crate::Workbook::open`] when full-entry CRC-32
/// verification of every worksheet part is required.
pub struct SheetCellsReader<'a, R: Read + Seek> {
    inner: SheetCellsReaderInner<'a, R>,
}

impl<R: Read + Seek> fmt::Debug for SheetCellsReader<'_, R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SheetCellsReader").finish_non_exhaustive()
    }
}

impl<'a, R: Read + Seek> SheetCellsReader<'a, R> {
    /// Read and return the next cell in worksheet order, or `Ok(None)` at the
    /// end of the worksheet.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Zip`] if streaming inflation fails or exceeds the
    /// configured `max_inflated_bytes` budget, or [`Error::Xml`] if an XML
    /// worksheet exceeds the per-part entity-reference limit.
    pub fn next_cell(&mut self) -> Result<Option<StreamCell<'a>>> {
        match &mut self.inner {
            SheetCellsReaderInner::Empty => Ok(None),
            SheetCellsReaderInner::Xlsx(reader) => reader.next_cell(),
            #[cfg(feature = "xlsb")]
            SheetCellsReaderInner::Xlsb(reader) => reader.next_cell(),
        }
    }
}

impl<'a, R: Read + Seek> Iterator for SheetCellsReader<'a, R> {
    type Item = Result<StreamCell<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        self.next_cell().transpose()
    }
}

pub(crate) fn sheet_type_from_rel(
    relationship: Option<&crate::xlsx::OoxmlRelationship>,
    workbook_path: &str,
) -> (String, SheetType) {
    let resolved = relationship.filter(|rel| !rel.external).and_then(|rel| {
        crate::xlsx::resolve_internal_relationship_part(workbook_path, &rel.target)
    });
    let Some(path) = resolved else {
        return (String::new(), SheetType::Vba);
    };
    let rel_type = relationship.and_then(|rel| rel.rel_type.as_deref());
    let sheet_type = match rel_type {
        None => SheetType::WorkSheet,
        Some(rt) if crate::xlsx::relationship_type_matches(rt, "worksheet") => SheetType::WorkSheet,
        Some(rt) if crate::xlsx::relationship_type_matches(rt, "chartsheet") => {
            SheetType::ChartSheet
        }
        Some(rt) if crate::xlsx::relationship_type_matches(rt, "dialogsheet") => {
            SheetType::DialogSheet
        }
        Some(rt)
            if crate::xlsx::relationship_type_matches(rt, "macrosheet")
                || matches!(
                    rt,
                    "http://schemas.microsoft.com/office/2006/relationships/xlMacrosheet"
                        | "http://schemas.microsoft.com/office/2006/relationships/xlIntlMacrosheet"
                ) =>
        {
            SheetType::MacroSheet
        }
        Some(_) => SheetType::Vba,
    };
    (path, sheet_type)
}
