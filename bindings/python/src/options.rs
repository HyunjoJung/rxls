//! Python wrapper for `rxls::OpenOptions`.

use pyo3::prelude::*;

/// Configuration options for opening workbooks and streaming readers.
#[pyclass(name = "OpenOptions", module = "rxls")]
#[derive(Debug, Clone)]
pub(crate) struct PyOpenOptions {
    inner: rxls::OpenOptions,
    explicit_codepage: bool,
    explicit_max_retained_bytes: bool,
    explicit_max_style_bytes: bool,
    explicit_max_image_bytes: bool,
    explicit_sheet_names: bool,
}

impl PartialEq for PyOpenOptions {
    fn eq(&self, other: &Self) -> bool {
        self.inner == other.inner
    }
}

impl Eq for PyOpenOptions {}

impl PyOpenOptions {
    /// Borrow the underlying `rxls::OpenOptions`.
    pub(crate) fn as_rust(&self) -> &rxls::OpenOptions {
        &self.inner
    }

    pub(crate) fn has_explicit_codepage(&self) -> bool {
        self.explicit_codepage
    }

    pub(crate) fn has_explicit_max_retained_bytes(&self) -> bool {
        self.explicit_max_retained_bytes
    }

    pub(crate) fn has_explicit_max_style_bytes(&self) -> bool {
        self.explicit_max_style_bytes
    }

    pub(crate) fn has_explicit_max_image_bytes(&self) -> bool {
        self.explicit_max_image_bytes
    }

    pub(crate) fn has_explicit_sheet_names(&self) -> bool {
        self.explicit_sheet_names
    }
}

#[pymethods]
impl PyOpenOptions {
    #[new]
    #[pyo3(signature = (
        *,
        codepage = None,
        max_retained_bytes = None,
        max_inflated_bytes = None,
        max_style_bytes = None,
        max_image_bytes = None,
        max_sheets = None,
        sheet_names = None,
    ))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        codepage: Option<u16>,
        max_retained_bytes: Option<usize>,
        max_inflated_bytes: Option<u64>,
        max_style_bytes: Option<usize>,
        max_image_bytes: Option<usize>,
        max_sheets: Option<usize>,
        sheet_names: Option<Vec<String>>,
    ) -> Self {
        let explicit_codepage = codepage.is_some();
        let explicit_max_retained_bytes = max_retained_bytes.is_some();
        let explicit_max_style_bytes = max_style_bytes.is_some();
        let explicit_max_image_bytes = max_image_bytes.is_some();
        let explicit_sheet_names = sheet_names.is_some();

        let mut opts = rxls::OpenOptions::new();
        if let Some(cp) = codepage {
            opts = opts.codepage(cp);
        }
        if let Some(bytes) = max_retained_bytes {
            opts = opts.max_retained_bytes(bytes);
        }
        if let Some(bytes) = max_inflated_bytes {
            opts = opts.max_inflated_bytes(bytes);
        }
        if let Some(bytes) = max_style_bytes {
            opts = opts.max_style_bytes(bytes);
        }
        if let Some(bytes) = max_image_bytes {
            opts = opts.max_image_bytes(bytes);
        }
        if let Some(count) = max_sheets {
            opts = opts.max_sheets(count);
        }
        if let Some(names) = sheet_names {
            opts = opts.sheet_names(names);
        }
        Self {
            inner: opts,
            explicit_codepage,
            explicit_max_retained_bytes,
            explicit_max_style_bytes,
            explicit_max_image_bytes,
            explicit_sheet_names,
        }
    }

    /// Forced ANSI codepage override for legacy BIFF5/7 `.xls` files.
    #[getter]
    fn codepage(&self) -> Option<u16> {
        self.inner.codepage_override()
    }

    /// Workbook-wide retained cell and metadata memory budget in bytes.
    #[getter]
    fn max_retained_bytes(&self) -> usize {
        self.inner.retained_bytes_limit()
    }

    /// Cumulative ZIP inflated-bytes limit across package entries in bytes.
    #[getter]
    fn max_inflated_bytes(&self) -> u64 {
        self.inner.inflated_bytes_limit()
    }

    /// Workbook-wide retained style-clone budget in bytes.
    #[getter]
    fn max_style_bytes(&self) -> usize {
        self.inner.style_bytes_limit()
    }

    /// Workbook-wide retained embedded-image budget in bytes.
    #[getter]
    fn max_image_bytes(&self) -> usize {
        self.inner.image_bytes_limit()
    }

    /// Maximum number of worksheets accepted in one workbook.
    #[getter]
    fn max_sheets(&self) -> usize {
        self.inner.sheet_limit()
    }

    /// Optional worksheet name filter for selective DOM loading.
    #[getter]
    fn sheet_names(&self) -> Option<Vec<String>> {
        self.inner.selected_sheet_names().map(|s| s.to_vec())
    }

    fn __repr__(&self) -> String {
        format!(
            "OpenOptions(codepage={:?}, max_retained_bytes={}, max_inflated_bytes={}, max_style_bytes={}, max_image_bytes={}, max_sheets={}, sheet_names={:?})",
            self.inner.codepage_override(),
            self.inner.retained_bytes_limit(),
            self.inner.inflated_bytes_limit(),
            self.inner.style_bytes_limit(),
            self.inner.image_bytes_limit(),
            self.inner.sheet_limit(),
            self.inner.selected_sheet_names(),
        )
    }

    fn __eq__(&self, other: &Self) -> bool {
        self.inner == other.inner
    }
}
