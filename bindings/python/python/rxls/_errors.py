"""Structured error type raised by all rxls Python binding operations."""

from __future__ import annotations

from typing import Optional


class RxlsError(Exception):
    """Typed exception raised by rxls for parse, export, authoring, edit, and I/O failures.

    Attributes:
        kind: Stable machine-readable error classification (aligned with rxls-wasm).
        message: Human-readable error message.
        location: Subsystem or input component where the error occurred.
        cause: Optional underlying detail string.
        sheet: Optional worksheet name associated with the failure.
        row: Optional zero-based row index associated with the failure.
        col: Optional zero-based column index associated with the failure.
    """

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
    ) -> None:
        super().__init__(message)
        self.kind = kind
        self.message = message
        self.location = location
        self.cause = cause
        self.sheet = sheet
        self.row = row
        self.col = col

    def __str__(self) -> str:
        return self.message

    def __repr__(self) -> str:
        parts = [f"{self.message!r}", f"kind={self.kind!r}", f"location={self.location!r}"]
        if self.cause is not None:
            parts.append(f"cause={self.cause!r}")
        if self.sheet is not None:
            parts.append(f"sheet={self.sheet!r}")
        if self.row is not None:
            parts.append(f"row={self.row!r}")
        if self.col is not None:
            parts.append(f"col={self.col!r}")
        return f"RxlsError({', '.join(parts)})"
