//! Configuration options for opening workbooks and streaming readers.

use crate::{Result, Workbook};

/// Configuration options for opening a workbook or streaming reader.
///
/// Use [`OpenOptions::new`] (or [`Default::default`]) and chain builder methods
/// to customize resource budgets, legacy BIFF5/7 codepage decoding, or
/// selective worksheet loading before calling [`OpenOptions::open`] or
/// [`Workbook::open_with_options`].
///
/// Default resource bounds match `rxls` 0.2.x defaults:
/// - `max_retained_bytes`: 256 MiB
/// - `max_inflated_bytes`: 512 MiB
/// - `max_style_bytes`: 64 MiB
/// - `max_image_bytes`: 256 MiB
/// - `max_sheets`: 4,096
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenOptions {
    codepage: Option<u16>,
    max_retained_bytes: usize,
    max_inflated_bytes: u64,
    max_style_bytes: usize,
    max_image_bytes: usize,
    max_sheets: usize,
    sheet_names: Option<Vec<String>>,
}

impl Default for OpenOptions {
    fn default() -> Self {
        Self {
            codepage: None,
            max_retained_bytes: crate::MAX_TEXT_BYTES,
            max_inflated_bytes: crate::limits::MAX_WORKBOOK_INFLATED_BYTES,
            max_style_bytes: crate::limits::MAX_RETAINED_STYLE_BYTES,
            max_image_bytes: crate::limits::MAX_IMAGE_BYTES,
            max_sheets: crate::limits::MAX_SHEETS,
            sheet_names: None,
        }
    }
}

impl OpenOptions {
    /// Create a new [`OpenOptions`] with default resource budgets and settings.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Force the ANSI codepage used for legacy BIFF5/7 `.xls` 8-bit strings
    /// (for example `949` for Korean CP949). Ignored for BIFF8 and ZIP-based
    /// formats.
    #[must_use]
    pub fn codepage(mut self, codepage: u16) -> Self {
        self.codepage = Some(codepage);
        self
    }

    /// Set the workbook-wide retained cell and metadata memory budget in bytes
    /// (default: 256 MiB).
    ///
    /// When a workbook exceeds this budget during DOM loading, remaining cells
    /// or metadata are omitted and [`Workbook::text_truncated`] is set to
    /// `true`.
    #[must_use]
    pub fn max_retained_bytes(mut self, bytes: usize) -> Self {
        self.max_retained_bytes = bytes;
        self
    }

    /// Set the cumulative ZIP inflated-bytes limit across all package entries
    /// read from a ZIP-based workbook (`.xlsx`, `.xlsb`, `.ods`) in bytes
    /// (default: 512 MiB).
    ///
    /// Before inflating any entry, the ZIP central directory is pre-validated
    /// so packages whose declared uncompressed entry sizes exceed either this
    /// cumulative limit or the per-entry cap are rejected up front. When
    /// `bytes <= 512 MiB`, the per-entry cap is `min(256 MiB, bytes)`; when
    /// `bytes > 512 MiB`, the per-entry cap rises to `bytes` as well.
    #[must_use]
    pub fn max_inflated_bytes(mut self, bytes: u64) -> Self {
        self.max_inflated_bytes = bytes;
        self
    }

    /// Set the workbook-wide retained style-clone budget in bytes
    /// (default: 64 MiB).
    #[must_use]
    pub fn max_style_bytes(mut self, bytes: usize) -> Self {
        self.max_style_bytes = bytes;
        self
    }

    /// Set the workbook-wide retained embedded-image budget in bytes
    /// (default: 256 MiB).
    #[must_use]
    pub fn max_image_bytes(mut self, bytes: usize) -> Self {
        self.max_image_bytes = bytes;
        self
    }

    /// Set the maximum number of worksheets accepted in one workbook
    /// (default: 4,096).
    #[must_use]
    pub fn max_sheets(mut self, count: usize) -> Self {
        self.max_sheets = count;
        self
    }

    /// Restrict DOM loading to worksheets whose exact names appear in `names`.
    ///
    /// Unselected worksheet parts are not parsed or retained in
    /// [`Workbook::sheets`]. Workbook-level limits such as [`Self::max_sheets`]
    /// are still enforced against the full workbook manifest.
    #[must_use]
    pub fn sheet_names<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.sheet_names = Some(names.into_iter().map(Into::into).collect());
        self
    }

    /// Return the forced BIFF5/7 codepage override, if set.
    #[must_use]
    pub fn codepage_override(&self) -> Option<u16> {
        self.codepage
    }

    /// Return the configured retained memory budget in bytes.
    #[must_use]
    pub fn retained_bytes_limit(&self) -> usize {
        self.max_retained_bytes
    }

    /// Return the configured cumulative ZIP inflated-bytes limit in bytes.
    #[must_use]
    pub fn inflated_bytes_limit(&self) -> u64 {
        self.max_inflated_bytes
    }

    /// Return the configured retained style budget in bytes.
    #[must_use]
    pub fn style_bytes_limit(&self) -> usize {
        self.max_style_bytes
    }

    /// Return the configured retained embedded-image budget in bytes.
    #[must_use]
    pub fn image_bytes_limit(&self) -> usize {
        self.max_image_bytes
    }

    /// Return the configured maximum worksheet count.
    #[must_use]
    pub fn sheet_limit(&self) -> usize {
        self.max_sheets
    }

    /// Return the configured worksheet name filter, if any.
    #[must_use]
    pub fn selected_sheet_names(&self) -> Option<&[String]> {
        self.sheet_names.as_deref()
    }

    pub(crate) fn includes_sheet(&self, name: &str) -> bool {
        match &self.sheet_names {
            None => true,
            Some(selected) => selected.iter().any(|candidate| candidate == name),
        }
    }

    /// Open a workbook from raw bytes using these options.
    ///
    /// Equivalent to [`Workbook::open_with_options`].
    ///
    /// # Errors
    ///
    /// Returns a typed [`crate::Error`] for malformed, encrypted, unsupported,
    /// or over-budget input.
    ///
    /// # Panics
    ///
    /// This function does not intentionally panic for malformed input. Resource
    /// exhaustion remains outside Rust's recoverable error model.
    pub fn open(&self, bytes: &[u8]) -> Result<Workbook> {
        Workbook::open_with_options(bytes, self)
    }
}
