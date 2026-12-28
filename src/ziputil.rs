use std::io::{Read, Seek};

use crate::{Error, Result};

pub(crate) const MAX_ZIP_ENTRIES: usize = 65_536;

/// Pre-flight check on the ZIP End-Of-Central-Directory declared entry count
/// before `ZipArchive::new` allocates central-directory state.
pub(crate) fn check_zip_entry_budget(bytes: &[u8], max_entries: usize) -> Result<()> {
    if let Some(count) = eocd_entry_count(bytes) {
        if count > max_entries as u64 {
            return Err(Error::Zip("ZIP package has too many entries"));
        }
    }
    Ok(())
}

/// Hand-parse the ZIP EOCD (and ZIP64 EOCD when classic count is `0xFFFF`) to
/// read the declared total entry count without allocating central-directory
/// structures.
pub(crate) fn eocd_entry_count(bytes: &[u8]) -> Option<u64> {
    const EOCD_SIG: [u8; 4] = [0x50, 0x4B, 0x05, 0x06];
    const EOCD_MIN: usize = 22;
    if bytes.len() < EOCD_MIN {
        return None;
    }
    let max_comment = 65_535usize;
    let search_start = bytes.len().saturating_sub(EOCD_MIN + max_comment);
    let window = &bytes[search_start..];
    let sig_pos = window.windows(4).rposition(|w| w == EOCD_SIG)?;
    let eocd_off = search_start + sig_pos;
    if eocd_off + EOCD_MIN > bytes.len() {
        return None;
    }
    let entries16 = u16::from_le_bytes([bytes[eocd_off + 10], bytes[eocd_off + 11]]) as u64;
    if entries16 != 0xFFFF {
        return Some(entries16);
    }

    const ZIP64_LOC_SIG: [u8; 4] = [0x50, 0x4B, 0x06, 0x07];
    const ZIP64_LOC_LEN: usize = 20;
    if eocd_off < ZIP64_LOC_LEN {
        return None;
    }
    let loc_off = eocd_off - ZIP64_LOC_LEN;
    if bytes.get(loc_off..loc_off + 4)? != ZIP64_LOC_SIG {
        return None;
    }
    let zip64_eocd_off = u64::from_le_bytes(bytes.get(loc_off + 8..loc_off + 16)?.try_into().ok()?);
    let zip64_eocd_off = usize::try_from(zip64_eocd_off).ok()?;

    const ZIP64_EOCD_SIG: [u8; 4] = [0x50, 0x4B, 0x06, 0x06];
    if zip64_eocd_off.checked_add(56)? > bytes.len() {
        return None;
    }
    if bytes.get(zip64_eocd_off..zip64_eocd_off + 4)? != ZIP64_EOCD_SIG {
        return None;
    }
    let entries64 = u64::from_le_bytes(
        bytes
            .get(zip64_eocd_off + 32..zip64_eocd_off + 40)?
            .try_into()
            .ok()?,
    );
    Some(entries64)
}

/// Result of a bounded ZIP part read against [`ZipInflateBudget`].
pub(crate) enum PartRead {
    Missing,
    LimitExceeded,
    Data(Vec<u8>),
}

/// Workbook-wide cumulative inflated-byte budget across all ZIP part reads.
pub(crate) struct ZipInflateBudget {
    remaining: u64,
    max_part: u64,
    failed_parts: Vec<usize>,
}

impl Default for ZipInflateBudget {
    fn default() -> Self {
        Self::with_limit(crate::limits::MAX_WORKBOOK_INFLATED_BYTES)
    }
}

impl ZipInflateBudget {
    pub(crate) fn with_limit(max_inflated_bytes: u64) -> Self {
        Self {
            remaining: max_inflated_bytes,
            max_part: part_inflate_limit(max_inflated_bytes),
            failed_parts: Vec::new(),
        }
    }

    pub(crate) fn max_part(&self) -> u64 {
        self.max_part
    }

    fn is_failed(&self, idx: usize) -> bool {
        self.failed_parts.binary_search(&idx).is_ok()
    }

    fn mark_failed(&mut self, idx: usize) {
        if let Err(pos) = self.failed_parts.binary_search(&idx) {
            self.failed_parts.insert(pos, idx);
        }
    }

    pub(crate) fn read_bytes_raw<R: Read + Seek>(
        &mut self,
        zip: &mut zip::ZipArchive<R>,
        idx: usize,
        max_part: u64,
    ) -> PartRead {
        if self.is_failed(idx) {
            return PartRead::Missing;
        }
        let cap = max_part.min(self.remaining);
        if cap == 0 {
            return PartRead::LimitExceeded;
        }
        let Ok(file) = zip.by_index(idx) else {
            self.mark_failed(idx);
            return PartRead::Missing;
        };
        if file.size() > cap {
            return PartRead::LimitExceeded;
        }
        let mut out = Vec::new();
        let res = file.take(cap.saturating_add(1)).read_to_end(&mut out);
        // Always charge the bytes actually inflated, even if the read failed
        // midway (e.g. CRC mismatch, truncated deflate stream, or oversize).
        self.remaining = self.remaining.saturating_sub(out.len() as u64);
        if res.is_err() {
            self.mark_failed(idx);
            return PartRead::Missing;
        }
        if (out.len() as u64) > cap {
            self.mark_failed(idx);
            return PartRead::LimitExceeded;
        }
        PartRead::Data(out)
    }

    #[cfg(any(feature = "xlsb", feature = "ods"))]
    pub(crate) fn read_bytes<R: Read + Seek>(
        &mut self,
        zip: &mut zip::ZipArchive<R>,
        idx: usize,
        max_part: u64,
    ) -> Option<Vec<u8>> {
        match self.read_bytes_raw(zip, idx, max_part) {
            PartRead::Data(data) => Some(data),
            PartRead::Missing | PartRead::LimitExceeded => None,
        }
    }

    pub(crate) fn read_string<R: Read + Seek>(
        &mut self,
        zip: &mut zip::ZipArchive<R>,
        idx: usize,
        max_part: u64,
    ) -> Option<String> {
        let bytes = match self.read_bytes_raw(zip, idx, max_part) {
            PartRead::Data(data) => data,
            PartRead::Missing | PartRead::LimitExceeded => return None,
        };
        match String::from_utf8(bytes) {
            Ok(s) => Some(s),
            Err(_) => {
                self.mark_failed(idx);
                None
            }
        }
    }
}

pub(crate) fn part_inflate_limit(max_inflated_bytes: u64) -> u64 {
    if max_inflated_bytes <= crate::limits::MAX_WORKBOOK_INFLATED_BYTES {
        (256 << 20).min(max_inflated_bytes)
    } else {
        max_inflated_bytes
    }
}

#[cfg_attr(not(feature = "xlsx"), allow(dead_code))]
pub(crate) fn validate_compression<R: Read + Seek>(zip: &mut zip::ZipArchive<R>) -> Result<()> {
    validate_compression_with_limit(zip, crate::limits::MAX_WORKBOOK_INFLATED_BYTES)
}

pub(crate) fn validate_compression_with_limit<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    max_inflated_bytes: u64,
) -> Result<()> {
    validate_limits(
        zip,
        part_inflate_limit(max_inflated_bytes),
        max_inflated_bytes,
        MAX_ZIP_ENTRIES,
    )?;
    validate_methods(zip)
}

fn validate_limits<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    max_part: u64,
    max_total: u64,
    max_entries: usize,
) -> Result<()> {
    if zip.len() > max_entries {
        return Err(Error::Zip("ZIP package has too many entries"));
    }
    let mut total = 0u64;
    for index in 0..zip.len() {
        let file = zip
            .by_index_raw(index)
            .map_err(|_| Error::Zip("invalid ZIP central-directory entry"))?;
        let name = crate::zipname::entry_name(file.name_raw(), file.flags().as_u16());
        if name.len() > 4096 {
            return Err(Error::Zip("ZIP package entry name is too long"));
        }
        if file.size() > max_part {
            return Err(Error::Zip("ZIP package entry is too large"));
        }
        total = total
            .checked_add(file.size())
            .ok_or(Error::Zip("ZIP package is too large"))?;
        if total > max_total {
            return Err(Error::Zip("ZIP package is too large"));
        }
    }
    Ok(())
}

fn validate_methods<R: Read + Seek>(zip: &mut zip::ZipArchive<R>) -> Result<()> {
    for index in 0..zip.len() {
        let file = zip
            .by_index_raw(index)
            .map_err(|_| Error::Zip("invalid ZIP central-directory entry"))?;
        let name = crate::zipname::entry_name(file.name_raw(), file.flags().as_u16());
        if name.ends_with('/') {
            continue;
        }
        let method = file.compression();
        if !matches!(
            method,
            zip::CompressionMethod::Stored | zip::CompressionMethod::Deflated
        ) {
            return Err(Error::UnsupportedCompression {
                part: name.into_owned(),
                method: compression_method_id(method),
            });
        }
    }
    Ok(())
}

#[allow(deprecated)]
fn compression_method_id(method: zip::CompressionMethod) -> u16 {
    match method {
        zip::CompressionMethod::Stored => 0,
        zip::CompressionMethod::Deflated => 8,
        zip::CompressionMethod::Unsupported(value) => value,
        _ => u16::MAX,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn unsupported_method_reports_part_and_numeric_method() {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        writer
            .start_file(
                "xl/workbook.xml",
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
        writer.write_all(b"<workbook/>").unwrap();
        let mut bytes = writer.finish().unwrap().into_inner();

        let local = bytes
            .windows(4)
            .position(|window| window == b"PK\x03\x04")
            .unwrap();
        bytes[local + 8..local + 10].copy_from_slice(&12u16.to_le_bytes());
        let central = bytes
            .windows(4)
            .position(|window| window == b"PK\x01\x02")
            .unwrap();
        bytes[central + 10..central + 12].copy_from_slice(&12u16.to_le_bytes());

        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        assert!(matches!(
            validate_compression(&mut archive),
            Err(Error::UnsupportedCompression { part, method })
                if part == "xl/workbook.xml" && method == 12
        ));
    }

    #[test]
    fn malformed_utf8_entry_names_keep_lossy_compatibility() {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        writer
            .start_file("a", SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"value").unwrap();
        let mut bytes = writer.finish().unwrap().into_inner();
        let local = bytes
            .windows(4)
            .position(|window| window == b"PK\x03\x04")
            .unwrap();
        let central = bytes
            .windows(4)
            .position(|window| window == b"PK\x01\x02")
            .unwrap();
        // Set the UTF-8 flag and invalidate both copies of the one-byte name.
        for (header, flag_offset, name_offset) in [(local, 6, 30), (central, 8, 46)] {
            let flags = u16::from_le_bytes(
                bytes[header + flag_offset..header + flag_offset + 2]
                    .try_into()
                    .unwrap(),
            ) | (1 << 11);
            bytes[header + flag_offset..header + flag_offset + 2]
                .copy_from_slice(&flags.to_le_bytes());
            bytes[header + name_offset] = 0xff;
        }
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        validate_compression(&mut archive).unwrap();
        let file = archive.by_index_raw(0).unwrap();
        assert_eq!(
            crate::zipname::entry_name(file.name_raw(), file.flags().as_u16()),
            "�"
        );
    }

    #[test]
    fn declared_uncompressed_sizes_are_bounded_before_reading() {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        writer
            .start_file("a", SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"12345").unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        assert!(matches!(
            validate_limits(&mut archive, 4, 100, 10),
            Err(Error::Zip("ZIP package entry is too large"))
        ));
    }
}
