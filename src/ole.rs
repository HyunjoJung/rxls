//! OLE2/CFB access: open the container and read the workbook stream.

use std::io::{Cursor, Read};

use crate::error::{Error, Result};

const MAX_PROP_STREAM_BYTES: u64 = 4 << 20;

#[derive(Debug)]
pub(crate) struct WorkbookStream {
    pub(crate) bytes: Vec<u8>,
    pub(crate) container_mode: crate::ContainerParseMode,
    pub(crate) summary_info: Option<Vec<u8>>,
    pub(crate) doc_summary_info: Option<Vec<u8>>,
}

/// `.xls` magic — OLE2/CFB compound file header.
pub(crate) fn is_ole2(bytes: &[u8]) -> bool {
    bytes.len() >= 8 && bytes[0..8] == [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]
}

/// A raw (non-OLE2) stream that begins with an Excel 2.0/3.0/4.0 `BOF` record
/// (`0x0009` / `0x0209` / `0x0409`). These BIFF2–4 formats predate the
/// OLE2-wrapped `[MS-XLS]` workbook and are out of scope; detecting them lets us
/// return a precise [`Error::LegacyBiff`] instead of the generic `NotOle2`.
fn is_legacy_biff(bytes: &[u8]) -> bool {
    matches!(
        bytes.get(0..2).map(|b| u16::from_le_bytes([b[0], b[1]])),
        Some(0x0009 | 0x0209 | 0x0409)
    )
}

/// Read the BIFF workbook stream (`Workbook` for BIFF8, `Book` for BIFF5/7).
pub(crate) fn read_workbook_stream(bytes: &[u8]) -> Result<WorkbookStream> {
    if !is_ole2(bytes) {
        if is_legacy_biff(bytes) {
            return Err(Error::LegacyBiff);
        }
        return Err(Error::NotOle2);
    }
    // Fast path: the well-tested `cfb` crate.
    match cfb::CompoundFile::open(Cursor::new(bytes)) {
        Ok(mut cfb) => {
            for name in ["/Workbook", "/Book"] {
                if cfb.exists(name) && cfb.is_stream(name) {
                    return match read_whole_stream(&mut cfb, name, bytes.len()) {
                        Ok(stream_bytes) => {
                            let summary_info = read_optional_stream_from_cfb(
                                &mut cfb,
                                &["/\u{0005}SummaryInformation", "\u{0005}SummaryInformation"],
                                MAX_PROP_STREAM_BYTES,
                            );
                            let doc_summary_info = read_optional_stream_from_cfb(
                                &mut cfb,
                                &[
                                    "/\u{0005}DocumentSummaryInformation",
                                    "\u{0005}DocumentSummaryInformation",
                                ],
                                MAX_PROP_STREAM_BYTES,
                            );
                            Ok(WorkbookStream {
                                bytes: stream_bytes,
                                container_mode: crate::ContainerParseMode::Primary,
                                summary_info,
                                doc_summary_info,
                            })
                        }
                        Err(error) if is_strictly_valid(bytes) => Err(error.into()),
                        Err(_) => read_damaged_container(bytes),
                    };
                }
            }
            if cfb.exists("/EncryptedPackage")
                && cfb.is_stream("/EncryptedPackage")
                && cfb.exists("/EncryptionInfo")
                && cfb.is_stream("/EncryptionInfo")
            {
                return Err(Error::EncryptedPackage);
            }
            if is_strictly_valid(bytes) {
                return Err(Error::MissingWorkbook);
            }
            // The repair may have hidden the streams. If they are not there
            // either, this is a readable container without a workbook.
            match read_damaged_container(bytes) {
                Err(Error::InvalidCfb(_)) => Err(Error::MissingWorkbook),
                result => result,
            }
        }
        // The primary `cfb` reader rejects some containers that Excel/POI/xlrd
        // accept — most commonly a directory whose red-black-tree sibling
        // ordering violates [MS-CFB] though the streams are otherwise intact.
        // Fall back to a lenient, bounds-checked walk that scans the directory
        // entries linearly and reads the workbook stream by name.
        Err(_) => read_damaged_container(bytes),
    }
}

/// Read a container that the `cfb` crate rejects or had to repair.
fn read_damaged_container(bytes: &[u8]) -> Result<WorkbookStream> {
    match tolerant::read_damaged_workbook(bytes) {
        tolerant::DamagedRead::Encrypted => Err(Error::EncryptedPackage),
        tolerant::DamagedRead::Workbook(bytes) => Ok(WorkbookStream {
            bytes,
            container_mode: crate::ContainerParseMode::TolerantCfbDirectoryWalk,
            summary_info: None,
            doc_summary_info: None,
        }),
        tolerant::DamagedRead::Invalid => Err(Error::InvalidCfb("not a valid .xls compound file")),
    }
}

/// Since 0.16 the `cfb` crate opens some malformed containers by cutting chains
/// or dropping directory links, which can truncate or hide a stream. A container
/// that passes strict validation was not repaired, so its original error stands.
fn is_strictly_valid(bytes: &[u8]) -> bool {
    let strict = cfb::OpenOptions::new().strict();
    strict.open_with(Cursor::new(bytes)).is_ok()
}

/// Read a stream and require the size its directory entry declares ([MS-CFB]
/// 2.6.1). A cut chain otherwise ends early without an error.
fn read_whole_stream<R: Read + std::io::Seek>(
    cfb: &mut cfb::CompoundFile<R>,
    name: &str,
    max_capacity: usize,
) -> std::io::Result<Vec<u8>> {
    let mut stream = cfb.open_stream(name)?;
    let initial_cap = usize::try_from(stream.len()).unwrap_or(0).min(max_capacity);
    let mut buf = Vec::with_capacity(initial_cap);
    stream.read_to_end(&mut buf)?;
    if (buf.len() as u64) < stream.len() {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    Ok(buf)
}

/// Read one bounded optional root-level OLE metadata stream from an already-open
/// CFB container. Advisory property streams larger than `max_bytes` are skipped.
fn read_optional_stream_from_cfb<R: Read + std::io::Seek>(
    cfb: &mut cfb::CompoundFile<R>,
    names: &[&str],
    max_bytes: u64,
) -> Option<Vec<u8>> {
    for name in names {
        if cfb.exists(name) && cfb.is_stream(name) {
            if let Ok(stream) = cfb.open_stream(name) {
                if stream.len() <= max_bytes {
                    let mut buf = Vec::new();
                    if stream.take(max_bytes + 1).read_to_end(&mut buf).is_ok()
                        && buf.len() as u64 <= max_bytes
                    {
                        return Some(buf);
                    }
                }
            }
        }
    }
    None
}

/// A minimal, panic-free OLE2/CFB reader used only as a fallback for containers
/// the strict [`cfb`] crate refuses. It parses `[MS-CFB]` structurally (header →
/// DIFAT → FAT → directory) but, unlike the spec, walks the directory entries
/// **linearly** rather than trusting the red-black tree, so out-of-order or
/// lightly corrupt directories still yield their streams. It reads exactly one
/// stream (`Workbook` or `Book`) and never writes.
mod tolerant {
    /// Chain sentinels ([MS-CFB] 2.2): end-of-chain and free/unallocated.
    const ENDOFCHAIN: u32 = 0xFFFF_FFFE;
    const FREESECT: u32 = 0xFFFF_FFFF;

    #[inline]
    fn u16le(b: &[u8], o: usize) -> Option<u16> {
        b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]]))
    }
    #[inline]
    fn u32le(b: &[u8], o: usize) -> Option<u32> {
        b.get(o..o + 4)
            .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    #[inline]
    fn u64le(b: &[u8], o: usize) -> Option<u64> {
        b.get(o..o + 8)
            .map(|s| u64::from_le_bytes(s.try_into().unwrap_or([0; 8])))
    }

    /// Byte offset of sector `id`. The 512-byte header occupies the space before
    /// sector 0, so sector `id` starts at `(id + 1) * sector_size` for both the
    /// 512- and 4096-byte sector geometries.
    fn sector_offset(id: u32, sector_size: usize) -> Option<usize> {
        (id as usize).checked_add(1)?.checked_mul(sector_size)
    }

    /// Follow an allocation-table chain from `start`, returning the ordered ids.
    /// Bounded by `max` and visited-sector tracking to guarantee termination
    /// without repeated traversal on a corrupt cyclic table.
    fn chain(table: &[u32], start: u32, max: usize) -> Vec<u32> {
        let mut out = Vec::new();
        let mut seen = vec![false; table.len()];
        let mut cur = start;
        while cur != ENDOFCHAIN && cur != FREESECT && (cur as usize) < table.len() {
            let idx = cur as usize;
            if seen[idx] || out.len() >= max {
                break;
            }
            seen[idx] = true;
            out.push(cur);
            cur = table[idx];
        }
        out
    }

    /// Concatenate the file bytes of every sector id in `ch` (skipping any that
    /// fall outside a truncated image).
    fn read_chain(bytes: &[u8], ch: &[u32], sector_size: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(ch.len().saturating_mul(sector_size));
        for &sid in ch {
            if let Some(off) = sector_offset(sid, sector_size) {
                if let Some(slice) = bytes.get(off..off.saturating_add(sector_size)) {
                    out.extend_from_slice(slice);
                }
            }
        }
        out
    }

    struct Parsed {
        sector_size: usize,
        mini_size: usize,
        mini_cutoff: u32,
        minifat_start: u32,
        total_sectors: usize,
        fat: Vec<u32>,
        dir: Vec<u8>,
    }

    fn parse(bytes: &[u8]) -> Option<Parsed> {
        // --- Header ([MS-CFB] 2.2) ---
        let sector_shift = u16le(bytes, 0x1E)?;
        if !(7..=12).contains(&sector_shift) {
            return None; // implausible sector size
        }
        let sector_size = 1usize << sector_shift;
        let mini_shift = u16le(bytes, 0x20)?;
        if !(2..=12).contains(&mini_shift) {
            return None;
        }
        let mini_size = 1usize << mini_shift;
        let dir_start = u32le(bytes, 0x30)?;
        let mini_cutoff = u32le(bytes, 0x38)?;
        let minifat_start = u32le(bytes, 0x3C)?;
        let difat_start = u32le(bytes, 0x44)?;
        let num_difat = u32le(bytes, 0x48)?;

        let total_sectors = bytes.len() / sector_size;
        let entries_per_sector = sector_size / 4;
        if entries_per_sector == 0 {
            return None;
        }

        // --- DIFAT: 109 inline FAT-sector ids + any chained DIFAT sectors ---
        // A file with `total_sectors` sectors can address at most
        // `ceil(total_sectors / entries_per_sector)` FAT sectors; deduplicate
        // both DIFAT chain hops and FAT sector ids so cyclic or repeated
        // entries cannot grow the allocation table beyond the file geometry.
        let max_fat_sectors = total_sectors.div_ceil(entries_per_sector).max(1);
        let mut seen_fat = std::collections::HashSet::new();
        let mut fat_sectors: Vec<u32> = Vec::new();
        for i in 0..109 {
            if fat_sectors.len() >= max_fat_sectors {
                break;
            }
            if let Some(s) = u32le(bytes, 0x4C + i * 4) {
                if (s as usize) < total_sectors && seen_fat.insert(s) {
                    fat_sectors.push(s);
                }
            }
        }
        let mut seen_difat = std::collections::HashSet::new();
        let mut difat = difat_start;
        let mut guard = 0usize;
        while difat != ENDOFCHAIN
            && difat != FREESECT
            && (difat as usize) < total_sectors
            && fat_sectors.len() < max_fat_sectors
        {
            if !seen_difat.insert(difat) {
                break;
            }
            guard += 1;
            if guard > total_sectors || guard as u32 > num_difat.saturating_add(1) {
                break;
            }
            let off = sector_offset(difat, sector_size)?;
            for i in 0..entries_per_sector - 1 {
                if fat_sectors.len() >= max_fat_sectors {
                    break;
                }
                if let Some(s) = u32le(bytes, off + i * 4) {
                    if (s as usize) < total_sectors && seen_fat.insert(s) {
                        fat_sectors.push(s);
                    }
                }
            }
            difat = u32le(bytes, off + (entries_per_sector - 1) * 4)?;
        }

        // --- FAT: concatenate u32 entries from every FAT sector ---
        let max_fat_entries = fat_sectors
            .len()
            .saturating_mul(entries_per_sector)
            .min(total_sectors.saturating_add(entries_per_sector));
        let mut fat: Vec<u32> = Vec::with_capacity(max_fat_entries);
        'fat: for &fs in &fat_sectors {
            let off = sector_offset(fs, sector_size)?;
            for i in 0..entries_per_sector {
                if fat.len() >= max_fat_entries {
                    break 'fat;
                }
                fat.push(u32le(bytes, off + i * 4).unwrap_or(FREESECT));
            }
        }
        if fat.is_empty() {
            return None;
        }

        // --- Directory stream (chain from dir_start through the FAT) ---
        let dir = read_chain(
            bytes,
            &chain(&fat, dir_start, total_sectors + 1),
            sector_size,
        );

        Some(Parsed {
            sector_size,
            mini_size,
            mini_cutoff,
            minifat_start,
            total_sectors,
            fat,
            dir,
        })
    }

    fn entry_name(entry: &[u8]) -> Option<String> {
        // name: UTF-16LE, name_len (bytes, incl. the terminating NUL) at 64.
        let name_len = u16le(entry, 64).unwrap_or(0) as usize;
        if !(2..=64).contains(&name_len) {
            return None;
        }
        let mut name = String::new();
        for k in 0..(name_len / 2).saturating_sub(1) {
            match u16le(entry, k * 2).and_then(|u| char::from_u32(u as u32)) {
                Some(c) => name.push(c),
                None => break,
            }
        }
        Some(name)
    }

    pub(super) enum DamagedRead {
        Encrypted,
        Workbook(Vec<u8>),
        Invalid,
    }

    pub(super) fn read_damaged_workbook(bytes: &[u8]) -> DamagedRead {
        let Some(parsed) = parse(bytes) else {
            return DamagedRead::Invalid;
        };

        // Linear scan: capture encrypted-package markers, root entry (type 5 —
        // anchors the mini stream), and workbook stream (type 2, Workbook/Book)
        // in one pass.
        let mut saw_encrypted_pkg = false;
        let mut saw_encryption_info = false;
        let mut root: Option<u32> = None; // root entry's starting sector
        let mut wb: Option<(u32, u64)> = None; // (start sector, byte size)
        let mut wb_is_book = true; // prefer "Workbook" (BIFF8) over "Book" (BIFF5/7)
        for entry in parsed.dir.as_chunks::<128>().0 {
            let obj_type = entry.get(66).copied().unwrap_or(0);
            if obj_type != 2 && obj_type != 5 {
                continue;
            }
            let start = u32le(entry, 116).unwrap_or(ENDOFCHAIN);
            if obj_type == 5 {
                root = Some(start);
                continue;
            }
            let Some(name) = entry_name(entry) else {
                continue;
            };
            if name == "EncryptedPackage" {
                saw_encrypted_pkg = true;
            } else if name == "EncryptionInfo" {
                saw_encryption_info = true;
            }
            let size = u64le(entry, 120).unwrap_or(0);
            if name == "Workbook" {
                wb = Some((start, size));
                wb_is_book = false;
            } else if name == "Book" && wb_is_book {
                wb = Some((start, size));
            }
        }

        if saw_encrypted_pkg && saw_encryption_info {
            return DamagedRead::Encrypted;
        }
        let Some((wb_start, wb_size)) = wb else {
            return DamagedRead::Invalid;
        };
        let wb_size = wb_size as usize;
        // The directory `size` field is attacker-controlled; a stream can never be
        // larger than its container, so reject an absurd declared size before any
        // allocation (otherwise a 2.5 KB file can demand a multi-GiB `Vec`).
        if wb_size > bytes.len() {
            return DamagedRead::Invalid;
        }

        // Streams >= the mini cutoff live in the regular FAT; smaller ones live
        // in the mini stream (the root entry's chain, carved into mini sectors).
        if wb_size as u64 >= parsed.mini_cutoff as u64 {
            let max_sectors = wb_size
                .div_ceil(parsed.sector_size)
                .min(parsed.total_sectors);
            let mut data = read_chain(
                bytes,
                &chain(&parsed.fat, wb_start, max_sectors),
                parsed.sector_size,
            );
            data.truncate(wb_size);
            DamagedRead::Workbook(data)
        } else {
            let Some(root_start) = root else {
                return DamagedRead::Invalid;
            };
            let mini_stream = read_chain(
                bytes,
                &chain(&parsed.fat, root_start, parsed.total_sectors + 1),
                parsed.sector_size,
            );
            let minifat_bytes = read_chain(
                bytes,
                &chain(&parsed.fat, parsed.minifat_start, parsed.total_sectors + 1),
                parsed.sector_size,
            );
            let minifat: Vec<u32> = minifat_bytes
                .as_chunks::<4>()
                .0
                .iter()
                .copied()
                .map(u32::from_le_bytes)
                .collect();
            if minifat.is_empty() {
                return DamagedRead::Invalid;
            }
            // Grow as mini-sectors are actually appended (bounded by both the
            // acyclic minifat chain and `wb_size`).
            let max_mini_sectors = wb_size.div_ceil(parsed.mini_size).min(minifat.len());
            let mut data = Vec::new();
            for mid in chain(&minifat, wb_start, max_mini_sectors) {
                if data.len() >= wb_size {
                    break;
                }
                let Some(off) = (mid as usize).checked_mul(parsed.mini_size) else {
                    return DamagedRead::Invalid;
                };
                if let Some(slice) = mini_stream.get(off..off.saturating_add(parsed.mini_size)) {
                    let need = wb_size - data.len();
                    data.extend_from_slice(&slice[..slice.len().min(need)]);
                }
            }
            data.truncate(wb_size);
            DamagedRead::Workbook(data)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_biff_detected_before_not_ole2() {
        // BIFF3 BOF (0x0209) as a raw, non-OLE2 stream.
        assert!(matches!(
            read_workbook_stream(&[0x09, 0x02, 0x06, 0x00, 0, 0, 0, 0]),
            Err(Error::LegacyBiff)
        ));
        // BIFF4 BOF (0x0409).
        assert!(matches!(
            read_workbook_stream(&[0x09, 0x04, 0x06, 0x00, 0, 0, 0, 0]),
            Err(Error::LegacyBiff)
        ));
        // Arbitrary non-OLE2, non-BIFF bytes stay NotOle2.
        assert!(matches!(
            read_workbook_stream(b"not excel at all"),
            Err(Error::NotOle2)
        ));
    }

    #[test]
    fn tolerant_reads_a_valid_cfb_via_fast_path() {
        // A clean cfb-written workbook still goes through the fast path; this
        // guards the fallback wiring against breaking the common case.
        use std::io::{Cursor, Write};
        let mut comp = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        comp.create_stream("/Workbook")
            .unwrap()
            .write_all(b"hello-biff")
            .unwrap();
        comp.flush().unwrap();
        let bytes = comp.into_inner().into_inner();
        let stream = read_workbook_stream(&bytes).unwrap();
        assert_eq!(stream.bytes, b"hello-biff");
        assert_eq!(stream.container_mode, crate::ContainerParseMode::Primary);
    }

    #[test]
    fn tolerant_recovery_reports_the_exact_container_mode() {
        use std::io::{Cursor, Write};
        let mut comp = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        comp.create_stream("/Workbook")
            .unwrap()
            .write_all(b"hello-biff")
            .unwrap();
        comp.flush().unwrap();
        let mut bytes = comp.into_inner().into_inner();

        // Force the primary reader to reject the header while retaining the
        // bounded directory/FAT shape used by the rxls fallback.
        bytes[0x1C] = 0;
        bytes[0x1D] = 0;
        assert!(cfb::CompoundFile::open(Cursor::new(bytes.clone())).is_err());

        let stream = read_workbook_stream(&bytes).unwrap();
        assert_eq!(stream.bytes, b"hello-biff");
        assert_eq!(
            stream.container_mode,
            crate::ContainerParseMode::TolerantCfbDirectoryWalk
        );
    }

    /// A V3 container with a large `Aaa` stream stored before `Workbook`.
    fn two_stream_container(workbook: &[u8]) -> Vec<u8> {
        use std::io::{Cursor, Write};
        let mut comp =
            cfb::CompoundFile::create_with_version(cfb::Version::V3, Cursor::new(Vec::new()))
                .unwrap();
        for (name, data) in [("/Aaa", &[7u8; 8192][..]), ("/Workbook", workbook)] {
            comp.create_stream(name).unwrap().write_all(data).unwrap();
        }
        comp.flush().unwrap();
        comp.into_inner().into_inner()
    }

    fn u32_at(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    fn directory_entry(bytes: &[u8], name: &str) -> usize {
        let needle: Vec<u8> = name
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        bytes
            .windows(needle.len())
            .position(|window| window == needle)
            .unwrap()
    }

    #[test]
    fn cross_linked_workbook_chain_is_still_recovered_in_full() {
        let workbook: Vec<u8> = (0..20_000u32).map(|i| (i % 251) as u8).collect();
        let mut bytes = two_stream_container(&workbook);
        let fat = (u32_at(&bytes, 0x4C) as usize + 1) * 512;
        let next = |bytes: &[u8], sector: u32| u32_at(bytes, fat + sector as usize * 4);
        // Point the last `Aaa` sector into the middle of the `Workbook` chain.
        let start = u32_at(&bytes, directory_entry(&bytes, "Workbook") + 116);
        let middle = next(&bytes, next(&bytes, start));
        let mut last = u32_at(&bytes, directory_entry(&bytes, "Aaa") + 116);
        while next(&bytes, last) != 0xFFFF_FFFE {
            last = next(&bytes, last);
        }
        let link = fat + last as usize * 4;
        bytes[link..link + 4].copy_from_slice(&middle.to_le_bytes());

        let stream = read_workbook_stream(&bytes).unwrap();
        assert_eq!(stream.bytes, workbook);
        assert_eq!(
            stream.container_mode,
            crate::ContainerParseMode::TolerantCfbDirectoryWalk
        );
    }

    #[test]
    fn workbook_hidden_by_an_invalid_directory_link_is_still_recovered() {
        let workbook = vec![9u8; 20_000];
        let mut bytes = two_stream_container(&workbook);
        // Replace every link to the `Workbook` entry with a reserved value.
        let root = directory_entry(&bytes, "Root Entry");
        let id = ((directory_entry(&bytes, "Workbook") - root) / 128) as u32;
        let aaa = directory_entry(&bytes, "Aaa");
        let mut replaced = 0;
        for offset in [root + 76, aaa + 68, aaa + 72] {
            if u32_at(&bytes, offset) == id {
                bytes[offset..offset + 4].copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes());
                replaced += 1;
            }
        }
        assert_eq!(replaced, 1);

        let stream = read_workbook_stream(&bytes).unwrap();
        assert_eq!(stream.bytes, workbook);
        assert_eq!(
            stream.container_mode,
            crate::ContainerParseMode::TolerantCfbDirectoryWalk
        );
    }

    #[test]
    fn container_cut_inside_the_workbook_chain_reports_an_invalid_container() {
        // `cfb` opens it, but the chain runs past the end of the file and the
        // declared stream size exceeds the container.
        let mut bytes = two_stream_container(&[9u8; 20_000]);
        bytes.truncate(12_000);
        assert!(cfb::CompoundFile::open(std::io::Cursor::new(&bytes[..])).is_ok());
        assert!(matches!(
            read_workbook_stream(&bytes),
            Err(Error::InvalidCfb(_))
        ));
    }

    #[test]
    fn broken_workbook_chain_is_reported_as_recovered() {
        let mut bytes = two_stream_container(&[9u8; 20_000]);
        let fat = (u32_at(&bytes, 0x4C) as usize + 1) * 512;
        // Link the first `Workbook` sector outside the file. `cfb` ends the
        // chain there and returns one sector without an error.
        let start = u32_at(&bytes, directory_entry(&bytes, "Workbook") + 116);
        let link = fat + start as usize * 4;
        bytes[link..link + 4].copy_from_slice(&0x00FF_FFFFu32.to_le_bytes());

        let stream = read_workbook_stream(&bytes).unwrap();
        assert_eq!(stream.bytes, [9u8; 512]);
        assert_eq!(
            stream.container_mode,
            crate::ContainerParseMode::TolerantCfbDirectoryWalk
        );
    }

    #[test]
    fn encrypted_package_hidden_by_an_invalid_directory_link_is_still_reported() {
        use std::io::{Cursor, Write};
        let mut comp =
            cfb::CompoundFile::create_with_version(cfb::Version::V3, Cursor::new(Vec::new()))
                .unwrap();
        for name in ["/EncryptedPackage", "/EncryptionInfo"] {
            comp.create_stream(name).unwrap().write_all(b"x").unwrap();
        }
        comp.flush().unwrap();
        let mut bytes = comp.into_inner().into_inner();
        // Replace the root's child link, hiding both streams.
        let child = directory_entry(&bytes, "Root Entry") + 76;
        bytes[child..child + 4].copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes());
        let opened = cfb::CompoundFile::open(Cursor::new(&bytes[..])).unwrap();
        assert!(!opened.exists("/EncryptedPackage"));

        assert!(matches!(
            read_workbook_stream(&bytes),
            Err(Error::EncryptedPackage)
        ));
    }

    #[test]
    fn valid_container_without_a_workbook_still_reports_it_missing() {
        use std::io::{Cursor, Write};
        let mut comp = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        comp.create_stream("/Other")
            .unwrap()
            .write_all(b"data")
            .unwrap();
        comp.flush().unwrap();
        let bytes = comp.into_inner().into_inner();
        assert!(matches!(
            read_workbook_stream(&bytes),
            Err(Error::MissingWorkbook)
        ));
    }

    #[test]
    fn encrypted_package_container_is_reported_before_missing_workbook() {
        use std::io::{Cursor, Write};
        let mut comp = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        comp.create_stream("/EncryptedPackage")
            .unwrap()
            .write_all(b"encrypted-payload")
            .unwrap();
        comp.create_stream("/EncryptionInfo")
            .unwrap()
            .write_all(b"encryption-info")
            .unwrap();
        comp.flush().unwrap();
        let bytes = comp.into_inner().into_inner();

        let err = read_workbook_stream(&bytes).unwrap_err();
        assert_eq!(err.to_string(), "unsupported encrypted OOXML package");
    }

    #[test]
    fn tolerant_encrypted_package_container_is_reported_before_cfb_error() {
        use std::io::{Cursor, Write};
        let mut comp = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        comp.create_stream("/EncryptedPackage")
            .unwrap()
            .write_all(b"encrypted-payload")
            .unwrap();
        comp.create_stream("/EncryptionInfo")
            .unwrap()
            .write_all(b"encryption-info")
            .unwrap();
        comp.flush().unwrap();
        let mut bytes = comp.into_inner().into_inner();

        // Corrupt the byte-order mark (offset 0x1C, normally 0xFFFE) so
        // `cfb::open` rejects the file and the tolerant fallback path runs.
        bytes[0x1C] = 0x00;
        bytes[0x1D] = 0x00;

        let err = read_workbook_stream(&bytes).unwrap_err();
        assert_eq!(err.to_string(), "unsupported encrypted OOXML package");
    }

    #[test]
    fn malformed_ole2_container_reports_invalid_cfb_package() {
        let err =
            read_workbook_stream(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]).unwrap_err();
        assert_eq!(
            err.to_string(),
            "invalid CFB package: not a valid .xls compound file"
        );
    }

    #[test]
    fn rejects_oversized_declared_stream_size_without_aborting() {
        // A directory entry's declared `size` is attacker-controlled. A tiny file
        // that declares a multi-GiB Workbook stream must return an error, never
        // pre-allocate it (regression: `Vec::with_capacity(wb_size)` aborted the
        // process on a ~2.5 KB crafted input — uncatchable by `catch_unwind`).
        use std::io::{Cursor, Write};
        let mut comp = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        comp.create_stream("/Workbook")
            .unwrap()
            .write_all(b"hi")
            .unwrap();
        comp.flush().unwrap();
        let mut bytes = comp.into_inner().into_inner();
        // Corrupt the byte-order mark (offset 0x1C, normally 0xFFFE) so `cfb::open`
        // rejects the file and the tolerant fallback path runs.
        bytes[0x1C] = 0x00;
        bytes[0x1D] = 0x00;
        // A huge mini-stream cutoff (header 0x38) so the small stream is read via
        // the mini path (where the over-allocation lived).
        bytes[0x38..0x3C].copy_from_slice(&0x7FFF_FFFFu32.to_le_bytes());
        // Patch the "Workbook" directory entry's declared size (entry offset +120)
        // to ~2 GiB.
        let needle: Vec<u8> = "Workbook"
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        let pos = bytes
            .windows(needle.len())
            .position(|w| w == needle)
            .expect("Workbook directory entry present");
        bytes[pos + 120..pos + 128].copy_from_slice(&0x7FFF_FFF0u64.to_le_bytes());
        assert!(read_workbook_stream(&bytes).is_err());
    }
}
