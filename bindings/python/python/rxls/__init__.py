"""Native Rust spreadsheet toolkit for Python (PyPI package ``rxls-py``).

Reads ``.xls`` (BIFF8/5/7), ``.xlsx``, ``.xlsm``, ``.xlsb``, and ``.ods``,
authors styled ``.xlsx`` workbooks, exports bounded CSV/HTML/Markdown, and
performs lossless package-preserving edits on ``.xlsx``/``.xlsm`` files without
Excel, LibreOffice, or a JVM.
"""

from __future__ import annotations

from ._errors import RxlsError
from ._rxls import (
    DEFAULT_EXPORT_MAX_BYTES,
    Cell,
    Format,
    OpenOptions,
    Sheet,
    Spreadsheet,
    SpreadsheetTransaction,
    Workbook,
    WorkbookReader,
    __version__,
    create_workbook,
    extract_text,
    open,
    open_editable,
    open_editable_path,
    open_path,
    open_reader,
    open_reader_path,
)

__all__ = [
    "DEFAULT_EXPORT_MAX_BYTES",
    "Cell",
    "Format",
    "OpenOptions",
    "RxlsError",
    "Sheet",
    "Spreadsheet",
    "SpreadsheetTransaction",
    "Workbook",
    "WorkbookReader",
    "__version__",
    "create_workbook",
    "extract_text",
    "open",
    "open_editable",
    "open_editable_path",
    "open_path",
    "open_reader",
    "open_reader_path",
]
