//! Shared String Table (SST) decoding.
//!
//! The SST record (`0x00FC`) holds every distinct string in a BIFF8 workbook,
//! referenced by index from `LABELSST` cells. Large SSTs overflow the 8224-byte
//! record cap and continue into `CONTINUE` (`0x003C`) records — and a single
//! `XLUnicodeRichExtendedString` can be split across that boundary, with the
//! compression flag (`fHighByte`) **re-read** as the first byte of the next
//! chunk. This module handles that correctly.
//!
//! Reference: [MS-XLS] 2.4.265 (SST), 2.5.293 (XLUnicodeRichExtendedString).

/// A cursor that walks a sequence of record chunks (the SST body followed by
/// each CONTINUE body) as one logical byte stream.
struct Cursor<'a> {
    chunks: &'a [&'a [u8]],
    ci: usize,
    off: usize,
}

impl<'a> Cursor<'a> {
    fn new(chunks: &'a [&'a [u8]]) -> Self {
        Self {
            chunks,
            ci: 0,
            off: 0,
        }
    }

    /// Read one byte, advancing across chunk boundaries automatically.
    fn u8(&mut self) -> Option<u8> {
        while self.ci < self.chunks.len() {
            let chunk = self.chunks[self.ci];
            if self.off < chunk.len() {
                let b = chunk[self.off];
                self.off += 1;
                return Some(b);
            }
            self.ci += 1;
            self.off = 0;
        }
        None
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes([self.u8()?, self.u8()?]))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes([
            self.u8()?,
            self.u8()?,
            self.u8()?,
            self.u8()?,
        ]))
    }

    fn skip(&mut self, mut n: usize) {
        while n > 0 && self.ci < self.chunks.len() {
            let rem = self.chunks[self.ci].len().saturating_sub(self.off);
            if rem == 0 {
                self.ci += 1;
                self.off = 0;
                continue;
            }
            let take = n.min(rem);
            self.off += take;
            n -= take;
        }
    }

    /// Read `cch` code units into a UTF-8 `String`, honoring the
    /// CONTINUE-boundary rule that the compression flag (`grbit`) is
    /// **re-read** as the first byte of each continuation chunk. `grbit` is
    /// the flag in effect on entry.
    fn read_chars(&mut self, cch: usize, mut grbit: u8, utf16_scratch: &mut Vec<u16>) -> String {
        if cch == 0 {
            return String::new();
        }
        // Advance past any exhausted chunk before inspecting the fast path;
        // a string header that ends exactly at a chunk boundary still re-reads
        // its compression flag from the first byte of the CONTINUE chunk.
        while self.ci < self.chunks.len() && self.off >= self.chunks[self.ci].len() {
            self.ci += 1;
            self.off = 0;
            if self.ci < self.chunks.len() && !self.chunks[self.ci].is_empty() {
                grbit = self.chunks[self.ci][0];
                self.off = 1;
            }
        }
        if self.ci >= self.chunks.len() {
            return String::new();
        }

        // Fast path: the entire character payload fits in the current chunk.
        let chunk = self.chunks[self.ci];
        let avail = chunk.len() - self.off;
        if grbit & 0x01 == 0 {
            if avail >= cch {
                let slice = &chunk[self.off..self.off + cch];
                self.off += cch;
                if slice.is_ascii() {
                    if let Ok(s) = std::str::from_utf8(slice) {
                        return s.to_owned();
                    }
                }
                let mut out = String::with_capacity(cch.saturating_mul(2));
                for &b in slice {
                    out.push(char::from(b));
                }
                return out;
            }
        } else if let Some(byte_len) = cch.checked_mul(2) {
            if avail >= byte_len {
                let slice = &chunk[self.off..self.off + byte_len];
                self.off += byte_len;
                utf16_scratch.clear();
                utf16_scratch.extend(
                    slice
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|&pair| u16::from_le_bytes(pair)),
                );
                return String::from_utf16_lossy(utf16_scratch);
            }
        }

        // Multi-chunk path: decode across CONTINUE boundaries into the shared
        // UTF-16 scratch buffer so surrogate pairs spanning a split stay intact.
        utf16_scratch.clear();
        let mut read = 0usize;
        while read < cch {
            while self.ci < self.chunks.len() && self.off >= self.chunks[self.ci].len() {
                self.ci += 1;
                self.off = 0;
                if self.ci < self.chunks.len() && !self.chunks[self.ci].is_empty() {
                    grbit = self.chunks[self.ci][0];
                    self.off = 1;
                }
            }
            if self.ci >= self.chunks.len() {
                break;
            }
            let chunk = self.chunks[self.ci];
            let avail = chunk.len() - self.off;
            let rem = cch - read;
            if grbit & 0x01 != 0 {
                // fHighByte: uncompressed UTF-16LE (2 bytes/char).
                let pairs = (avail / 2).min(rem);
                if pairs > 0 {
                    let byte_len = pairs * 2;
                    utf16_scratch.extend(
                        chunk[self.off..self.off + byte_len]
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|&pair| u16::from_le_bytes(pair)),
                    );
                    self.off += byte_len;
                    read += pairs;
                } else {
                    let (Some(lo), Some(hi)) = (self.u8(), self.u8()) else {
                        break;
                    };
                    utf16_scratch.push(u16::from_le_bytes([lo, hi]));
                    read += 1;
                }
            } else {
                // Compressed: 1 byte = the low byte of the code unit (Latin-1).
                let take = rem.min(avail);
                utf16_scratch.extend(
                    chunk[self.off..self.off + take]
                        .iter()
                        .map(|&b| u16::from(b)),
                );
                self.off += take;
                read += take;
            }
        }
        String::from_utf16_lossy(utf16_scratch)
    }

    /// Read one `XLUnicodeRichExtendedString` (an SST entry), handling CONTINUE
    /// splits and skipping its trailing rich-run / phonetic data.
    fn read_string(&mut self, utf16_scratch: &mut Vec<u16>) -> Option<String> {
        let cch = self.u16()? as usize;
        let grbit = self.u8()?;
        let rich = if grbit & 0x08 != 0 {
            self.u16()? as usize
        } else {
            0
        };
        let ext = if grbit & 0x04 != 0 {
            self.u32()? as usize
        } else {
            0
        };
        let s = self.read_chars(cch, grbit, utf16_scratch);
        // Rich-formatting runs (4 bytes each) and extended (phonetic) data
        // trail the character array and never carry a continuation grbit.
        self.skip(rich.saturating_mul(4));
        self.skip(ext);
        Some(s)
    }

    /// Read one plain `XLUnicodeString` (`cch` + `grbit` + chars, no rich/ext
    /// run tables), handling CONTINUE splits. Used for `LABEL`/`STRING` cells.
    fn read_plain(&mut self, utf16_scratch: &mut Vec<u16>) -> Option<String> {
        let cch = self.u16()? as usize;
        let grbit = self.u8()?;
        Some(self.read_chars(cch, grbit, utf16_scratch))
    }
}

/// Parse the SST into its ordered list of unique strings.
///
/// `chunks[0]` is the SST record body (which begins with `cstTotal:u32` and
/// `cstUnique:u32`); `chunks[1..]` are the bodies of the following `CONTINUE`
/// records.
pub(crate) fn parse(chunks: &[&[u8]]) -> Vec<String> {
    let mut cur = Cursor::new(chunks);
    let _total = cur.u32();
    let unique = cur.u32().unwrap_or(0) as usize;
    let mut out = Vec::with_capacity(unique.min(1 << 20));
    let mut utf16_scratch = Vec::new();
    for _ in 0..unique {
        match cur.read_string(&mut utf16_scratch) {
            Some(s) => out.push(s),
            None => break,
        }
    }
    out
}

/// Read one plain `XLUnicodeString` that may span CONTINUE records, starting
/// `skip` bytes into the first chunk (to step over a cell-record header),
/// reusing a caller-owned UTF-16 scratch buffer and avoiding multi-chunk
/// cursor overhead on uncontinued records.
pub(crate) fn read_continued_plain_with_scratch(
    chunks: &[&[u8]],
    skip: usize,
    utf16_scratch: &mut Vec<u16>,
) -> Option<String> {
    if chunks.len() == 1 {
        let data = chunks[0];
        let off = skip;
        let cch = u16::from_le_bytes([*data.get(off)?, *data.get(off + 1)?]) as usize;
        let grbit = *data.get(off + 2)?;
        if cch == 0 {
            return Some(String::new());
        }
        let payload = data.get(off + 3..)?;
        if grbit & 0x01 == 0 {
            let slice = payload.get(..cch).unwrap_or(payload);
            if slice.is_ascii() {
                if let Ok(s) = std::str::from_utf8(slice) {
                    return Some(s.to_owned());
                }
            }
            let mut out = String::with_capacity(slice.len().saturating_mul(2));
            for &b in slice {
                out.push(char::from(b));
            }
            return Some(out);
        }
        let avail_chars = (payload.len() / 2).min(cch);
        let slice = &payload[..avail_chars * 2];
        utf16_scratch.clear();
        utf16_scratch.extend(
            slice
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&pair| u16::from_le_bytes(pair)),
        );
        return Some(String::from_utf16_lossy(utf16_scratch));
    }
    let mut cur = Cursor::new(chunks);
    cur.skip(skip);
    cur.read_plain(utf16_scratch)
}

/// Read one `XLUnicodeRichExtendedString` outside the SST (for BIFF8
/// `RSTRING`), including its optional rich/phonetic headers and trailing data.
pub(crate) fn read_continued_rich(chunks: &[&[u8]], skip: usize) -> Option<String> {
    let mut cur = Cursor::new(chunks);
    cur.skip(skip);
    let mut utf16_scratch = Vec::new();
    cur.read_string(&mut utf16_scratch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compressed_and_uncompressed_strings() {
        // SST header: cstTotal=2, cstUnique=2.
        let mut body = Vec::new();
        body.extend_from_slice(&2u32.to_le_bytes());
        body.extend_from_slice(&2u32.to_le_bytes());
        // string 1: "AB" compressed (cch=2, grbit=0)
        body.extend_from_slice(&2u16.to_le_bytes());
        body.push(0x00);
        body.extend_from_slice(b"AB");
        // string 2: "가" uncompressed (cch=1, grbit=1, UTF-16LE)
        body.extend_from_slice(&1u16.to_le_bytes());
        body.push(0x01);
        body.extend_from_slice(&('가' as u16).to_le_bytes());

        let strings = parse(&[&body]);
        assert_eq!(strings, vec!["AB".to_string(), "가".to_string()]);
    }

    #[test]
    fn string_split_across_continue_reuses_grbit() {
        // One uncompressed 4-char string "ABCD" split after 2 chars; the second
        // chunk begins with a fresh grbit byte (still uncompressed).
        let mut head = Vec::new();
        head.extend_from_slice(&1u32.to_le_bytes()); // cstTotal
        head.extend_from_slice(&1u32.to_le_bytes()); // cstUnique
        head.extend_from_slice(&4u16.to_le_bytes()); // cch = 4
        head.push(0x01); // grbit uncompressed
        head.extend_from_slice(&('A' as u16).to_le_bytes());
        head.extend_from_slice(&('B' as u16).to_le_bytes());

        let mut cont = vec![0x01u8]; // continuation grbit
        cont.extend_from_slice(&('C' as u16).to_le_bytes());
        cont.extend_from_slice(&('D' as u16).to_le_bytes());

        let strings = parse(&[&head, &cont]);
        assert_eq!(strings, vec!["ABCD".to_string()]);
    }

    #[test]
    fn compressed_latin1_high_bytes_are_not_misread_as_utf8() {
        // 0xC3 0xA9 is valid UTF-8 for "é", but BIFF8 compressed strings
        // (grbit & 1 == 0) are Latin-1 code points U+0000..=U+00FF ("Ã©").
        let mut body = Vec::new();
        body.extend_from_slice(&2u32.to_le_bytes());
        body.extend_from_slice(&2u32.to_le_bytes());
        // String 1: Latin-1 high bytes that happen to form valid UTF-8.
        body.extend_from_slice(&2u16.to_le_bytes());
        body.push(0x00);
        body.extend_from_slice(&[0xC3, 0xA9]);
        // String 2: compressed string with rich-run and phonetic tails skipped.
        body.extend_from_slice(&2u16.to_le_bytes());
        body.push(0x0C); // fRichSt (0x08) | fExtSt (0x04)
        body.extend_from_slice(&1u16.to_le_bytes()); // cRun = 1 (4 bytes)
        body.extend_from_slice(&3u32.to_le_bytes()); // cbExtRst = 3 bytes
        body.extend_from_slice(b"OK");
        body.extend_from_slice(&[0u8; 4]); // rich run
        body.extend_from_slice(&[0u8; 3]); // phonetic ext

        let strings = parse(&[&body]);
        assert_eq!(
            strings,
            vec!["\u{00C3}\u{00A9}".to_string(), "OK".to_string()]
        );
    }
}
