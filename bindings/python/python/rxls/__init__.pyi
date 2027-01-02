"""PEP 561 type stubs for the ``rxls`` Python bindings (PyPI ``rxls-py``)."""

from __future__ import annotations

import datetime
import os
from types import TracebackType
from typing import Any, Iterator, Literal, Optional, Sequence, Tuple, TypedDict, Union, overload

__version__: str
DEFAULT_EXPORT_MAX_BYTES: int

BytesLike = Union[bytes, bytearray, memoryview]
PathLike = Union[str, os.PathLike[str]]
ColorLike = Union[str, Tuple[int, int, int]]
DateLike = Union[datetime.datetime, datetime.date]
ScalarValue = Union[str, int, float, bool]
CellWriteValue = Union[ScalarValue, DateLike]
CellValue = Union[str, float, bool]
CellKind = Literal["text", "number", "date", "boolean", "error"]
DuplicateHeaderPolicy = Literal["suffix", "last", "error"]
RangeLike = Union[Tuple[int, int, int, int], str]
WorkbookFormat = Union[Literal["xls", "xlsx", "xlsm", "xlsb", "ods"], str]
SheetType = Literal["worksheet", "chart", "dialog", "macro", "vba"]
SheetVisibility = Literal["visible", "hidden", "very_hidden"]
HAlign = Literal["left", "center", "right"]
VAlign = Literal["top", "center", "middle", "bottom"]
BorderStyle = Literal["none", "thin", "medium", "thick", "double"]
CsvNewline = Literal["lf", "crlf", "\n", "\r\n"]
CsvFormulaPolicy = Literal["preserve", "escape"]
ReadOnlyReason = Literal[
    "legacy_biff",
    "binary_package",
    "open_document",
    "package_metadata_loss",
]
RxlsErrorKind = Union[
    Literal[
        "not_ole2",
        "legacy_biff",
        "cfb",
        "invalid_cfb",
        "missing_workbook",
        "biff",
        "zip",
        "unsupported_compression",
        "xml",
        "encrypted",
        "encrypted_package",
        "encrypted_open_document",
        "no_text",
        "sheet_out_of_range",
        "invalid_export_delimiter",
        "output_too_large",
        "work_limit_exceeded",
        "export_error",
        "cell_out_of_grid",
        "cell_under_merged_range",
        "non_finite_number",
        "invalid_formula_cached_value",
        "invalid_hyperlink_target",
        "cell_text_too_long",
        "invalid_sheet_name",
        "duplicate_sheet_name",
        "unknown_defined_name_sheet",
        "too_many_sheets",
        "merge_out_of_grid",
        "write_error",
        "invalid_argument",
        "overwrite_refused",
        "io_error",
        "read_only",
        "internal_error",
        "input_too_large",
        "unknown",
    ],
    str,
]
RichTextRun = Union[str, Tuple[str, Optional["Format"]]]

class DocumentProperties(TypedDict):
    """Workbook document properties returned by ``Workbook.properties()``."""

    title: Optional[str]
    subject: Optional[str]
    creator: Optional[str]
    keywords: Optional[str]
    description: Optional[str]
    last_modified_by: Optional[str]
    company: Optional[str]
    created: Optional[str]

class FormulaEvaluation(TypedDict):
    """Formula evaluation result returned by ``Workbook.evaluate_cell()``."""

    status: Literal["computed", "fallback"]
    kind: Union[CellKind, Literal["empty"]]
    value: Optional[CellValue]
    reason: Optional[str]

class SheetMetadata(TypedDict):
    """Worksheet metadata entry returned by ``WorkbookReader.sheet_metadata()``."""

    name: str
    sheet_type: SheetType
    visible: SheetVisibility

class Comment(TypedDict):
    """Legacy cell comment returned by ``Sheet.comments()``."""

    row: int
    col: int
    text: str
    author: Optional[str]

class TableInfo(TypedDict):
    """Worksheet table metadata returned by ``Sheet.tables()``."""

    name: str
    range: Tuple[int, int, int, int]
    columns: list[str]
    style: Optional[str]

class WorkbookReportStats(TypedDict):
    """Workbook-level numeric counters inside ``WorkbookReport``."""

    sheets: int
    cells: int
    formulas: int
    text_truncated: bool

class WorkbookReportFeatures(TypedDict):
    """Workbook and package feature inventory inside ``WorkbookReport``."""

    comments: int
    data_validations: int
    tables: int
    merged_ranges: int
    hyperlinks: int
    images: int
    charts: int
    sparklines: int
    conditional_formatting: int
    hidden_sheets: int
    frozen_panes: int
    page_setup: int
    protection: int
    pivot_tables: int
    vba_project: bool
    threaded_comments: int
    external_links: int
    custom_xml: int

class WorkbookReportEvaluation(TypedDict):
    """Formula evaluation summary inside ``WorkbookReport``."""

    computed: int
    errors: int
    cached: int
    unsupported: int
    truncated: bool
    by_reason: dict[str, int]

class WorkbookReportProvenance(TypedDict):
    """Parse provenance summary inside ``WorkbookReport``."""

    container: str
    recoveries: list[str]
    recoveries_truncated: bool
    partial: bool

class WorkbookReport(TypedDict):
    """Deterministic diagnose report returned by ``Workbook.report()``."""

    schema_version: int
    format: WorkbookFormat
    stats: WorkbookReportStats
    properties: DocumentProperties
    defined_names_count: int
    local_defined_names_count: int
    features: WorkbookReportFeatures
    evaluation: WorkbookReportEvaluation
    provenance: WorkbookReportProvenance
    warnings: list[str]

class RxlsError(Exception):
    """Typed exception raised by rxls for parse, export, authoring, edit, and I/O failures."""

    kind: RxlsErrorKind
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
        kind: RxlsErrorKind = "unknown",
        location: str = "workbook",
        cause: Optional[str] = None,
        sheet: Optional[str] = None,
        row: Optional[int] = None,
        col: Optional[int] = None,
    ) -> None: ...
    def __str__(self) -> str: ...
    def __repr__(self) -> str: ...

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
    def __eq__(self, other: object) -> bool: ...
    def __repr__(self) -> str: ...

class Format:
    """Immutable, hashable cell format builder for styled ``.xlsx`` authoring."""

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
        align: Optional[HAlign] = None,
        valign: Optional[VAlign] = None,
        indent: Optional[int] = None,
        shrink_to_fit: bool = False,
        text_rotation: Optional[int] = None,
        border_top: Optional[BorderStyle] = None,
        border_bottom: Optional[BorderStyle] = None,
        border_left: Optional[BorderStyle] = None,
        border_right: Optional[BorderStyle] = None,
        locked: Optional[bool] = None,
        hidden: bool = False,
    ) -> None: ...
    def with_bold(self) -> Format: ...
    def with_italic(self) -> Format: ...
    def with_underline(self, enabled: bool = True) -> Format: ...
    def with_strikethrough(self, enabled: bool = True) -> Format: ...
    def with_font_name(self, name: str) -> Format: ...
    def with_size(self, points: int) -> Format: ...
    def with_color(self, color: ColorLike) -> Format: ...
    def with_fill(self, color: ColorLike) -> Format: ...
    def with_num_fmt(self, code: str) -> Format: ...
    def with_wrap(self) -> Format: ...
    def with_align(self, align: HAlign) -> Format: ...
    def with_valign(self, valign: VAlign) -> Format: ...
    def merge(self, overlay: Format) -> Format: ...
    def __eq__(self, other: object) -> bool: ...
    def __hash__(self) -> int: ...
    def __repr__(self) -> str: ...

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
    def cached_value(self) -> Optional[CellValue]: ...
    @property
    def is_formula(self) -> bool: ...
    def as_datetime_tuple(self) -> Optional[Tuple[int, int, int, int, int, int]]: ...
    def as_datetime(self) -> Optional[datetime.datetime]:
        """Decode an Excel date serial into a naive ``datetime.datetime`` (honoring workbook ``date1904``).

        Returns ``None`` for non-date/non-numeric cells or serials outside ``0001-01-01..=9999-12-31``.
        """
        ...
    def as_date(self) -> Optional[datetime.date]:
        """Decode an Excel date serial into a ``datetime.date`` (honoring workbook ``date1904``).

        Returns ``None`` for non-date/non-numeric cells or serials outside ``0001-01-01..=9999-12-31``.
        """
        ...
    def __eq__(self, other: object) -> bool: ...
    def __repr__(self) -> str: ...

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
    @overload
    def iter_rows(
        self,
        *,
        min_row: Optional[int] = None,
        max_row: Optional[int] = None,
        min_col: Optional[int] = None,
        max_col: Optional[int] = None,
        values_only: Literal[False] = False,
        dense: Literal[True] = True,
    ) -> Iterator[list[Optional[Cell]]]: ...
    @overload
    def iter_rows(
        self,
        *,
        min_row: Optional[int] = None,
        max_row: Optional[int] = None,
        min_col: Optional[int] = None,
        max_col: Optional[int] = None,
        values_only: Literal[False] = False,
        dense: Literal[False],
    ) -> Iterator[list[Cell]]: ...
    @overload
    def iter_rows(
        self,
        *,
        min_row: Optional[int] = None,
        max_row: Optional[int] = None,
        min_col: Optional[int] = None,
        max_col: Optional[int] = None,
        values_only: Literal[True],
        dense: Literal[True] = True,
    ) -> Iterator[list[Optional[CellValue]]]: ...
    @overload
    def iter_rows(
        self,
        *,
        min_row: Optional[int] = None,
        max_row: Optional[int] = None,
        min_col: Optional[int] = None,
        max_col: Optional[int] = None,
        values_only: Literal[True],
        dense: Literal[False],
    ) -> Iterator[list[CellValue]]: ...
    def iter_rows(
        self,
        *,
        min_row: Optional[int] = None,
        max_row: Optional[int] = None,
        min_col: Optional[int] = None,
        max_col: Optional[int] = None,
        values_only: bool = False,
        dense: bool = True,
    ) -> Iterator[list[Any]]: ...
    @overload
    def to_dicts(
        self,
        *,
        header_row: int = 0,
        values_only: Literal[True] = True,
        duplicate_headers: DuplicateHeaderPolicy = "suffix",
    ) -> list[dict[str, Optional[CellValue]]]: ...
    @overload
    def to_dicts(
        self,
        *,
        header_row: int = 0,
        values_only: Literal[False],
        duplicate_headers: DuplicateHeaderPolicy = "suffix",
    ) -> list[dict[str, Optional[Cell]]]: ...
    def to_dicts(
        self,
        *,
        header_row: int = 0,
        values_only: bool = True,
        duplicate_headers: DuplicateHeaderPolicy = "suffix",
    ) -> list[dict[str, Any]]: ...
    def comments(self) -> list[Comment]: ...
    def tables(self) -> list[TableInfo]: ...
    def column_widths(self) -> dict[int, float]: ...
    def row_heights(self) -> dict[int, float]: ...
    def hidden_rows(self) -> list[int]: ...
    def hidden_columns(self) -> list[int]: ...
    def autofilter_range(self) -> Optional[Tuple[int, int, int, int]]: ...
    def tab_color(self) -> Optional[str]: ...
    def merged_ranges(self) -> list[Tuple[int, int, int, int]]: ...
    def hyperlinks(self) -> list[Tuple[int, int, str]]: ...
    def text(self) -> str: ...
    def __len__(self) -> int: ...
    def __iter__(self) -> Iterator[list[Cell]]: ...
    @overload
    def __getitem__(self, key: Tuple[int, int]) -> Optional[Cell]: ...
    @overload
    def __getitem__(self, key: str) -> Union[Optional[Cell], list[list[Optional[Cell]]]]: ...
    def __getitem__(self, key: Union[str, Tuple[int, int]]) -> Any: ...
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
        value: CellWriteValue,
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
    def __repr__(self) -> str: ...

class Workbook:
    """Workbook supporting reading, exporting, and styled ``.xlsx`` authoring."""

    @property
    def format(self) -> WorkbookFormat: ...
    @property
    def truncated(self) -> bool: ...
    @property
    def date1904(self) -> bool: ...
    def sheet_names(self) -> list[str]: ...
    def sheets(self) -> list[Sheet]: ...
    def sheet(self, name_or_index: Union[int, str]) -> Sheet: ...
    def text(self) -> str: ...
    def report_json(self) -> str: ...
    def report(self) -> WorkbookReport: ...
    def properties(self) -> DocumentProperties: ...
    def defined_names(self) -> list[Tuple[str, str]]: ...
    def local_defined_names(self) -> list[Tuple[str, str, str]]: ...
    def table_names(self) -> list[str]: ...
    def evaluate_cell(self, sheet_name: str, row: int, col: int) -> FormulaEvaluation: ...
    def evaluate_cells(
        self, targets: Sequence[Tuple[str, int, int]]
    ) -> list[FormulaEvaluation]: ...
    def __len__(self) -> int: ...
    def __iter__(self) -> Iterator[Sheet]: ...
    def __contains__(self, key: object) -> bool: ...
    def __getitem__(self, key: Union[int, str]) -> Sheet: ...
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
    def __repr__(self) -> str: ...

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
    def format(self) -> WorkbookFormat: ...
    @property
    def can_edit(self) -> bool: ...
    @property
    def read_only_reason(self) -> Optional[ReadOnlyReason]: ...
    def edit_capability(self) -> str: ...
    def edited_parts(self) -> list[str]: ...
    def workbook(self) -> Workbook:
        """Return the pre-edit ``Workbook`` snapshot captured at open time.

        Mutations made through ``set_cell`` and other edit methods are staged in
        the retained OOXML package and are not applied in-place to this
        snapshot; call ``save()`` and reopen to inspect edited values.
        """
        ...
    def set_cell(self, sheet_name: str, row: int, col: int, value: CellWriteValue) -> None: ...
    def set_cell_date(self, sheet_name: str, row: int, col: int, serial: float) -> None: ...
    def set_cell_error(self, sheet_name: str, row: int, col: int, error: str) -> None: ...
    def set_cell_range(
        self,
        sheet_name: str,
        start_row: int,
        start_col: int,
        values: Sequence[Sequence[Optional[CellWriteValue]]],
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
    def append_row(self, sheet_name: str, values: Sequence[CellWriteValue]) -> int: ...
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
    def set_comment(
        self,
        sheet_name: str,
        row: int,
        col: int,
        text: str,
        author: Optional[str] = None,
    ) -> None: ...
    def delete_comment(self, sheet_name: str, row: int, col: int) -> None: ...
    def set_external_hyperlink(
        self, sheet_name: str, row: int, col: int, target: str
    ) -> None: ...
    def set_internal_hyperlink(
        self, sheet_name: str, row: int, col: int, location: str
    ) -> None: ...
    def delete_hyperlink(self, sheet_name: str, row: int, col: int) -> None: ...
    def set_sheet_tab_color(self, sheet_name: str, color: ColorLike) -> None: ...
    def set_print_area(self, sheet_name: str, area: Optional[RangeLike]) -> None: ...
    def set_table_range(
        self, sheet_name: str, table_name: str, cell_range: RangeLike
    ) -> None: ...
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
    def __repr__(self) -> str: ...

class WorkbookReader:
    """Lazy metadata and bounded worksheet cell streamer for ``.xlsx`` and ``.xlsb``.

    Supports deterministic resource cleanup via ``close()`` or a ``with`` block.
    Subsequent reads after closing raise ``RxlsError(kind="invalid_argument")``.
    """

    def close(self) -> None:
        """Deterministically close the reader and release its OS file handle.

        Idempotent on repeated calls. Subsequent reads after ``close()`` raise
        ``RxlsError(kind="invalid_argument")``.
        """
        ...
    def __enter__(self) -> WorkbookReader: ...
    def __exit__(
        self,
        exc_type: Optional[type[BaseException]],
        exc_val: Optional[BaseException],
        exc_tb: Optional[TracebackType],
    ) -> None: ...
    def sheet_names(self) -> list[str]: ...
    def sheet_metadata(self) -> list[SheetMetadata]: ...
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
    def __repr__(self) -> str: ...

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
def extract_text_path(
    path: PathLike,
    *,
    options: Optional[OpenOptions] = None,
) -> str: ...
def excel_serial_to_datetime(
    serial: float,
    *,
    date1904: bool = False,
) -> Optional[datetime.datetime]:
    """Decode an Excel serial number into a naive ``datetime.datetime``, or ``None`` if out of range.

    Honors the 1900 date system (folding Excel's phantom ``1900-02-29`` onto ``1900-02-28`` and
    mapping serial ``0`` to ``1899-12-31`` / negative serials from ``1899-12-30``) or the 1904
    system when ``date1904=True``. Returns ``None`` when the decoded year falls outside
    ``0001..=9999`` (including midnight rollover past ``9999-12-31``).
    """
    ...
def datetime_to_excel_serial(
    dt: DateLike,
    *,
    date1904: bool = False,
) -> float:
    """Convert a ``datetime.datetime`` or ``datetime.date`` into an Excel serial number.

    Naive ``datetime`` values are converted using their wall-clock fields; timezone-aware
    ``datetime`` values with a non-``None`` ``utcoffset()`` are normalized to UTC first.
    """
    ...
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
