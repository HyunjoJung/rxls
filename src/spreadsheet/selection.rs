//! Worksheet cell/range selection validation and A1 conversion.

pub(super) use crate::a1_range::{parse_a1_cell, parse_a1_range};
use crate::write::xml::a1;
use crate::{Error, Result};

use super::{MAX_XLSX_COL, MAX_XLSX_ROW};
pub(super) fn validate_row(row: u32) -> Result<()> {
    if row <= MAX_XLSX_ROW {
        Ok(())
    } else {
        Err(Error::Zip("row is outside the XLSX worksheet grid"))
    }
}

pub(super) fn validate_col(col: u16) -> Result<()> {
    if col <= MAX_XLSX_COL {
        Ok(())
    } else {
        Err(Error::Zip("column is outside the XLSX worksheet grid"))
    }
}

pub(super) fn validate_layout_range(r0: u32, c0: u16, r1: u32, c1: u16) -> Result<()> {
    validate_row(r0)?;
    validate_row(r1)?;
    validate_col(c0)?;
    validate_col(c1)?;
    if r0 <= r1 && c0 <= c1 {
        Ok(())
    } else {
        Err(Error::Zip("worksheet range endpoints are reversed"))
    }
}

pub(super) fn ranges_overlap(left: (u32, u16, u32, u16), right: (u32, u16, u32, u16)) -> bool {
    left.0 <= right.2 && right.0 <= left.2 && left.1 <= right.3 && right.1 <= left.3
}

pub(super) fn range_ref(range: (u32, u16, u32, u16)) -> String {
    format!("{}:{}", a1(range.0, range.1), a1(range.2, range.3))
}
