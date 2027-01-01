"""PEP 561 type stubs for the ``rxls`` Python bindings (PyPI ``rxls-py``)."""

from __future__ import annotations

import os
from types import TracebackType
from typing import Any, Literal, Optional, Sequence, Tuple, Union

__version__: str
DEFAULT_EXPORT_MAX_BYTES: int

BytesLike = Union[bytes, bytearray, memoryview]
PathLike = Union[str, os.PathLike[str]]
ColorLike = Union[str, Tuple[int, int, int]]
ScalarValue = Union[str, int, float, bool]
CellValue = Union[str, float, bool, None]
CellKind = Literal["text", "number", "date", "boolean", "error", "empty"]
SheetType = Literal["worksheet", "chart", "dialog", "macro", "vba"]
SheetVisibility = Literal["visible", "hidden", "very_hidden"]
CsvNewline = Literal["lf", "crlf", "\n", "\r\n"]
CsvFormulaPolicy = Literal["preserve", "escape"]
RichTextRun = Union[str, Tuple[str, Optional["Format"]]]

class RxlsError(Exception):
    """Typed exception raised by rxls for parse, export, authoring, edit, and I/O failures."""

    kind: str
    message: str
    location: str
    cause: Optional[str]
    sheet: Optional[str]
    row: Optional[int]
    col: Optional[int]

    def __init__(
        self,
        message: str,
        *,
        kind: str = "unknown",
        location: str = "workbook",
        cause: Optional[str] = None,
        sheet: Optional[str] = None,
        row: Optional[int] = None,
        col: Optional[int] = None,
    ) -> None: ...

class OpenOptions:
    """Configuration options for opening workbooks and streaming readers."""

    def __init__(
        self,
        *,
        codepage: Optional[int] = None,
        max_retained_bytes: Optional[int] = None,
        max_inflated_bytes: Optional[int] = None,
        max_style_bytes: Optional[int] = None,
        max_image_bytes: Optional[int] = None,
        max_sheets: Optional[int] = None,
        sheet_names: Optional[Sequence[str]] = None,
    ) -> None: ...
    @property
    def codepage(self) -> Optional[int]: ...
    @property
    def max_retained_bytes(self) -> int: ...
    @property
    def max_inflated_bytes(self) -> int: ...
    @property
    def max_style_bytes(self) -> int: ...
    @property
    def max_image_bytes(self) -> int: ...
    @property
    def max_sheets(self) -> int: ...
    @property
    def sheet_names(self) -> Optional[list[str]]: ...

class Format:
    """Immutable cell format builder for styled ``.xlsx`` authoring."""

    def __init__(
        self,
        *,
        font_name: Optional[str] = None,
        size: Optional[int] = None,
        color: Optional[ColorLike] = None,
        bold: bool = False,
        italic: bool = False,
        underline: bool = False,
        strikethrough: bool = False,
        fill: Optional[ColorLike] = None,
        num_fmt: Optional[str] = None,
        wrap: bool = False,
        align: Optional[str] = None,
        valign: Optional[str] = None,
        indent: Optional[int] = None,
        shrink_to_fit: bool = False,
        text_rotation: Optional[int] = None,
        border_top: Optional[str] = None,
        border_bottom: Optional[str] = None,
        border_left: Optional[str] = None,
        border_right: Optional[str] = None,
        locked: Optional[bool] = None,
        hidden: bool = False,
    ) -> None: ...
    def with_bold(self) -> Format: ...
    def with_italic(self) -> Format: ...
    def with_font_name(self, name: str) -> Format: ...
    def with_size(self, points: int) -> Format: ...
    def with_color(self, color: ColorLike) -> Format: ...
    def with_fill(self, color: ColorLike) -> Format: ...
    def with_num_fmt(self, code: str) -> Format: ...
    def with_wrap(self) -> Format: ...
    def with_align(self, align: str) -> Format: ...
    def with_valign(self, valign: str) -> Format: ...
    def merge(self, overlay: Format) -> Format: ...

class Cell:
    """Typed worksheet cell snapshot."""

    @property
    def row(self) -> int: ...
    @property
    def col(self) -> int: ...
    @property
    def kind(self) -> CellKind: ...
    @property
    def value(self) -> CellValue: ...
    @property
    def display_text(self) -> str: ...
    @property
    def formula(self) -> Optional[str]: ...
    @property
    def is_formula(self) -> bool: ...
    def as_datetime_tuple(self) -> Optional[Tuple[int, int, int, int, int, int]]: ...

class Sheet:
    """Worksheet handle belonging to a ``Workbook``."""

    @property
    def name(self) -> str: ...
    @property
    def sheet_type(self) -> SheetType: ...
    @property
    def visible(self) -> SheetVisibility: ...
    @property
    def is_hidden(self) -> bool: ...
    @property
    def dimensions(self) -> Optional[Tuple[int, int, int, int]]: ...
    @property
    def max_row(self) -> Optional[int]: ...
    @property
    def max_col(self) -> Optional[int]: ...
    def cells(self) -> list[Cell]: ...
    def rows(self) -> list[list[Cell]]: ...
    def cell(self, row: int, col: int) -> Optional[Cell]: ...
    def merged_ranges(self) -> list[Tuple[int, int, int, int]]: ...
    def hyperlinks(self) -> list[Tuple[int, int, str]]: ...
    def text(self) -> str: ...
    def to_csv(
        self,
        *,
        cell_range: Optional[str] = None,
        delimiter: str = ",",
        newline: CsvNewline = "lf",
        bom: bool = False,
        formula_policy: CsvFormulaPolicy = "preserve",
        max_output_bytes: int = DEFAULT_EXPORT_MAX_BYTES,
    ) -> str: ...
    def to_html(self, *, max_output_bytes: int = DEFAULT_EXPORT_MAX_BYTES) -> str: ...
    def to_markdown(self, *, max_output_bytes: int = DEFAULT_EXPORT_MAX_BYTES) -> str: ...
    def write(
        self,
        row: int,
        col: int,
        value: ScalarValue,
        *,
        format: Optional[Format] = None,
    ) -> None: ...
    def write_date(
        self,
        row: int,
        col: int,
        serial: float,
        *,
        format: Optional[Format] = None,
    ) -> None: ...
    def write_formula(
        self,
        row: int,
        col: int,
        formula: str,
        cached: Optional[ScalarValue] = None,
        *,
        format: Optional[Format] = None,
    ) -> None: ...
    def write_rich_text(
        self,
        row: int,
        col: int,
        runs: Sequence[RichTextRun],
        *,
        format: Optional[Format] = None,
    ) -> None: ...
    def write_url(
        self,
        row: int,
        col: int,
        url: str,
        text: Optional[str] = None,
        *,
        format: Optional[Format] = None,
    ) -> None: ...
    def merge(self, first_row: int, first_col: int, last_row: int, last_col: int) -> None: ...
    def merge_range(
        self,
        first_row: int,
        first_col: int,
        last_row: int,
        last_col: int,
        value: str,
        *,
        format: Optional[Format] = None,
    ) -> None: ...
    def set_column_width(self, col: int, width: float) -> None: ...
    def set_row_height(self, row: int, points: float) -> None: ...
    def freeze_panes(self, row: int, col: int) -> None: ...
    def set_autofilter(
        self, first_row: int, first_col: int, last_row: int, last_col: int
    ) -> None: ...
    def hide(self) -> None: ...
    def hide_very(self) -> None: ...
    def set_tab_color(self, color: ColorLike) -> None: ...
    def set_autofit(self) -> None: ...

class Workbook:
    """Workbook supporting reading, exporting, and styled ``.xlsx`` authoring."""

    @property
    def format(self) -> str: ...
    @property
    def truncated(self) -> bool: ...
    @property
    def date1904(self) -> bool: ...
    def sheet_names(self) -> list[str]: ...
    def sheets(self) -> list[Sheet]: ...
    def sheet(self, name_or_index: Union[int, str]) -> Sheet: ...
    def text(self) -> str: ...
    def report_json(self) -> str: ...
    def report(self) -> dict[str, Any]: ...
    def properties(self) -> dict[str, Optional[str]]: ...
    def defined_names(self) -> list[Tuple[str, str]]: ...
    def local_defined_names(self) -> list[Tuple[str, str, str]]: ...
    def evaluate_cell(self, sheet_name: str, row: int, col: int) -> dict[str, Any]: ...
    def to_csv(
        self,
        sheet: Optional[Union[int, str]] = None,
        *,
        sheet_name: Optional[str] = None,
        cell_range: Optional[str] = None,
        delimiter: str = ",",
        newline: CsvNewline = "lf",
        bom: bool = False,
        formula_policy: CsvFormulaPolicy = "preserve",
        max_output_bytes: int = DEFAULT_EXPORT_MAX_BYTES,
    ) -> str: ...
    def to_html(
        self,
        sheet: Optional[Union[int, str]] = None,
        *,
        sheet_name: Optional[str] = None,
        max_output_bytes: int = DEFAULT_EXPORT_MAX_BYTES,
    ) -> str: ...
    def to_markdown(
        self,
        sheet: Optional[Union[int, str]] = None,
        *,
        sheet_name: Optional[str] = None,
        max_output_bytes: int = DEFAULT_EXPORT_MAX_BYTES,
    ) -> str: ...
    def add_sheet(self, name: str) -> Sheet: ...
    def set_properties(
        self,
        *,
        title: Optional[str] = None,
        subject: Optional[str] = None,
        creator: Optional[str] = None,
        keywords: Optional[str] = None,
        description: Optional[str] = None,
        last_modified_by: Optional[str] = None,
        company: Optional[str] = None,
        created: Optional[str] = None,
    ) -> None: ...
    def define_name(self, name: str, refers_to: str) -> None: ...
    def define_local_name(self, sheet: str, name: str, refers_to: str) -> None: ...
    def set_active_sheet(self, index: int) -> None: ...
    def to_xlsx(self) -> bytes: ...
    def to_xlsx_checked(self) -> bytes: ...
    def save_xlsx(
        self,
        path: PathLike,
        *,
        checked: bool = True,
        overwrite: bool = False,
    ) -> None: ...

class SpreadsheetTransaction:
    """Context manager providing atomic commit/rollback for ``Spreadsheet`` edits."""

    def __enter__(self) -> Spreadsheet: ...
    def __exit__(
        self,
        exc_type: Optional[type[BaseException]],
        exc_val: Optional[BaseException],
        exc_tb: Optional[TracebackType],
    ) -> bool: ...

class Spreadsheet:
    """Package-preserving editor for ``.xlsx`` and ``.xlsm`` workbooks."""

    @property
    def format(self) -> str: ...
    @property
    def can_edit(self) -> bool: ...
    @property
    def read_only_reason(self) -> Optional[str]: ...
    def edit_capability(self) -> str: ...
    def edited_parts(self) -> list[str]: ...
    def workbook(self) -> Workbook: ...
    def set_cell(self, sheet_name: str, row: int, col: int, value: ScalarValue) -> None: ...
    def set_cell_date(self, sheet_name: str, row: int, col: int, serial: float) -> None: ...
    def set_cell_error(self, sheet_name: str, row: int, col: int, error: str) -> None: ...
    def set_cell_range(
        self,
        sheet_name: str,
        start_row: int,
        start_col: int,
        values: Sequence[Sequence[Optional[ScalarValue]]],
    ) -> None: ...
    def set_formula(
        self,
        sheet_name: str,
        row: int,
        col: int,
        formula: str,
        cached: Optional[ScalarValue] = None,
    ) -> None: ...
    def set_formula_cached_values(
        self,
        updates: Sequence[Tuple[str, int, int, ScalarValue]],
    ) -> None: ...
    def clear_cell(self, sheet_name: str, row: int, col: int) -> None: ...
    def clear_range(
        self,
        sheet_name: str,
        start_row: int,
        start_col: int,
        end_row: int,
        end_col: int,
    ) -> None: ...
    def append_row(self, sheet_name: str, values: Sequence[ScalarValue]) -> int: ...
    def merge_cells(
        self,
        sheet_name: str,
        first_row: int,
        first_col: int,
        last_row: int,
        last_col: int,
    ) -> None: ...
    def unmerge_cells(
        self,
        sheet_name: str,
        first_row: int,
        first_col: int,
        last_row: int,
        last_col: int,
    ) -> None: ...
    def set_row_height(self, sheet_name: str, row: int, points: float) -> None: ...
    def set_row_hidden(self, sheet_name: str, row: int, hidden: bool) -> None: ...
    def set_column_width(self, sheet_name: str, col: int, width: float) -> None: ...
    def set_column_hidden(self, sheet_name: str, col: int, hidden: bool) -> None: ...
    def set_freeze_panes(self, sheet_name: str, row: int, col: int) -> None: ...
    def clear_freeze_panes(self, sheet_name: str) -> None: ...
    def rename_sheet(self, old_name: str, new_name: str) -> None: ...
    def add_sheet(self, name: str) -> None: ...
    def delete_sheet(self, name: str) -> None: ...
    def set_sheet_visibility(self, sheet_name: str, visible: SheetVisibility) -> None: ...
    def set_active_sheet(self, sheet_name: str) -> None: ...
    def set_defined_name(self, name: str, refers_to: str) -> None: ...
    def set_document_properties(
        self,
        *,
        title: Optional[str] = None,
        subject: Optional[str] = None,
        creator: Optional[str] = None,
        keywords: Optional[str] = None,
        description: Optional[str] = None,
        last_modified_by: Optional[str] = None,
        company: Optional[str] = None,
        created: Optional[str] = None,
    ) -> None: ...
    def transaction(self) -> SpreadsheetTransaction: ...
    def save(self) -> bytes: ...
    def save_to(self, path: PathLike, *, overwrite: bool = False) -> None: ...

class WorkbookReader:
    """Lazy metadata and bounded worksheet cell streamer for ``.xlsx`` and ``.xlsb``."""

    def sheet_names(self) -> list[str]: ...
    def sheet_metadata(self) -> list[dict[str, str]]: ...
    @property
    def date1904(self) -> bool: ...
    @property
    def inflated_bytes_used(self) -> int: ...
    @property
    def remaining_inflated_bytes(self) -> int: ...
    def read_worksheet_cells(
        self,
        sheet: Optional[Union[int, str]] = None,
        *,
        limit: Optional[int] = None,
    ) -> list[Cell]: ...

def open(
    data: BytesLike,
    *,
    options: Optional[OpenOptions] = None,
) -> Workbook: ...
def open_path(
    path: PathLike,
    *,
    options: Optional[OpenOptions] = None,
) -> Workbook: ...
def extract_text(
    data: BytesLike,
    *,
    options: Optional[OpenOptions] = None,
) -> str: ...
def open_editable(
    data: BytesLike,
    *,
    options: Optional[OpenOptions] = None,
) -> Spreadsheet: ...
def open_editable_path(
    path: PathLike,
    *,
    options: Optional[OpenOptions] = None,
) -> Spreadsheet: ...
def create_workbook() -> Workbook: ...
def open_reader(
    data: BytesLike,
    *,
    options: Optional[OpenOptions] = None,
) -> WorkbookReader: ...
def open_reader_path(
    path: PathLike,
    *,
    options: Optional[OpenOptions] = None,
) -> WorkbookReader: ...
