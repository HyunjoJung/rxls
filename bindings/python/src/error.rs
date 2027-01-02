//! Structured error mapping and safe Python input extraction.

#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use pyo3::exceptions::{PyRuntimeError, PyTypeError};
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyBool, PyByteArray, PyBytes, PyDict, PyInt, PyMemoryView, PyType};

static RXLS_ERROR_TYPE: PyOnceLock<Py<PyType>> = PyOnceLock::new();
static PY_DATETIME_TYPE: PyOnceLock<Py<PyType>> = PyOnceLock::new();
static PY_DATE_TYPE: PyOnceLock<Py<PyType>> = PyOnceLock::new();
static PY_TIMEZONE_UTC: PyOnceLock<Py<PyAny>> = PyOnceLock::new();

/// Structured error details surfaced on `rxls.RxlsError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ErrorDetails {
    pub(crate) kind: &'static str,
    pub(crate) message: String,
    pub(crate) location: &'static str,
    pub(crate) cause: Option<String>,
    pub(crate) sheet: Option<String>,
    pub(crate) row: Option<u32>,
    pub(crate) col: Option<u16>,
}

impl ErrorDetails {
    /// Construct an `ErrorDetails` with no coordinate context.
    pub(crate) fn simple(
        kind: &'static str,
        message: impl Into<String>,
        location: &'static str,
        cause: Option<String>,
    ) -> Self {
        Self {
            kind,
            message: message.into(),
            location,
            cause,
            sheet: None,
            row: None,
            col: None,
        }
    }

    /// Attach worksheet context if none is set yet.
    pub(crate) fn with_sheet(mut self, sheet: impl Into<String>) -> Self {
        self.sheet = Some(sheet.into());
        self
    }

    /// Attach cell coordinates.
    pub(crate) fn with_coord(mut self, row: u32, col: u16) -> Self {
        self.row = Some(row);
        self.col = Some(col);
        self
    }

    /// Build a `RxlsError` for an invalid caller argument.
    pub(crate) fn invalid_argument(message: impl Into<String>, location: &'static str) -> Self {
        Self::simple("invalid_argument", message, location, None)
    }

    /// Build a `RxlsError` when an overwrite is refused for safety.
    pub(crate) fn overwrite_refused(message: impl Into<String>) -> Self {
        Self::simple("overwrite_refused", message, "path", None)
    }

    /// Build a `RxlsError` for filesystem I/O failures.
    pub(crate) fn io_error(action: &str, err: &std::io::Error) -> Self {
        Self::simple(
            "io_error",
            format!("{action}: {err}"),
            "path",
            Some(err.to_string()),
        )
    }

    /// Build a `RxlsError` when a read-only spreadsheet rejects an edit/save.
    pub(crate) fn read_only(reason: &rxls::EditReadOnlyReason) -> Self {
        let (code, detail) = match reason {
            rxls::EditReadOnlyReason::LegacyBiff => (
                "legacy_biff",
                "legacy .xls workbooks are read-only; only .xlsx/.xlsm support package-preserving edits",
            ),
            rxls::EditReadOnlyReason::BinaryPackage => (
                "binary_package",
                "binary .xlsb workbooks are read-only; only .xlsx/.xlsm support package-preserving edits",
            ),
            rxls::EditReadOnlyReason::OpenDocument => (
                "open_document",
                "OpenDocument .ods workbooks are read-only; only .xlsx/.xlsm support package-preserving edits",
            ),
            rxls::EditReadOnlyReason::PackageMetadataLoss => (
                "package_metadata_loss",
                "OOXML package cannot be edited losslessly because container metadata was incomplete or lossy",
            ),
        };
        Self::simple("read_only", detail, "edit", Some(code.to_string()))
    }

    /// Build a `RxlsError` when an internal mutex is poisoned.
    pub(crate) fn internal_lock() -> Self {
        Self::simple(
            "internal_error",
            "internal workbook state lock was poisoned",
            "workbook",
            None,
        )
    }

    /// Map a core `rxls::Error` to structured error details aligned with `rxls-wasm`.
    pub(crate) fn from_rxls_error(err: &rxls::Error) -> Self {
        use rxls::Error;

        let (kind, location, cause) = match err {
            Error::NotOle2 => ("not_ole2", "container", None),
            Error::LegacyBiff => ("legacy_biff", "workbook", None),
            Error::Cfb(cause) => ("cfb", "container", Some(cause.to_string())),
            Error::InvalidCfb(cause) => ("invalid_cfb", "container", Some((*cause).into())),
            Error::MissingWorkbook => ("missing_workbook", "workbook", None),
            Error::Biff(cause) => ("biff", "workbook", Some((*cause).into())),
            Error::Zip(cause) => ("zip", "container", Some((*cause).into())),
            Error::UnsupportedCompression { part, method } => (
                "unsupported_compression",
                "container",
                Some(format!("part {part} uses ZIP compression method {method}")),
            ),
            Error::Xml(cause) => ("xml", "xml", Some((*cause).into())),
            Error::Encrypted => ("encrypted", "workbook", None),
            Error::EncryptedPackage => ("encrypted_package", "container", None),
            Error::EncryptedOpenDocument => ("encrypted_open_document", "container", None),
            Error::NoText => ("no_text", "workbook", None),
            Error::SheetOutOfRange => ("sheet_out_of_range", "sheet_index", None),
            Error::ExportInvalidDelimiter { format, delimiter } => (
                "invalid_export_delimiter",
                "output",
                Some(format!("{format} delimiter {delimiter:?}")),
            ),
            Error::ExportOutputTooLarge { format, limit } => (
                "output_too_large",
                "output",
                Some(format!("{format} output limit is {limit} bytes")),
            ),
            Error::ExportWorkLimitExceeded { format, limit } => (
                "work_limit_exceeded",
                "output",
                Some(format!("{format} work limit is {limit} operations")),
            ),
            #[allow(unreachable_patterns)]
            _ => ("unknown", "workbook", None),
        };
        Self::simple(kind, err.to_string(), location, cause)
    }

    /// Map a `rxls::CsvExportError` to structured error details.
    pub(crate) fn from_csv_error(err: &rxls::CsvExportError) -> Self {
        match err {
            rxls::CsvExportError::InvalidDelimiter(delimiter) => Self::simple(
                "invalid_export_delimiter",
                err.to_string(),
                "output",
                Some(format!("CSV delimiter {delimiter:?}")),
            ),
            rxls::CsvExportError::OutputTooLarge { limit } => Self::simple(
                "output_too_large",
                err.to_string(),
                "output",
                Some(format!("CSV output limit is {limit} bytes")),
            ),
            #[allow(unreachable_patterns)]
            _ => Self::simple("export_error", err.to_string(), "output", None),
        }
    }

    /// Map a `rxls::MarkupExportError` to structured error details.
    pub(crate) fn from_markup_error(err: &rxls::MarkupExportError) -> Self {
        match err {
            rxls::MarkupExportError::OutputTooLarge { format, limit } => Self::simple(
                "output_too_large",
                err.to_string(),
                "output",
                Some(format!("{format:?} output limit is {limit} bytes")),
            ),
            rxls::MarkupExportError::WorkLimitExceeded { format, limit } => Self::simple(
                "work_limit_exceeded",
                err.to_string(),
                "output",
                Some(format!("{format:?} work limit is {limit} operations")),
            ),
            #[allow(unreachable_patterns)]
            _ => Self::simple("export_error", err.to_string(), "output", None),
        }
    }

    /// Map a `rxls::WriteError` to structured error details with coordinates/sheet when present.
    pub(crate) fn from_write_error(err: &rxls::WriteError) -> Self {
        use rxls::WriteError;

        let message = err.to_string();
        match err {
            WriteError::CellOutOfGrid { row, col } => {
                Self::simple("cell_out_of_grid", message, "write", None).with_coord(*row, *col)
            }
            WriteError::CellUnderMergedRange { row, col } => {
                Self::simple("cell_under_merged_range", message, "write", None)
                    .with_coord(*row, *col)
            }
            WriteError::NonFiniteNumber { row, col } => {
                Self::simple("non_finite_number", message, "write", None).with_coord(*row, *col)
            }
            WriteError::InvalidFormulaCachedValue { row, col } => {
                Self::simple("invalid_formula_cached_value", message, "write", None)
                    .with_coord(*row, *col)
            }
            WriteError::InvalidHyperlinkTarget { row, col, target } => Self::simple(
                "invalid_hyperlink_target",
                message,
                "write",
                Some(target.clone()),
            )
            .with_coord(*row, *col),
            WriteError::CellTextTooLong { row, col, length } => Self::simple(
                "cell_text_too_long",
                message,
                "write",
                Some(format!("{length} UTF-16 units")),
            )
            .with_coord(*row, *col),
            WriteError::InvalidSheetName(name) => {
                Self::simple("invalid_sheet_name", message, "write", None).with_sheet(name.clone())
            }
            WriteError::DuplicateSheetName(name) => {
                Self::simple("duplicate_sheet_name", message, "write", None)
                    .with_sheet(name.clone())
            }
            WriteError::UnknownDefinedNameSheet { name, sheet } => Self::simple(
                "unknown_defined_name_sheet",
                message,
                "write",
                Some(name.clone()),
            )
            .with_sheet(sheet.clone()),
            WriteError::OutputTooLarge {
                estimated_bytes,
                limit,
            } => Self::simple(
                "output_too_large",
                message,
                "write",
                Some(format!("{estimated_bytes} > {limit} bytes")),
            ),
            WriteError::TooManySheets => Self::simple("too_many_sheets", message, "write", None),
            WriteError::ActiveSheetOutOfRange { .. } => {
                Self::simple("sheet_out_of_range", message, "write", None)
            }
            WriteError::MergeOutOfGrid => Self::simple("merge_out_of_grid", message, "write", None),
            _ => Self::simple("write_error", message, "write", None),
        }
    }

    /// Convert into a Python `rxls.RxlsError` exception instance.
    pub(crate) fn into_py_err(self, py: Python<'_>) -> PyErr {
        let cls_res = RXLS_ERROR_TYPE.get_or_try_init(py, || -> PyResult<Py<PyType>> {
            let module = py.import("rxls._errors")?;
            let cls = module.getattr("RxlsError")?.cast_into::<PyType>()?;
            Ok(cls.unbind())
        });

        let Ok(cls) = cls_res else {
            return PyRuntimeError::new_err(self.message);
        };

        let kwargs = PyDict::new(py);
        if kwargs.set_item("kind", self.kind).is_err()
            || kwargs.set_item("location", self.location).is_err()
            || kwargs.set_item("cause", self.cause).is_err()
            || kwargs.set_item("sheet", self.sheet).is_err()
            || kwargs.set_item("row", self.row).is_err()
            || kwargs.set_item("col", self.col).is_err()
        {
            return PyRuntimeError::new_err(self.message);
        }

        match cls.bind(py).call((self.message.as_str(),), Some(&kwargs)) {
            Ok(instance) => PyErr::from_value(instance),
            Err(err) => err,
        }
    }
}

/// Extract an owned byte buffer from `bytes`, `bytearray`, or `memoryview`.
pub(crate) fn extract_bytes_like(obj: &Bound<'_, PyAny>) -> PyResult<Vec<u8>> {
    if let Ok(bytes) = obj.cast::<PyBytes>() {
        return Ok(bytes.as_bytes().to_vec());
    }
    if let Ok(bytearray) = obj.cast::<PyByteArray>() {
        return Ok(bytearray.to_vec());
    }
    if obj.is_instance_of::<PyMemoryView>() {
        let raw = obj.call_method0("tobytes")?;
        let bytes = raw.cast::<PyBytes>()?;
        return Ok(bytes.as_bytes().to_vec());
    }
    Err(PyTypeError::new_err(
        "expected bytes, bytearray, or memoryview",
    ))
}

/// Extract a non-empty filesystem path from `str` or `os.PathLike`.
pub(crate) fn extract_path(obj: &Bound<'_, PyAny>) -> PyResult<PathBuf> {
    let path = obj.extract::<PathBuf>()?;
    if path.as_os_str().is_empty() {
        return Err(
            ErrorDetails::invalid_argument("path must not be empty", "path").into_py_err(obj.py()),
        );
    }
    Ok(path)
}

/// Convert a Python scalar (`bool`, `int`, `float`, `str`) to a `rxls::Cell`.
///
/// Checks `bool` before `int` because `bool` subclasses `int` in Python.
pub(crate) fn py_scalar_to_cell(obj: &Bound<'_, PyAny>) -> PyResult<rxls::Cell> {
    let py = obj.py();
    if obj.is_instance_of::<PyBool>() {
        let value: bool = obj.extract()?;
        return Ok(rxls::Cell::Bool(value));
    }
    if obj.is_instance_of::<PyInt>() {
        let number = obj.extract::<f64>().map_err(|_| {
            ErrorDetails::invalid_argument("numeric cell value must be finite", "cell")
                .into_py_err(py)
        })?;
        if !number.is_finite() {
            return Err(ErrorDetails::invalid_argument(
                "numeric cell value must be finite",
                "cell",
            )
            .into_py_err(py));
        }
        return Ok(rxls::Cell::Number(number));
    }
    if let Ok(text) = obj.extract::<String>() {
        return Ok(rxls::Cell::Text(text));
    }
    if let Ok(number) = obj.extract::<f64>() {
        if !number.is_finite() {
            return Err(ErrorDetails::invalid_argument(
                "numeric cell value must be finite",
                "cell",
            )
            .into_py_err(py));
        }
        return Ok(rxls::Cell::Number(number));
    }
    Err(PyTypeError::new_err(
        "expected str, int, float, or bool for cell value",
    ))
}

fn get_py_datetime_type(py: Python<'_>) -> PyResult<&Bound<'_, PyType>> {
    let ty = PY_DATETIME_TYPE.get_or_try_init(py, || -> PyResult<Py<PyType>> {
        let module = py.import("datetime")?;
        let cls = module.getattr("datetime")?.cast_into::<PyType>()?;
        Ok(cls.unbind())
    })?;
    Ok(ty.bind(py))
}

fn get_py_date_type(py: Python<'_>) -> PyResult<&Bound<'_, PyType>> {
    let ty = PY_DATE_TYPE.get_or_try_init(py, || -> PyResult<Py<PyType>> {
        let module = py.import("datetime")?;
        let cls = module.getattr("date")?.cast_into::<PyType>()?;
        Ok(cls.unbind())
    })?;
    Ok(ty.bind(py))
}

fn get_py_timezone_utc(py: Python<'_>) -> PyResult<&Bound<'_, PyAny>> {
    let tz = PY_TIMEZONE_UTC.get_or_try_init(py, || -> PyResult<Py<PyAny>> {
        let module = py.import("datetime")?;
        let timezone = module.getattr("timezone")?;
        Ok(timezone.getattr("utc")?.unbind())
    })?;
    Ok(tz.bind(py))
}

/// Days from 1970-01-01 for a proleptic-Gregorian date (Howard Hinnant).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) as i64 + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Convert validated calendar date/time parts to an Excel serial number,
/// honoring the 1900 (including Excel's phantom 1900-02-29 leap day) vs 1904
/// date system.
#[allow(clippy::too_many_arguments)]
pub(crate) fn datetime_parts_to_excel_serial(
    year: i64,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    microsecond: u32,
    date1904: bool,
) -> Result<f64, ErrorDetails> {
    if !(1..=9999).contains(&year) || !(1..=12).contains(&month) {
        return Err(ErrorDetails::invalid_argument(
            format!("date {year:04}-{month:02}-{day:02} is outside Excel's supported range (0001-01-01..=9999-12-31)"),
            "cell",
        ));
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => 0,
    };
    if day < 1 || day > max_day {
        return Err(ErrorDetails::invalid_argument(
            format!("invalid calendar date {year:04}-{month:02}-{day:02}"),
            "cell",
        ));
    }
    if hour > 23 || minute > 59 || second > 59 || microsecond >= 1_000_000 {
        return Err(ErrorDetails::invalid_argument(
            "invalid time-of-day component",
            "cell",
        ));
    }

    let days = days_from_civil(year, month, day);
    let serial_days = if date1904 {
        days - days_from_civil(1904, 1, 1)
    } else if days >= days_from_civil(1900, 3, 1) {
        days - days_from_civil(1899, 12, 30)
    } else if days >= days_from_civil(1899, 12, 31) {
        // 1899-12-31 -> 0, 1900-01-01 -> 1, ..., 1900-02-28 -> 59.
        days - days_from_civil(1899, 12, 31)
    } else {
        days - days_from_civil(1899, 12, 30)
    };
    let time_seconds = f64::from(hour) * 3600.0
        + f64::from(minute) * 60.0
        + f64::from(second)
        + f64::from(microsecond) / 1_000_000.0;
    let serial = (serial_days as f64) + (time_seconds / 86_400.0);
    if !serial.is_finite() {
        return Err(ErrorDetails::invalid_argument(
            "computed Excel date serial is not finite",
            "cell",
        ));
    }
    Ok(serial)
}

/// Convert a Python `datetime.datetime` or `datetime.date` into an Excel date serial.
///
/// Checks `datetime.datetime` BEFORE `datetime.date` because `datetime`
/// subclasses `date` in Python. Timezone-aware `datetime` values with a
/// non-`None` `utcoffset()` are normalized to UTC before conversion.
pub(crate) fn py_datetime_to_excel_serial(obj: &Bound<'_, PyAny>, date1904: bool) -> PyResult<f64> {
    let py = obj.py();
    let datetime_ty = get_py_datetime_type(py)?;
    if obj.is_instance(datetime_ty)? {
        let tzinfo = obj.getattr("tzinfo")?;
        let target = if !tzinfo.is_none() && !obj.call_method0("utcoffset")?.is_none() {
            let utc = get_py_timezone_utc(py)?;
            obj.call_method1("astimezone", (utc,))?
        } else {
            obj.clone()
        };
        let year: i64 = target.getattr("year")?.extract()?;
        let month: u32 = target.getattr("month")?.extract()?;
        let day: u32 = target.getattr("day")?.extract()?;
        let hour: u32 = target.getattr("hour")?.extract()?;
        let minute: u32 = target.getattr("minute")?.extract()?;
        let second: u32 = target.getattr("second")?.extract()?;
        let microsecond: u32 = target.getattr("microsecond")?.extract()?;
        return datetime_parts_to_excel_serial(
            year,
            month,
            day,
            hour,
            minute,
            second,
            microsecond,
            date1904,
        )
        .map_err(|e| e.into_py_err(py));
    }

    let date_ty = get_py_date_type(py)?;
    if obj.is_instance(date_ty)? {
        let year: i64 = obj.getattr("year")?.extract()?;
        let month: u32 = obj.getattr("month")?.extract()?;
        let day: u32 = obj.getattr("day")?.extract()?;
        return datetime_parts_to_excel_serial(year, month, day, 0, 0, 0, 0, date1904)
            .map_err(|e| e.into_py_err(py));
    }

    Err(PyTypeError::new_err(
        "expected datetime.datetime or datetime.date",
    ))
}

/// Convert an Excel serial number into a Python `datetime.datetime`, or `None`.
pub(crate) fn excel_serial_to_py_datetime(
    py: Python<'_>,
    serial: f64,
    date1904: bool,
) -> PyResult<Option<Py<PyAny>>> {
    let Some(dt) = rxls::excel_serial_to_datetime(serial, date1904) else {
        return Ok(None);
    };
    if !(1..=9999).contains(&dt.year) {
        return Ok(None);
    }
    let datetime_ty = get_py_datetime_type(py)?;
    let obj = datetime_ty.call1((dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second))?;
    Ok(Some(obj.unbind()))
}

/// Convert an Excel serial number into a Python `datetime.date`, or `None`.
pub(crate) fn excel_serial_to_py_date(
    py: Python<'_>,
    serial: f64,
    date1904: bool,
) -> PyResult<Option<Py<PyAny>>> {
    let Some(dt) = rxls::excel_serial_to_datetime(serial, date1904) else {
        return Ok(None);
    };
    if !(1..=9999).contains(&dt.year) {
        return Ok(None);
    }
    let date_ty = get_py_date_type(py)?;
    let obj = date_ty.call1((dt.year, dt.month, dt.day))?;
    Ok(Some(obj.unbind()))
}

/// Convert a Python scalar (`bool`, `int`, `float`, `str`) or native
/// `datetime.datetime` / `datetime.date` to a `rxls::Cell`, honoring `date1904`.
pub(crate) fn py_value_to_cell(obj: &Bound<'_, PyAny>, date1904: bool) -> PyResult<rxls::Cell> {
    let py = obj.py();
    if obj.is_instance_of::<PyBool>() {
        let value: bool = obj.extract()?;
        return Ok(rxls::Cell::Bool(value));
    }
    if obj.is_instance_of::<PyInt>() {
        let number = obj.extract::<f64>().map_err(|_| {
            ErrorDetails::invalid_argument("numeric cell value must be finite", "cell")
                .into_py_err(py)
        })?;
        if !number.is_finite() {
            return Err(ErrorDetails::invalid_argument(
                "numeric cell value must be finite",
                "cell",
            )
            .into_py_err(py));
        }
        return Ok(rxls::Cell::Number(number));
    }
    if let Ok(text) = obj.extract::<String>() {
        return Ok(rxls::Cell::Text(text));
    }
    if let Ok(number) = obj.extract::<f64>() {
        if !number.is_finite() {
            return Err(ErrorDetails::invalid_argument(
                "numeric cell value must be finite",
                "cell",
            )
            .into_py_err(py));
        }
        return Ok(rxls::Cell::Number(number));
    }
    let datetime_ty = get_py_datetime_type(py)?;
    let date_ty = get_py_date_type(py)?;
    if obj.is_instance(datetime_ty)? || obj.is_instance(date_ty)? {
        let serial = py_datetime_to_excel_serial(obj, date1904)?;
        return Ok(rxls::Cell::Date(serial));
    }
    Err(PyTypeError::new_err(
        "expected str, int, float, bool, datetime.datetime, or datetime.date for cell value",
    ))
}

/// Lightweight OOXML package feature inventory extracted at workbook open time
/// so raw input bytes can be dropped immediately without losing `WorkbookReport`
/// parity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PackageInventory {
    pub(crate) pivot_tables: usize,
    pub(crate) vba_project: bool,
    pub(crate) threaded_comments: usize,
    pub(crate) external_links: usize,
    pub(crate) custom_xml: usize,
}

impl PackageInventory {
    /// Merge these package counters and derived warnings into a `WorkbookReport`
    /// produced by `WorkbookReport::from_workbook`, matching
    /// `WorkbookReport::from_workbook_with_package` byte-for-byte.
    pub(crate) fn apply_to_report(self, report: &mut rxls::WorkbookReport) {
        report.features.pivot_tables = self.pivot_tables;
        report.features.vba_project = self.vba_project;
        report.features.threaded_comments = self.threaded_comments;
        report.features.external_links = self.external_links;
        report.features.custom_xml = self.custom_xml;
        if self.vba_project
            && !report
                .warnings
                .iter()
                .any(|w| w == "MacrosPresentNotExecuted")
        {
            report.warnings.push("MacrosPresentNotExecuted".to_string());
        }
        if self.pivot_tables > 0
            && !report
                .warnings
                .iter()
                .any(|w| w == "PivotTablesPreservedNotModeled")
        {
            report
                .warnings
                .push("PivotTablesPreservedNotModeled".to_string());
        }
    }
}

/// Extract lightweight OOXML package feature counters directly from a ZIP
/// central directory without inflating payloads or retaining the raw file bytes.
pub(crate) fn extract_package_inventory(bytes: &[u8]) -> Option<PackageInventory> {
    const EOCD_SIG: [u8; 4] = [0x50, 0x4B, 0x05, 0x06];
    const CD_SIG: [u8; 4] = [0x50, 0x4B, 0x01, 0x02];
    const MAX_ENTRIES: usize = 65_536;
    const MAX_NAME_LEN: usize = 4096;
    const MAX_PART: u64 = 64 << 20;
    const MAX_TOTAL: u64 = 512 << 20;

    if !bytes.starts_with(b"PK") || bytes.len() < 22 {
        return None;
    }

    let search_start = bytes.len().saturating_sub(22 + 65_535);
    let mut eocd_pos = None;
    let mut pos = bytes.len() - 22;
    loop {
        if pos.checked_add(4).and_then(|end| bytes.get(pos..end)) == Some(&EOCD_SIG) {
            let comment_len = u16::from_le_bytes([bytes[pos + 20], bytes[pos + 21]]) as usize;
            if pos.checked_add(22).and_then(|v| v.checked_add(comment_len)) == Some(bytes.len()) {
                eocd_pos = Some(pos);
                break;
            }
        }
        if pos == search_start {
            break;
        }
        pos -= 1;
    }
    let eocd = eocd_pos?;
    let entry_count_raw = u16::from_le_bytes([bytes[eocd + 10], bytes[eocd + 11]]);
    let cd_offset_raw = u32::from_le_bytes([
        bytes[eocd + 16],
        bytes[eocd + 17],
        bytes[eocd + 18],
        bytes[eocd + 19],
    ]);

    // Fall back to core's report builder only for ZIP64 containers.
    if entry_count_raw == u16::MAX || cd_offset_raw == u32::MAX {
        let empty = rxls::Workbook::new();
        let rep = rxls::WorkbookReport::from_workbook_with_package("xlsx", &empty, bytes);
        return Some(PackageInventory {
            pivot_tables: rep.features.pivot_tables,
            vba_project: rep.features.vba_project,
            threaded_comments: rep.features.threaded_comments,
            external_links: rep.features.external_links,
            custom_xml: rep.features.custom_xml,
        });
    }

    let entry_count = usize::from(entry_count_raw);
    if entry_count > MAX_ENTRIES {
        return None;
    }
    let mut cursor = cd_offset_raw as usize;
    let mut total_uncompressed: u64 = 0;
    let mut seen_exact: HashSet<String> = HashSet::new();
    let mut inv = PackageInventory::default();

    for _ in 0..entry_count {
        if cursor.checked_add(4).and_then(|end| bytes.get(cursor..end)) != Some(&CD_SIG) {
            return None;
        }
        let header_end = cursor.checked_add(46)?;
        if header_end > bytes.len() {
            return None;
        }
        let version_made_by = u16::from_le_bytes([bytes[cursor + 4], bytes[cursor + 5]]);
        let method = u16::from_le_bytes([bytes[cursor + 10], bytes[cursor + 11]]);
        if method != 0 && method != 8 {
            return None;
        }
        let uncompressed_size = u64::from(u32::from_le_bytes([
            bytes[cursor + 24],
            bytes[cursor + 25],
            bytes[cursor + 26],
            bytes[cursor + 27],
        ]));
        let name_len = u16::from_le_bytes([bytes[cursor + 28], bytes[cursor + 29]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[cursor + 30], bytes[cursor + 31]]) as usize;
        let comment_len = u16::from_le_bytes([bytes[cursor + 32], bytes[cursor + 33]]) as usize;
        let ext_attr = u32::from_le_bytes([
            bytes[cursor + 38],
            bytes[cursor + 39],
            bytes[cursor + 40],
            bytes[cursor + 41],
        ]);
        if name_len > MAX_NAME_LEN {
            return None;
        }
        let name_end = header_end.checked_add(name_len)?;
        let name_bytes = bytes.get(header_end..name_end)?;
        let next = name_end.checked_add(extra_len)?.checked_add(comment_len)?;
        cursor = next;

        let raw_name = String::from_utf8_lossy(name_bytes).into_owned();
        if raw_name.ends_with('/') {
            continue;
        }
        // Skip Unix symlink entries (matches `ZipFile::is_file()`).
        let is_unix = (version_made_by >> 8) == 3;
        if is_unix && (((ext_attr >> 16) & 0o170000) == 0o120000) {
            continue;
        }
        if uncompressed_size > MAX_PART {
            return None;
        }
        total_uncompressed = total_uncompressed.checked_add(uncompressed_size)?;
        if total_uncompressed > MAX_TOTAL {
            return None;
        }
        if !seen_exact.insert(raw_name.clone()) {
            continue;
        }
        let norm = raw_name
            .replace('\\', "/")
            .trim_start_matches('/')
            .to_ascii_lowercase();
        if norm == "xl/vbaproject.bin" {
            inv.vba_project = true;
        } else if norm.starts_with("xl/pivottables/pivottable") && norm.ends_with(".xml") {
            inv.pivot_tables += 1;
        } else if norm.starts_with("xl/threadedcomments/threadedcomment") && norm.ends_with(".xml")
        {
            inv.threaded_comments += 1;
        } else if norm.starts_with("xl/externallinks/externallink") && norm.ends_with(".xml") {
            inv.external_links += 1;
        } else if norm.starts_with("customxml/item")
            && norm.ends_with(".xml")
            && !norm.starts_with("customxml/itemprops")
        {
            inv.custom_xml += 1;
        }
    }

    Some(inv)
}

/// Read a regular file into memory up to `max_bytes` without blocking on FIFOs
/// or unboundedly allocating on oversized files.
pub(crate) fn read_bounded_file(path: &Path, max_bytes: u64) -> Result<Vec<u8>, ErrorDetails> {
    use std::fs::File;
    use std::io::Read;

    let file =
        File::open(path).map_err(|e| ErrorDetails::io_error("failed to read workbook file", &e))?;
    let metadata = file
        .metadata()
        .map_err(|e| ErrorDetails::io_error("failed to inspect workbook file", &e))?;
    if !metadata.is_file() {
        return Err(ErrorDetails::invalid_argument(
            "workbook path must refer to a regular file",
            "path",
        ));
    }
    if metadata.len() > max_bytes {
        return Err(ErrorDetails::simple(
            "input_too_large",
            format!(
                "input file is {} bytes; configured limit is {max_bytes} bytes",
                metadata.len()
            ),
            "input",
            Some(format!("input file exceeds {max_bytes}-byte limit")),
        ));
    }
    let initial_cap = usize::try_from(metadata.len().min(1 << 20)).unwrap_or(0);
    let mut bytes = Vec::with_capacity(initial_cap);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| ErrorDetails::io_error("failed to read workbook file", &e))?;
    if (bytes.len() as u64) > max_bytes {
        return Err(ErrorDetails::simple(
            "input_too_large",
            format!("input file exceeds configured {max_bytes}-byte limit"),
            "input",
            Some(format!("input file exceeds {max_bytes}-byte limit")),
        ));
    }
    Ok(bytes)
}

/// Open a regular file for streaming after validating `metadata.is_file()`
/// before and after opening so directories, FIFOs, and non-regular files fail
/// closed with `RxlsError(kind="io_error")` instead of blocking or surfacing
/// opaque ZIP errors.
pub(crate) fn open_regular_file(path: &Path) -> Result<std::fs::File, ErrorDetails> {
    use std::fs::File;

    let pre_meta = std::fs::metadata(path)
        .map_err(|e| ErrorDetails::io_error("failed to inspect workbook file", &e))?;
    if !pre_meta.is_file() {
        return Err(ErrorDetails::simple(
            "io_error",
            "workbook path must refer to a regular file",
            "path",
            None,
        ));
    }
    let file =
        File::open(path).map_err(|e| ErrorDetails::io_error("failed to open workbook file", &e))?;
    let metadata = file
        .metadata()
        .map_err(|e| ErrorDetails::io_error("failed to inspect workbook file", &e))?;
    if !metadata.is_file() {
        return Err(ErrorDetails::simple(
            "io_error",
            "workbook path must refer to a regular file",
            "path",
            None,
        ));
    }
    Ok(file)
}

/// Pre-validate a ZIP container's central-directory declared uncompressed sizes
/// against a tighter `max_inflated_bytes` budget without double-parsing.
pub(crate) fn check_zip_declared_inflated_bytes(
    bytes: &[u8],
    max_inflated_bytes: u64,
) -> Result<(), ErrorDetails> {
    const EOCD_SIG: [u8; 4] = [0x50, 0x4B, 0x05, 0x06];
    const CD_SIG: [u8; 4] = [0x50, 0x4B, 0x01, 0x02];
    const MAX_SCAN_ENTRIES: usize = 65_536;

    if !bytes.starts_with(b"PK") {
        return Ok(());
    }
    if bytes.len() < 22 {
        return Ok(());
    }
    let search_start = bytes.len().saturating_sub(22 + 65_535);
    let mut eocd_pos = None;
    let mut pos = bytes.len() - 22;
    loop {
        if pos.checked_add(4).and_then(|end| bytes.get(pos..end)) == Some(&EOCD_SIG) {
            let comment_len = u16::from_le_bytes([bytes[pos + 20], bytes[pos + 21]]) as usize;
            if pos.checked_add(22).and_then(|v| v.checked_add(comment_len)) == Some(bytes.len()) {
                eocd_pos = Some(pos);
                break;
            }
        }
        if pos == search_start {
            break;
        }
        pos -= 1;
    }
    let Some(eocd) = eocd_pos else {
        return Ok(());
    };
    let entry_count = u16::from_le_bytes([bytes[eocd + 10], bytes[eocd + 11]]) as usize;
    let cd_offset = u32::from_le_bytes([
        bytes[eocd + 16],
        bytes[eocd + 17],
        bytes[eocd + 18],
        bytes[eocd + 19],
    ]) as usize;

    let mut cursor = cd_offset;
    let mut total_uncompressed: u64 = 0;

    for _ in 0..entry_count.min(MAX_SCAN_ENTRIES) {
        if cursor.checked_add(4).and_then(|end| bytes.get(cursor..end)) != Some(&CD_SIG) {
            break;
        }
        let Some(header_end) = cursor.checked_add(46) else {
            break;
        };
        if header_end > bytes.len() {
            break;
        }
        let uncompressed_size = u64::from(u32::from_le_bytes([
            bytes[cursor + 24],
            bytes[cursor + 25],
            bytes[cursor + 26],
            bytes[cursor + 27],
        ]));
        total_uncompressed = total_uncompressed.saturating_add(uncompressed_size);
        if total_uncompressed > max_inflated_bytes {
            return Err(ErrorDetails::simple(
                "zip",
                format!(
                    "ZIP package declared inflated size exceeds configured {max_inflated_bytes}-byte limit"
                ),
                "container",
                Some(format!(
                    "declared inflated size exceeds {max_inflated_bytes} bytes"
                )),
            ));
        }
        let name_len = u16::from_le_bytes([bytes[cursor + 28], bytes[cursor + 29]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[cursor + 30], bytes[cursor + 31]]) as usize;
        let comment_len = u16::from_le_bytes([bytes[cursor + 32], bytes[cursor + 33]]) as usize;
        let Some(next) = header_end
            .checked_add(name_len)
            .and_then(|v| v.checked_add(extra_len))
            .and_then(|v| v.checked_add(comment_len))
        else {
            break;
        };
        cursor = next;
    }
    Ok(())
}

/// Detect the workbook format from raw container bytes and an optional path hint.
///
/// Performs a bounded central-directory scan for ZIP containers so `.xlsx`,
/// `.xlsm`, `.xlsb`, and `.ods` are distinguished deterministically without
/// inflating any ZIP payloads.
pub(crate) fn detect_format(bytes: &[u8], path_hint: Option<&Path>) -> &'static str {
    const OLE2_MAGIC: &[u8] = &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    if bytes.starts_with(OLE2_MAGIC) {
        return "xls";
    }

    if bytes.starts_with(b"PK") {
        let probe = probe_zip_format(bytes);
        if let Some(detected) = probe {
            if detected == "xlsx"
                && path_hint
                    .and_then(Path::extension)
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("xlsm"))
            {
                return "xlsm";
            }
            return detected;
        }
        if let Some(ext) = path_hint
            .and_then(Path::extension)
            .and_then(|ext| ext.to_str())
        {
            if ext.eq_ignore_ascii_case("xlsx") {
                return "xlsx";
            }
            if ext.eq_ignore_ascii_case("xlsm") {
                return "xlsm";
            }
            if ext.eq_ignore_ascii_case("xlsb") {
                return "xlsb";
            }
            if ext.eq_ignore_ascii_case("ods") {
                return "ods";
            }
        }
        return "zip-spreadsheet";
    }

    // Non-ZIP workbooks that succeeded `Workbook::open` are legacy BIFF `.xls`.
    "xls"
}

fn probe_zip_format(bytes: &[u8]) -> Option<&'static str> {
    // ZIP End of Central Directory signature (`PK\x05\x06`), searched within
    // the standard 22 + 65535 byte trailing window.
    const EOCD_SIG: [u8; 4] = [0x50, 0x4B, 0x05, 0x06];
    const CD_SIG: [u8; 4] = [0x50, 0x4B, 0x01, 0x02];
    const MAX_SCAN_ENTRIES: usize = 65_536;

    if bytes.len() < 22 {
        return None;
    }
    let search_start = bytes.len().saturating_sub(22 + 65_535);
    let mut eocd_pos = None;
    let mut pos = bytes.len() - 22;
    loop {
        if bytes.get(pos..pos + 4) == Some(&EOCD_SIG) {
            let comment_len = u16::from_le_bytes([bytes[pos + 20], bytes[pos + 21]]) as usize;
            if pos + 22 + comment_len == bytes.len() {
                eocd_pos = Some(pos);
                break;
            }
        }
        if pos == search_start {
            break;
        }
        pos -= 1;
    }
    let eocd = eocd_pos?;
    let entry_count = u16::from_le_bytes([bytes[eocd + 10], bytes[eocd + 11]]) as usize;
    let cd_offset = u32::from_le_bytes([
        bytes[eocd + 16],
        bytes[eocd + 17],
        bytes[eocd + 18],
        bytes[eocd + 19],
    ]) as usize;

    let mut cursor = cd_offset;
    let mut has_workbook_bin = false;
    let mut has_workbook_xml = false;
    let mut has_vba = false;
    let mut has_content_xml = false;

    for _ in 0..entry_count.min(MAX_SCAN_ENTRIES) {
        if cursor.checked_add(4).and_then(|end| bytes.get(cursor..end)) != Some(&CD_SIG) {
            break;
        }
        let Some(name_start) = cursor.checked_add(46) else {
            break;
        };
        if name_start > bytes.len() {
            break;
        }
        let name_len = u16::from_le_bytes([bytes[cursor + 28], bytes[cursor + 29]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[cursor + 30], bytes[cursor + 31]]) as usize;
        let comment_len = u16::from_le_bytes([bytes[cursor + 32], bytes[cursor + 33]]) as usize;
        let Some(name_end) = name_start.checked_add(name_len) else {
            break;
        };
        let Some(name_bytes) = bytes.get(name_start..name_end) else {
            break;
        };
        if let Ok(name) = std::str::from_utf8(name_bytes) {
            let trimmed = name.trim_start_matches('/');
            if trimmed.eq_ignore_ascii_case("xl/workbook.bin") {
                has_workbook_bin = true;
            } else if trimmed.eq_ignore_ascii_case("xl/workbook.xml") {
                has_workbook_xml = true;
            } else if trimmed.eq_ignore_ascii_case("xl/vbaproject.bin") {
                has_vba = true;
            } else if trimmed.eq_ignore_ascii_case("content.xml") {
                has_content_xml = true;
            }
        }
        let Some(next) = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
        else {
            break;
        };
        cursor = next;
    }

    if has_workbook_bin {
        Some("xlsb")
    } else if has_content_xml && !has_workbook_xml {
        Some("ods")
    } else if has_vba {
        Some("xlsm")
    } else if has_workbook_xml {
        Some("xlsx")
    } else {
        None
    }
}

/// Convert `rxls::EditReadOnlyReason` to its stable snake_case string code.
pub(crate) fn read_only_reason_code(reason: &rxls::EditReadOnlyReason) -> &'static str {
    match reason {
        rxls::EditReadOnlyReason::LegacyBiff => "legacy_biff",
        rxls::EditReadOnlyReason::BinaryPackage => "binary_package",
        rxls::EditReadOnlyReason::OpenDocument => "open_document",
        rxls::EditReadOnlyReason::PackageMetadataLoss => "package_metadata_loss",
    }
}

/// Atomically write bytes to `path` via a sibling temporary file.
pub(crate) fn atomic_write_file(path: &Path, bytes: &[u8]) -> Result<(), ErrorDetails> {
    use std::ffi::OsString;
    use std::fs::{self, File, OpenOptions};
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    let file_name = path.file_name().ok_or_else(|| {
        ErrorDetails::invalid_argument("output path must include a file name", "path")
    })?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let mut opened: Option<(PathBuf, File)> = None;
    for _ in 0..128 {
        let ordinal = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut temp_name = OsString::from(".");
        temp_name.push(file_name);
        temp_name.push(format!(".rxls-py-tmp-{}-{ordinal}", std::process::id()));
        let temp_path = parent.join(temp_name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
        {
            Ok(file) => {
                opened = Some((temp_path, file));
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(ErrorDetails::io_error(
                    "failed to create temporary file",
                    &err,
                ))
            }
        }
    }
    let (temp_path, mut temp_file) = opened.ok_or_else(|| {
        ErrorDetails::simple(
            "io_error",
            "could not allocate a unique temporary file for atomic save",
            "path",
            None,
        )
    })?;

    if let Err(err) = temp_file
        .write_all(bytes)
        .and_then(|()| temp_file.sync_all())
    {
        drop(temp_file);
        let _ = fs::remove_file(&temp_path);
        return Err(ErrorDetails::io_error(
            "failed to write temporary file",
            &err,
        ));
    }
    drop(temp_file);

    if let Err(err) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(ErrorDetails::io_error(
            "failed to atomically replace output file",
            &err,
        ));
    }

    #[cfg(unix)]
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }

    Ok(())
}

/// Normalize a path (resolving symlinks on existing files or parent directory)
/// for reliable same-file comparison across platforms.
pub(crate) fn normalized_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };
    if let (Some(parent), Some(name)) = (absolute.parent(), absolute.file_name()) {
        if let Ok(canonical_parent) = std::fs::canonicalize(parent) {
            return canonical_parent.join(name);
        }
    }
    absolute
}

/// Compare two normalized paths for equality, respecting case-insensitivity on Windows.
pub(crate) fn paths_refer_to_same_file(a: &Path, b: &Path) -> bool {
    let na = normalized_path(a);
    let nb = normalized_path(b);
    #[cfg(windows)]
    {
        na.to_string_lossy()
            .eq_ignore_ascii_case(&nb.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        na == nb
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_core_errors_like_wasm() {
        let details = ErrorDetails::from_rxls_error(&rxls::Error::Biff("truncated record"));
        assert_eq!(details.kind, "biff");
        assert_eq!(details.location, "workbook");
        assert_eq!(details.cause.as_deref(), Some("truncated record"));

        let out_of_range = ErrorDetails::from_rxls_error(&rxls::Error::SheetOutOfRange);
        assert_eq!(out_of_range.kind, "sheet_out_of_range");
        assert_eq!(out_of_range.location, "sheet_index");

        let too_large = ErrorDetails::from_rxls_error(&rxls::Error::ExportOutputTooLarge {
            format: "HTML",
            limit: 64,
        });
        assert_eq!(too_large.kind, "output_too_large");
        assert_eq!(too_large.location, "output");
    }

    #[test]
    fn maps_write_error_coordinates() {
        let details = ErrorDetails::from_write_error(&rxls::WriteError::CellOutOfGrid {
            row: 2_000_000,
            col: 5,
        });
        assert_eq!(details.kind, "cell_out_of_grid");
        assert_eq!(details.location, "write");
        assert_eq!(details.row, Some(2_000_000));
        assert_eq!(details.col, Some(5));
    }

    #[test]
    fn detects_authored_xlsx_format() {
        let mut wb = rxls::Workbook::new();
        wb.add_sheet("S").write(0, 0, "hello");
        let bytes = wb.to_xlsx();
        assert_eq!(detect_format(&bytes, None), "xlsx");
    }

    #[test]
    fn datetime_serial_roundtrips_1900_and_1904() {
        // 1900 system including phantom leap day boundary.
        assert_eq!(
            datetime_parts_to_excel_serial(1900, 1, 1, 0, 0, 0, 0, false).unwrap(),
            1.0
        );
        assert_eq!(
            datetime_parts_to_excel_serial(1900, 2, 28, 0, 0, 0, 0, false).unwrap(),
            59.0
        );
        assert_eq!(
            datetime_parts_to_excel_serial(1900, 3, 1, 0, 0, 0, 0, false).unwrap(),
            61.0
        );
        let s1900 = datetime_parts_to_excel_serial(2024, 3, 15, 12, 30, 0, 0, false).unwrap();
        assert!((s1900 - (45366.0 + 12.5 / 24.0)).abs() < 1e-12);
        let dt = rxls::excel_serial_to_datetime(s1900, false).unwrap();
        assert_eq!(
            (dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second),
            (2024, 3, 15, 12, 30, 0)
        );

        // 1904 system.
        assert_eq!(
            datetime_parts_to_excel_serial(1904, 1, 1, 0, 0, 0, 0, true).unwrap(),
            0.0
        );
        let s1904 = datetime_parts_to_excel_serial(2024, 3, 15, 0, 0, 0, 0, true).unwrap();
        assert_eq!(s1904, 43904.0);
        let dt4 = rxls::excel_serial_to_datetime(s1904, true).unwrap();
        assert_eq!((dt4.year, dt4.month, dt4.day), (2024, 3, 15));
    }

    #[test]
    fn package_inventory_matches_from_workbook_with_package() {
        let mut wb = rxls::Workbook::new();
        wb.add_sheet("S").write(0, 0, "ok");
        let bytes = wb.to_xlsx();
        let inv = extract_package_inventory(&bytes).unwrap();
        let mut via_inv = rxls::WorkbookReport::from_workbook("xlsx", &wb);
        inv.apply_to_report(&mut via_inv);
        let via_pkg = rxls::WorkbookReport::from_workbook_with_package("xlsx", &wb, &bytes);
        assert_eq!(via_inv.to_json(), via_pkg.to_json());
    }
}
