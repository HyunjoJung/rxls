#[cfg(feature = "xlsx")]
use std::io::{self, SeekFrom};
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

/// Locate the real ZIP EOCD record inside a tail window by scanning backwards
/// and requiring `pos + 22 + comment_len == window.len()`, so a forged
/// `PK\x05\x06` inside the archive comment cannot mask the true EOCD.
fn find_eocd_offset(window: &[u8]) -> Option<usize> {
    const EOCD_SIG: [u8; 4] = [0x50, 0x4B, 0x05, 0x06];
    const EOCD_MIN: usize = 22;
    if window.len() < EOCD_MIN {
        return None;
    }
    for pos in (0..=window.len() - EOCD_MIN).rev() {
        if window[pos..pos + 4] == EOCD_SIG {
            let comment_len = u16::from_le_bytes([window[pos + 20], window[pos + 21]]) as usize;
            if pos + EOCD_MIN + comment_len == window.len() {
                return Some(pos);
            }
        }
    }
    None
}

/// Resolve the declared entry count (classic 16-bit or ZIP64 64-bit) for one
/// EOCD signature position inside `window` over a seekable reader.
#[cfg(feature = "xlsx")]
fn reader_eocd_count_at<R: Read + Seek>(
    reader: &mut R,
    window: &[u8],
    window_start: u64,
    len: u64,
    sig_pos: usize,
) -> Option<u64> {
    const ZIP64_LOC_SIG: [u8; 4] = [0x50, 0x4B, 0x06, 0x07];
    const ZIP64_LOC_LEN: usize = 20;
    const ZIP64_EOCD_SIG: [u8; 4] = [0x50, 0x4B, 0x06, 0x06];

    let entries16 = u16::from_le_bytes([window[sig_pos + 10], window[sig_pos + 11]]) as u64;
    if entries16 != 0xFFFF {
        return Some(entries16);
    }
    let eocd_abs = window_start + sig_pos as u64;
    if eocd_abs < ZIP64_LOC_LEN as u64 {
        return None;
    }
    let loc_abs = eocd_abs - ZIP64_LOC_LEN as u64;
    let mut loc = [0u8; ZIP64_LOC_LEN];
    let loc_ok = if loc_abs >= window_start {
        let rel = (loc_abs - window_start) as usize;
        window
            .get(rel..rel + ZIP64_LOC_LEN)
            .map(|slice| {
                loc.copy_from_slice(slice);
            })
            .is_some()
    } else {
        reader.seek(SeekFrom::Start(loc_abs)).is_ok() && reader.read_exact(&mut loc).is_ok()
    };
    if !loc_ok || loc[0..4] != ZIP64_LOC_SIG {
        return None;
    }
    let zip64_off = u64::from_le_bytes([
        loc[8], loc[9], loc[10], loc[11], loc[12], loc[13], loc[14], loc[15],
    ]);
    if zip64_off.checked_add(56).is_some_and(|end| end <= len)
        && reader.seek(SeekFrom::Start(zip64_off)).is_ok()
    {
        let mut z64 = [0u8; 56];
        if reader.read_exact(&mut z64).is_ok() && z64[0..4] == ZIP64_EOCD_SIG {
            return Some(u64::from_le_bytes([
                z64[32], z64[33], z64[34], z64[35], z64[36], z64[37], z64[38], z64[39],
            ]));
        }
    }
    None
}

/// Pre-flight EOCD entry count check over any seekable reader without reading
/// the entire ZIP payload into memory.
#[cfg(feature = "xlsx")]
pub(crate) fn check_zip_entry_budget_reader<R: Read + Seek>(
    reader: &mut R,
    max_entries: usize,
) -> Result<()> {
    const EOCD_SIG: [u8; 4] = [0x50, 0x4B, 0x05, 0x06];
    const EOCD_MIN: usize = 22;
    const MAX_COMMENT: usize = 65_535;

    let len = reader
        .seek(SeekFrom::End(0))
        .map_err(|_| Error::Zip("not a valid spreadsheet ZIP container"))?;
    if len < EOCD_MIN as u64 {
        let _ = reader.seek(SeekFrom::Start(0));
        return Ok(());
    }
    let window_len = len.min((EOCD_MIN + MAX_COMMENT) as u64) as usize;
    let window_start = len - window_len as u64;
    reader
        .seek(SeekFrom::Start(window_start))
        .map_err(|_| Error::Zip("not a valid spreadsheet ZIP container"))?;
    let mut window = vec![0u8; window_len];
    reader
        .read_exact(&mut window)
        .map_err(|_| Error::Zip("not a valid spreadsheet ZIP container"))?;

    let count = if let Some(sig_pos) = find_eocd_offset(&window) {
        reader_eocd_count_at(reader, &window, window_start, len, sig_pos)
    } else {
        // When trailing bytes follow the EOCD, no candidate satisfies the exact
        // comment-length equation. Fall back conservatively to the maximum
        // declared entry count across all EOCD signatures in the tail window.
        let mut max_count: Option<u64> = None;
        for pos in (0..=window.len() - EOCD_MIN).rev() {
            if window[pos..pos + 4] == EOCD_SIG {
                if let Some(candidate) =
                    reader_eocd_count_at(reader, &window, window_start, len, pos)
                {
                    max_count = Some(max_count.map_or(candidate, |cur| cur.max(candidate)));
                }
            }
        }
        max_count
    };

    reader
        .seek(SeekFrom::Start(0))
        .map_err(|_| Error::Zip("not a valid spreadsheet ZIP container"))?;
    if let Some(entries) = count {
        if entries > max_entries as u64 {
            return Err(Error::Zip("ZIP package has too many entries"));
        }
    }
    Ok(())
}

/// Resolve the declared entry count (classic 16-bit or ZIP64 64-bit) for one
/// EOCD signature at `eocd_off` in `bytes`.
fn slice_eocd_count_at(bytes: &[u8], eocd_off: usize) -> Option<u64> {
    const EOCD_MIN: usize = 22;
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
    if let Some(sig_pos) = find_eocd_offset(window) {
        return slice_eocd_count_at(bytes, search_start + sig_pos);
    }
    // Conservative fallback when trailing bytes follow the EOCD so no
    // candidate satisfies `pos + 22 + comment_len == window.len()`: take the
    // maximum declared entry count across all EOCD signatures in the tail.
    let mut max_count: Option<u64> = None;
    for pos in (0..=window.len() - EOCD_MIN).rev() {
        if window[pos..pos + 4] == EOCD_SIG {
            if let Some(candidate) = slice_eocd_count_at(bytes, search_start + pos) {
                max_count = Some(max_count.map_or(candidate, |cur| cur.max(candidate)));
            }
        }
    }
    max_count
}

/// Result of a bounded ZIP part read against [`ZipInflateBudget`].
pub(crate) enum PartRead {
    Missing,
    LimitExceeded,
    Data(Vec<u8>),
}

/// Workbook-wide cumulative inflated-byte budget across all ZIP part reads.
pub(crate) struct ZipInflateBudget {
    #[cfg(feature = "xlsx")]
    initial_limit: u64,
    remaining: u64,
    max_part: u64,
    source_len: Option<u64>,
    failed_parts: Vec<usize>,
}

impl Default for ZipInflateBudget {
    fn default() -> Self {
        Self::with_limit(crate::limits::MAX_WORKBOOK_INFLATED_BYTES)
    }
}

/// Hard ceiling on upfront buffer reservation when inflating a ZIP member.
/// Protects against forged `compressed_size` / `uncompressed_size` headers
/// triggering huge allocations before inflating a single byte.
const MAX_INFLATE_PREALLOC_BYTES: u64 = 1 << 20;

fn inflate_prealloc_hint(
    compressed_size: u64,
    uncompressed_size: u64,
    cap: u64,
    source_len: Option<u64>,
) -> usize {
    let bounded_compressed = source_len.map_or(compressed_size, |src| compressed_size.min(src));
    let hint_u64 = bounded_compressed
        .saturating_mul(16)
        .min(uncompressed_size)
        .min(cap)
        .min(MAX_INFLATE_PREALLOC_BYTES);
    usize::try_from(hint_u64).unwrap_or(0)
}

impl ZipInflateBudget {
    pub(crate) fn with_limit(max_inflated_bytes: u64) -> Self {
        Self {
            #[cfg(feature = "xlsx")]
            initial_limit: max_inflated_bytes,
            remaining: max_inflated_bytes,
            max_part: part_inflate_limit(max_inflated_bytes),
            source_len: None,
            failed_parts: Vec::new(),
        }
    }

    pub(crate) fn with_limit_and_source_len(max_inflated_bytes: u64, source_len: u64) -> Self {
        Self {
            source_len: Some(source_len),
            ..Self::with_limit(max_inflated_bytes)
        }
    }

    pub(crate) fn max_part(&self) -> u64 {
        self.max_part
    }

    #[cfg(feature = "xlsx")]
    pub(crate) fn used(&self) -> u64 {
        self.initial_limit.saturating_sub(self.remaining)
    }

    #[cfg(feature = "xlsx")]
    pub(crate) fn remaining(&self) -> u64 {
        self.remaining
    }

    pub(crate) fn is_failed(&self, idx: usize) -> bool {
        self.failed_parts.binary_search(&idx).is_ok()
    }

    pub(crate) fn mark_failed(&mut self, idx: usize) {
        if let Err(pos) = self.failed_parts.binary_search(&idx) {
            self.failed_parts.insert(pos, idx);
        }
    }

    /// Wrap a streaming ZIP entry reader so every inflated byte is charged
    /// against both the per-entry cap and the cumulative workbook budget.
    #[cfg(feature = "xlsx")]
    pub(crate) fn wrap_stream<'a, R: Read>(
        &'a mut self,
        inner: R,
        part_idx: usize,
        declared_size: u64,
    ) -> Result<BudgetedRead<'a, R>> {
        if self.is_failed(part_idx) {
            return Err(Error::Zip("ZIP package entry could not be inflated"));
        }
        let cap = self.max_part.min(self.remaining);
        if declared_size > cap {
            self.mark_failed(part_idx);
            return Err(Error::Zip("workbook inflated size limit exceeded"));
        }
        let part_remaining = self.max_part;
        Ok(BudgetedRead {
            inner,
            budget: self,
            part_idx,
            part_remaining,
            exceeded: false,
        })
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
        // Cap upfront buffer reservation so a tiny ZIP with a forged
        // compressed_size / uncompressed_size header cannot trigger a huge
        // pre-allocation before inflating a single byte, and use fallible
        // `try_reserve` + `usize::try_from` for 32-bit/WASM safety.
        let hint = inflate_prealloc_hint(file.compressed_size(), file.size(), cap, self.source_len);
        let mut out = Vec::new();
        if hint > 0 && out.try_reserve(hint).is_err() {
            self.mark_failed(idx);
            return PartRead::LimitExceeded;
        }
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

/// Streaming `Read` adapter that charges every inflated byte against a shared
/// [`ZipInflateBudget`] and per-part limit, including on partial or failing reads.
#[cfg(feature = "xlsx")]
pub(crate) struct BudgetedRead<'a, R: Read> {
    inner: R,
    budget: &'a mut ZipInflateBudget,
    part_idx: usize,
    part_remaining: u64,
    exceeded: bool,
}

#[cfg(feature = "xlsx")]
impl<R: Read> BudgetedRead<'_, R> {
    pub(crate) fn budget_exceeded(&self) -> bool {
        self.exceeded
    }
}

#[cfg(feature = "xlsx")]
impl<R: Read> Read for BudgetedRead<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let cap = self.part_remaining.min(self.budget.remaining);
        if cap == 0 {
            let mut probe = [0u8; 1];
            match self.inner.read(&mut probe) {
                Ok(0) => return Ok(0),
                Ok(_) => {
                    self.exceeded = true;
                    self.budget.mark_failed(self.part_idx);
                    return Err(io::Error::other("workbook inflated size limit exceeded"));
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => return Err(err),
                Err(err) => {
                    self.budget.mark_failed(self.part_idx);
                    return Err(err);
                }
            }
        }
        let limit = (buf.len() as u64).min(cap) as usize;
        match self.inner.read(&mut buf[..limit]) {
            Ok(n) => {
                let n64 = n as u64;
                self.part_remaining = self.part_remaining.saturating_sub(n64);
                self.budget.remaining = self.budget.remaining.saturating_sub(n64);
                Ok(n)
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => Err(err),
            Err(err) => {
                self.budget.mark_failed(self.part_idx);
                Err(err)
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
    validate_limits_and_methods(
        zip,
        part_inflate_limit(max_inflated_bytes),
        max_inflated_bytes,
        MAX_ZIP_ENTRIES,
        true,
    )
}

#[cfg(test)]
fn validate_limits<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    max_part: u64,
    max_total: u64,
    max_entries: usize,
) -> Result<()> {
    validate_limits_and_methods(zip, max_part, max_total, max_entries, false)
}

fn validate_limits_and_methods<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    max_part: u64,
    max_total: u64,
    max_entries: usize,
    check_methods: bool,
) -> Result<()> {
    if zip.len() > max_entries {
        return Err(Error::Zip("ZIP package has too many entries"));
    }
    let mut total = 0u64;
    let mut first_unsupported: Option<(String, u16)> = None;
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
        if check_methods && first_unsupported.is_none() && !name.ends_with('/') {
            let method = file.compression();
            if !matches!(
                method,
                zip::CompressionMethod::Stored | zip::CompressionMethod::Deflated
            ) {
                first_unsupported = Some((name.into_owned(), compression_method_id(method)));
            }
        }
    }
    if let Some((part, method)) = first_unsupported {
        return Err(Error::UnsupportedCompression { part, method });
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

    #[test]
    fn eocd_with_trailing_bytes_falls_back_to_max_candidate_count() {
        let mut z64_zip = vec![0u8; 56 + 20 + 22];
        z64_zip[0..4].copy_from_slice(&[0x50, 0x4B, 0x06, 0x06]);
        z64_zip[32..40].copy_from_slice(&100_000u64.to_le_bytes());
        z64_zip[56..60].copy_from_slice(&[0x50, 0x4B, 0x06, 0x07]);
        z64_zip[64..72].copy_from_slice(&0u64.to_le_bytes());
        z64_zip[76..80].copy_from_slice(&[0x50, 0x4B, 0x05, 0x06]);
        z64_zip[86..88].copy_from_slice(&0xFFFFu16.to_le_bytes());
        // Append trailing junk plus a forged lower-count EOCD whose comment_len
        // also fails the exact-length equation so the conservative fallback runs.
        let mut forged = vec![0u8; 22];
        forged[0..4].copy_from_slice(&[0x50, 0x4B, 0x05, 0x06]);
        forged[10..12].copy_from_slice(&1u16.to_le_bytes());
        forged[20..22].copy_from_slice(&99u16.to_le_bytes());
        z64_zip.extend_from_slice(&forged);
        z64_zip.extend_from_slice(b"trailing");

        assert_eq!(eocd_entry_count(&z64_zip), Some(100_000));
        assert!(check_zip_entry_budget(&z64_zip, MAX_ZIP_ENTRIES).is_err());
        #[cfg(feature = "xlsx")]
        {
            let mut cursor = std::io::Cursor::new(&z64_zip);
            assert!(check_zip_entry_budget_reader(&mut cursor, MAX_ZIP_ENTRIES).is_err());
        }
    }

    #[cfg(feature = "xlsx")]
    #[test]
    fn budgeted_read_does_not_mark_part_failed_on_interrupted() {
        struct OnceInterrupt {
            interrupted: bool,
            data: &'static [u8],
            pos: usize,
        }
        impl Read for OnceInterrupt {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if !self.interrupted {
                    self.interrupted = true;
                    return Err(io::Error::from(io::ErrorKind::Interrupted));
                }
                let rem = &self.data[self.pos..];
                let n = rem.len().min(buf.len());
                buf[..n].copy_from_slice(&rem[..n]);
                self.pos += n;
                Ok(n)
            }
        }

        let mut budget = ZipInflateBudget::with_limit(64);
        {
            let inner = OnceInterrupt {
                interrupted: false,
                data: b"hello",
                pos: 0,
            };
            let mut reader = budget.wrap_stream(inner, 7, 5).unwrap();
            let mut buf = [0u8; 8];
            let err = reader.read(&mut buf).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::Interrupted);
            let n = reader.read(&mut buf).unwrap();
            assert_eq!(&buf[..n], b"hello");
        }
        assert!(!budget.is_failed(7));
        assert_eq!(budget.used(), 5);
    }

    #[test]
    fn inflate_prealloc_hint_bounds_forged_headers_and_overflow() {
        // Tiny archive (~200 B) claiming 16 MiB compressed / 256 MiB uncompressed.
        assert_eq!(
            inflate_prealloc_hint(16 << 20, 256 << 20, 512 << 20, Some(200)),
            200 * 16
        );
        // Even without a known archive size, preallocation is capped at 1 MiB.
        assert_eq!(
            inflate_prealloc_hint(u64::MAX, u64::MAX, u64::MAX, None),
            MAX_INFLATE_PREALLOC_BYTES as usize
        );
        // Tight remaining budget still caps the hint.
        assert_eq!(
            inflate_prealloc_hint(16 << 20, 256 << 20, 4096, Some(10 << 20)),
            4096
        );
    }
}
