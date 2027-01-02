//! XLSX style-table parsing and style model resolution.

use std::collections::HashMap;

use quick_xml::events::Event;
use quick_xml::Reader;

use super::theme::{apply_tint, color_attr, parse_color, ThemeColors};
#[cfg(test)]
use super::unique_parsed_attr;
use super::{attr, attr_true, local, parse_bool_attr, unique_attr};
use crate::model::{CellStyleOverlay, TableStyleDefinition, TableStyleRegion};
use crate::{
    format, Alignment, Border, BorderStyle, CellProtection, CellStyle, Color, Fill, Font,
    FormatPattern, FormatScript, HAlign, StyleLoss, StyleLossKind, VAlign,
};
pub(super) const MAX_XLSX_STYLE_RECORDS: usize = 65_536;
const MAX_XLSX_CUSTOM_NUMBER_FORMATS: usize = 65_536;
pub(super) const MAX_XLSX_FORMAT_CODE_BYTES: usize = 4_096;
pub(super) const MAX_XLSX_INDEXED_COLORS: usize = 256;
// [MS-OI29500] Part 1 §18.4.11: Office accepts SpreadsheetML font sizes from
// 1 through 409.55 points. The verified renderer sidecar is deliberately
// narrower because the public Font model uses whole points: only exact
// integral source values through 409 are eligible.
const MAX_VERIFIED_XLSX_FONT_SIZE_POINTS: u16 = 409;

/// Per-style number format, derived from `styles.xml`.
#[derive(Default)]
pub(crate) struct Styles {
    /// `numFmtId` per `cellXfs` style index.
    pub(crate) xf_numfmt: Vec<u16>,
    /// Pre-classified number-format kind per `cellXfs` style index.
    pub(super) xf_kind: Vec<format::Kind>,
    /// Dense slot index into `compiled_custom_slots` per `cellXfs` style index.
    pub(super) xf_compiled_custom: Vec<Option<u32>>,
    /// Custom `formatCode` strings keyed by `numFmtId`.
    pub(crate) custom: HashMap<u16, String>,
    /// Pre-compiled custom number formats keyed by `numFmtId`.
    pub(crate) compiled_custom: HashMap<u16, format::CompiledCustomFormat>,
    /// Dense table of compiled custom formats referenced by `xf_compiled_custom`.
    pub(super) compiled_custom_slots: Vec<format::CompiledCustomFormat>,
    /// Custom OOXML indexed color table from `<colors><indexedColors>`.
    pub(super) indexed_colors: Vec<Color>,
    /// Full differential styles and typed parse losses per `dxfs` index.
    pub(super) differential_styles: Vec<DifferentialStyle>,
    /// Common public style subset per `cellXfs` index.
    pub(super) cell_styles: Vec<CellStyle>,
    /// Exact integral Normal-style font size retained only when the first cell
    /// XF and named/built-in Normal style resolve to the same source font.
    pub(super) xlsx_normal_font_size_pt: Option<u16>,
    /// Exact integral source font size per retained `cellXfs` record.
    ///
    /// Entries are `None` when the XF/font provenance is inherited,
    /// fractional, malformed, duplicated, out of range, or otherwise
    /// ambiguous.
    pub(super) xlsx_cell_xf_font_sizes_pt: Vec<Option<u16>>,
    /// Sparse direct-format overlays per `cellXfs` style index.
    pub(super) cell_style_overlays: Vec<CellStyleOverlay>,
    /// Imported custom table region styles keyed by `<tableStyle name>`.
    pub(super) table_styles: HashMap<String, ParsedTableStyle>,
    /// Workbook-global style-table truncation and parse losses.
    pub(super) losses: Vec<StyleLoss>,
}

impl Styles {
    #[inline]
    pub(super) fn format_id(&self, style_idx: usize) -> u16 {
        self.xf_numfmt.get(style_idx).copied().unwrap_or(0)
    }

    #[inline]
    pub(super) fn kind(&self, style_idx: usize) -> format::Kind {
        if let Some(&kind) = self.xf_kind.get(style_idx) {
            return kind;
        }
        let numfmt_id = self.format_id(style_idx);
        if let Some(compiled) = self.compiled_custom.get(&numfmt_id) {
            compiled.kind
        } else {
            format::classify(numfmt_id, self.custom.get(&numfmt_id).map(String::as_str))
        }
    }

    #[inline]
    pub(super) fn compiled_custom_format(
        &self,
        style_idx: usize,
    ) -> Option<&format::CompiledCustomFormat> {
        if !self.xf_compiled_custom.is_empty() {
            let slot = self.xf_compiled_custom.get(style_idx).copied().flatten()?;
            return self.compiled_custom_slots.get(slot as usize);
        }
        let numfmt_id = self.xf_numfmt.get(style_idx).copied()?;
        self.compiled_custom.get(&numfmt_id)
    }

    pub(super) fn differential_style(&self, dxf_id: usize) -> Option<&DifferentialStyle> {
        self.differential_styles.get(dxf_id)
    }

    pub(super) fn cell_style(&self, style_idx: usize) -> Option<&CellStyle> {
        self.cell_styles.get(style_idx)
    }

    pub(super) fn xlsx_cell_font_size_pt(&self, style_idx: usize) -> Option<u16> {
        self.xlsx_cell_xf_font_sizes_pt
            .get(style_idx)
            .copied()
            .flatten()
    }

    pub(super) fn cell_style_overlay(&self, style_idx: usize) -> Option<&CellStyleOverlay> {
        self.cell_style_overlays.get(style_idx)
    }

    pub(super) fn table_style(&self, name: &str, theme: &ThemeColors) -> Option<ParsedTableStyle> {
        self.table_styles
            .get(name)
            .cloned()
            .or_else(|| built_in_table_style(name, theme))
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct DifferentialStyle {
    pub(super) style: CellStyle,
    pub(super) losses: Vec<StyleLoss>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct ParsedTableStyle {
    pub(super) definition: TableStyleDefinition,
    pub(super) losses: Vec<StyleLoss>,
}

fn is_stylesheet_section(name: &[u8]) -> bool {
    matches!(
        name,
        b"numFmts"
            | b"fonts"
            | b"fills"
            | b"borders"
            | b"cellStyleXfs"
            | b"cellXfs"
            | b"cellStyles"
            | b"dxfs"
            | b"tableStyles"
            | b"colors"
            | b"extLst"
    )
}

fn parse_indexed_colors(xml: &str, losses: &mut Vec<StyleLoss>) -> Vec<Color> {
    let mut r = Reader::from_str(xml);
    let mut colors = Vec::new();
    let mut in_indexed_colors = false;
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                let qname = e.name();
                let name = local(qname.as_ref());
                match name {
                    b"indexedColors" => in_indexed_colors = true,
                    b"rgbColor" if in_indexed_colors => {
                        if let Some(color) = attr(&e, b"rgb").as_deref().and_then(parse_color) {
                            if colors.len() < MAX_XLSX_INDEXED_COLORS {
                                colors.push(color);
                            } else {
                                add_differential_loss(losses, StyleLossKind::LimitExceeded, 1);
                            }
                        }
                    }
                    _ if !in_indexed_colors && name != b"colors" && is_stylesheet_section(name) => {
                        let Ok(_) = r.read_to_end(qname) else {
                            break;
                        };
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) if in_indexed_colors && local(e.name().as_ref()) == b"rgbColor" => {
                if let Some(color) = attr(&e, b"rgb").as_deref().and_then(parse_color) {
                    if colors.len() < MAX_XLSX_INDEXED_COLORS {
                        colors.push(color);
                    } else {
                        add_differential_loss(losses, StyleLossKind::LimitExceeded, 1);
                    }
                }
            }
            Ok(Event::End(e)) if local(e.name().as_ref()) == b"indexedColors" => {
                in_indexed_colors = false;
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    colors
}

/// `<styleSheet>`: `<numFmts><numFmt numFmtId formatCode/>` + the `<cellXfs>`
/// `<xf numFmtId/>` list (cell `s` indexes cellXfs).
fn retain_custom_number_format(styles: &mut Styles, e: &quick_xml::events::BytesStart<'_>) {
    let (Some(id), Some(code)) = (attr(e, b"numFmtId"), attr(e, b"formatCode")) else {
        return;
    };
    let Ok(id) = id.parse::<u16>() else {
        return;
    };
    if code.len() > MAX_XLSX_FORMAT_CODE_BYTES {
        add_differential_loss(&mut styles.losses, StyleLossKind::LimitExceeded, 1);
        return;
    }
    if !styles.custom.contains_key(&id) && styles.custom.len() >= MAX_XLSX_CUSTOM_NUMBER_FORMATS {
        add_differential_loss(&mut styles.losses, StyleLossKind::LimitExceeded, 1);
        return;
    }
    styles
        .compiled_custom
        .insert(id, format::CompiledCustomFormat::compile(&code));
    styles.custom.insert(id, code);
}

#[inline]
fn decode_attr_cow<'a>(
    attribute: &'a quick_xml::events::attributes::Attribute<'a>,
) -> Option<std::borrow::Cow<'a, str>> {
    crate::xmlattr::decode_cow(attribute)
}

fn unique_parsed_attr_cow<T: std::str::FromStr>(
    e: &quick_xml::events::BytesStart<'_>,
    key: &[u8],
) -> std::result::Result<Option<T>, ()> {
    let mut value = None;
    for attribute in e.attributes() {
        let attribute = attribute.map_err(|_| ())?;
        if local(attribute.key.as_ref()) != key {
            continue;
        }
        if value.is_some() {
            return Err(());
        }
        let decoded = decode_attr_cow(&attribute).ok_or(())?;
        value = Some(decoded.parse::<T>().map_err(|_| ())?);
    }
    Ok(value)
}

struct CellStyleNormalAttrs {
    builtin_id: Option<u32>,
    named_normal: bool,
    xf_id: std::result::Result<Option<usize>, ()>,
}

/// Single-pass zero-allocation extraction of `<cellStyle builtinId name xfId/>`
/// preserving exact duplicate-attribute and parse-error provenance rules.
fn parse_cell_style_normal_attrs(
    e: &quick_xml::events::BytesStart<'_>,
) -> std::result::Result<CellStyleNormalAttrs, ()> {
    let mut builtin_seen = false;
    let mut builtin_id: Option<u32> = None;
    let mut name_seen = false;
    let mut named_normal = false;
    let mut xf_seen = false;
    let mut xf_id: std::result::Result<Option<usize>, ()> = Ok(None);
    for attribute in e.attributes() {
        let attribute = attribute.map_err(|_| ())?;
        match local(attribute.key.as_ref()) {
            b"builtinId" => {
                if builtin_seen {
                    return Err(());
                }
                builtin_seen = true;
                let decoded = decode_attr_cow(&attribute).ok_or(())?;
                builtin_id = Some(decoded.parse::<u32>().map_err(|_| ())?);
            }
            b"name" => {
                if name_seen {
                    return Err(());
                }
                name_seen = true;
                let decoded = decode_attr_cow(&attribute).ok_or(())?;
                named_normal = decoded.eq_ignore_ascii_case("Normal");
            }
            b"xfId" => {
                if xf_seen {
                    xf_id = Err(());
                } else {
                    xf_seen = true;
                    xf_id = decode_attr_cow(&attribute)
                        .and_then(|val| val.parse::<usize>().ok())
                        .map(Some)
                        .ok_or(());
                }
            }
            _ => {}
        }
    }
    Ok(CellStyleNormalAttrs {
        builtin_id,
        named_normal,
        xf_id,
    })
}

#[derive(Clone, Copy)]
enum ExactFontSize {
    Absent,
    Valid(u16),
    Invalid,
}

impl ExactFontSize {
    fn observe(self, value: Option<u16>) -> Self {
        match self {
            Self::Absent => value.map_or(Self::Invalid, Self::Valid),
            Self::Valid(_) | Self::Invalid => Self::Invalid,
        }
    }

    fn invalidate(self) -> Self {
        Self::Invalid
    }

    fn value(self) -> Option<u16> {
        match self {
            Self::Valid(value) => Some(value),
            Self::Absent | Self::Invalid => None,
        }
    }
}

struct RawCellXf {
    num_fmt_id: u16,
    font_id: Option<usize>,
    fill_id: Option<usize>,
    border_id: Option<usize>,
    apply_font: Option<bool>,
    apply_fill: Option<bool>,
    apply_border: Option<bool>,
    apply_num_fmt: Option<bool>,
    apply_alignment: Option<bool>,
    apply_protection: Option<bool>,
    alignment: Option<Alignment>,
    protection: Option<CellProtection>,
}

impl RawCellXf {
    fn into_resolved(
        self,
        fonts: &[Font],
        fills: &[Fill],
        borders: &[Border],
        custom: &HashMap<u16, String>,
    ) -> (CellStyle, CellStyleOverlay) {
        let num_fmt_str = custom
            .get(&self.num_fmt_id)
            .cloned()
            .or_else(|| built_in_num_fmt(self.num_fmt_id).map(str::to_string));
        let replace_font = self
            .apply_font
            .unwrap_or_else(|| self.font_id.is_some_and(|id| id != 0));
        let replace_fill = self
            .apply_fill
            .unwrap_or_else(|| self.fill_id.is_some_and(|id| id != 0));
        let replace_border = self
            .apply_border
            .unwrap_or_else(|| self.border_id.is_some_and(|id| id != 0));
        let replace_num_fmt = self.apply_num_fmt.unwrap_or(self.num_fmt_id != 0);
        let mut replace_alignment = self.apply_alignment.unwrap_or(false);
        let mut replace_protection = self.apply_protection.unwrap_or(false);

        let font = self.font_id.and_then(|id| fonts.get(id).cloned());
        let pattern_fill = self.fill_id.and_then(|id| fills.get(id).copied());
        let border = self.border_id.and_then(|id| borders.get(id).cloned());

        let overlay_align = if self.alignment.is_some() && self.apply_alignment != Some(false) {
            replace_alignment = true;
            self.alignment.clone()
        } else {
            None
        };
        let overlay_protection =
            if self.protection.is_some() && self.apply_protection != Some(false) {
                replace_protection = true;
                self.protection.clone()
            } else {
                None
            };

        let overlay = CellStyleOverlay {
            style: CellStyle {
                font: if replace_font { font.clone() } else { None },
                fill: None,
                pattern_fill: if replace_fill { pattern_fill } else { None },
                border: if replace_border { border.clone() } else { None },
                num_fmt: if replace_num_fmt {
                    num_fmt_str.clone()
                } else {
                    None
                },
                align: overlay_align,
                protection: overlay_protection,
            },
            replace_font,
            replace_fill,
            replace_border,
            replace_num_fmt,
            replace_alignment,
            replace_protection,
        };
        let style = CellStyle {
            font,
            fill: None,
            pattern_fill,
            border,
            num_fmt: num_fmt_str,
            align: self.alignment,
            protection: self.protection,
        };
        (style, overlay)
    }
}

struct ParsedCellXfAttrs {
    raw: RawCellXf,
    /// `Err(())` when `fontId` or `xfId` was duplicated/malformed for normal-font provenance.
    normal_font_id: std::result::Result<Option<usize>, ()>,
    normal_style_id: std::result::Result<Option<usize>, ()>,
    /// Candidate for `verified_xlsx_cell_xf_font_sizes`.
    font_candidate: Option<XlsxCellXfFontCandidate>,
}

fn parse_cell_xf_attrs(e: &quick_xml::events::BytesStart<'_>) -> ParsedCellXfAttrs {
    let mut num_fmt_seen = false;
    let mut num_fmt_id = 0_u16;
    let mut font_seen = false;
    let mut font_dup = false;
    let mut font_parse_err = false;
    let mut font_id: Option<usize> = None;
    let mut fill_seen = false;
    let mut fill_id: Option<usize> = None;
    let mut border_seen = false;
    let mut border_id: Option<usize> = None;
    let mut xf_seen = false;
    let mut xf_dup = false;
    let mut xf_parse_err = false;
    let mut xf_id: Option<usize> = None;
    let mut apply_font_seen = false;
    let mut apply_font_dup = false;
    let mut apply_font_err = false;
    let mut apply_font: Option<bool> = None;
    let mut apply_fill_seen = false;
    let mut apply_fill: Option<bool> = None;
    let mut apply_border_seen = false;
    let mut apply_border: Option<bool> = None;
    let mut apply_num_fmt_seen = false;
    let mut apply_num_fmt: Option<bool> = None;
    let mut apply_alignment_seen = false;
    let mut apply_alignment: Option<bool> = None;
    let mut apply_protection_seen = false;
    let mut apply_protection: Option<bool> = None;
    let mut any_attr_err = false;

    // Keep duplicate-attribute checks enabled so `<xf>` font provenance matches
    // `unique_attr` fail-closed semantics on any duplicated attribute.
    for attr_res in e.attributes() {
        let Ok(attribute) = attr_res else {
            any_attr_err = true;
            continue;
        };
        let key = local(attribute.key.as_ref());
        match key {
            b"numFmtId" => {
                if num_fmt_seen {
                    any_attr_err = true;
                } else if let Some(val) = decode_attr_cow(&attribute) {
                    num_fmt_seen = true;
                    num_fmt_id = val.parse::<u16>().unwrap_or(0);
                }
            }
            b"fontId" => {
                if font_seen {
                    font_dup = true;
                } else {
                    font_seen = true;
                    match decode_attr_cow(&attribute) {
                        Some(val) => match val.parse::<usize>() {
                            Ok(id) => font_id = Some(id),
                            Err(_) => font_parse_err = true,
                        },
                        None => font_parse_err = true,
                    }
                }
            }
            b"fillId" => {
                if fill_seen {
                    any_attr_err = true;
                } else if let Some(val) = decode_attr_cow(&attribute) {
                    fill_seen = true;
                    fill_id = val.parse::<usize>().ok();
                }
            }
            b"borderId" => {
                if border_seen {
                    any_attr_err = true;
                } else if let Some(val) = decode_attr_cow(&attribute) {
                    border_seen = true;
                    border_id = val.parse::<usize>().ok();
                }
            }
            b"xfId" => {
                if xf_seen {
                    xf_dup = true;
                } else {
                    xf_seen = true;
                    match decode_attr_cow(&attribute) {
                        Some(val) => match val.parse::<usize>() {
                            Ok(id) => xf_id = Some(id),
                            Err(_) => xf_parse_err = true,
                        },
                        None => xf_parse_err = true,
                    }
                }
            }
            b"applyFont" => {
                if apply_font_seen {
                    apply_font_dup = true;
                } else {
                    apply_font_seen = true;
                    match decode_attr_cow(&attribute) {
                        Some(val) => match parse_bool_attr(&val) {
                            Some(b) => apply_font = Some(b),
                            None => apply_font_err = true,
                        },
                        None => apply_font_err = true,
                    }
                }
            }
            b"applyFill" => {
                if apply_fill_seen {
                    any_attr_err = true;
                } else if let Some(val) = decode_attr_cow(&attribute) {
                    apply_fill_seen = true;
                    apply_fill = parse_bool_attr(&val);
                }
            }
            b"applyBorder" => {
                if apply_border_seen {
                    any_attr_err = true;
                } else if let Some(val) = decode_attr_cow(&attribute) {
                    apply_border_seen = true;
                    apply_border = parse_bool_attr(&val);
                }
            }
            b"applyNumberFormat" => {
                if apply_num_fmt_seen {
                    any_attr_err = true;
                } else if let Some(val) = decode_attr_cow(&attribute) {
                    apply_num_fmt_seen = true;
                    apply_num_fmt = parse_bool_attr(&val);
                }
            }
            b"applyAlignment" => {
                if apply_alignment_seen {
                    any_attr_err = true;
                } else if let Some(val) = decode_attr_cow(&attribute) {
                    apply_alignment_seen = true;
                    apply_alignment = parse_bool_attr(&val);
                }
            }
            b"applyProtection" => {
                if apply_protection_seen {
                    any_attr_err = true;
                } else if let Some(val) = decode_attr_cow(&attribute) {
                    apply_protection_seen = true;
                    apply_protection = parse_bool_attr(&val);
                }
            }
            _ => {}
        }
    }

    let normal_font_id = if any_attr_err || font_dup || font_parse_err {
        Err(())
    } else {
        Ok(font_id)
    };
    let normal_style_id = if any_attr_err || xf_dup || xf_parse_err {
        Err(())
    } else {
        Ok(xf_id)
    };
    let font_candidate = if any_attr_err || font_dup || font_parse_err {
        None
    } else if let Some(fid) = font_id {
        if apply_font_dup || apply_font_err {
            None
        } else if let Some(explicit) = apply_font {
            Some(XlsxCellXfFontCandidate {
                font_id: fid,
                font_use: XlsxCellXfFontUse::Explicit(explicit),
            })
        } else if xf_dup || xf_parse_err {
            None
        } else {
            Some(XlsxCellXfFontCandidate {
                font_id: fid,
                font_use: XlsxCellXfFontUse::Implicit { style_xf_id: xf_id },
            })
        }
    } else {
        None
    };

    ParsedCellXfAttrs {
        raw: RawCellXf {
            num_fmt_id,
            font_id,
            fill_id,
            border_id,
            apply_font,
            apply_fill,
            apply_border,
            apply_num_fmt,
            apply_alignment,
            apply_protection,
            alignment: None,
            protection: None,
        },
        normal_font_id,
        normal_style_id,
        font_candidate,
    }
}

/// Lean single-pass number-format parser for streaming [`crate::WorkbookReader`].
///
/// Extracts only `<numFmts><numFmt numFmtId formatCode/>` and `<cellXfs><xf numFmtId/>`
/// (ECMA-376 §18.8.30 / §18.8.10), skipping fonts, fills, borders, `cellStyleXfs`,
/// `cellStyles`, `dxfs`, `tableStyles`, `colors`, and `extLst` while enforcing the
/// same record and format-code caps as [`parse_styles`].
pub(crate) fn parse_stream_number_formats(xml: &str) -> crate::stream::StreamNumberFormats {
    let mut reader = Reader::from_str(xml);
    let mut xf_numfmt: Vec<u16> = Vec::new();
    let mut custom: HashMap<u16, String> = HashMap::new();
    let mut in_cell_xfs = false;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let qname = e.name();
                let name = local(qname.as_ref());
                if in_cell_xfs {
                    if name == b"xf" && xf_numfmt.len() < MAX_XLSX_STYLE_RECORDS {
                        xf_numfmt.push(parse_xf_numfmt_id(&e));
                    }
                } else {
                    match name {
                        b"cellXfs" => in_cell_xfs = true,
                        b"numFmt" => retain_stream_custom_numfmt(&mut custom, &e),
                        b"fonts" | b"fills" | b"borders" | b"cellStyleXfs" | b"cellStyles"
                        | b"dxfs" | b"tableStyles" | b"colors" | b"extLst"
                            if reader.read_to_end(qname).is_err() =>
                        {
                            break;
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Empty(e)) => {
                let qname = e.name();
                let name = local(qname.as_ref());
                if in_cell_xfs {
                    if name == b"xf" && xf_numfmt.len() < MAX_XLSX_STYLE_RECORDS {
                        xf_numfmt.push(parse_xf_numfmt_id(&e));
                    }
                } else if name == b"numFmt" {
                    retain_stream_custom_numfmt(&mut custom, &e);
                }
            }
            Ok(Event::End(e)) if in_cell_xfs && local(e.name().as_ref()) == b"cellXfs" => {
                in_cell_xfs = false;
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    crate::stream::StreamNumberFormats::from_parts(xf_numfmt, custom)
}

fn retain_stream_custom_numfmt(
    custom: &mut HashMap<u16, String>,
    e: &quick_xml::events::BytesStart<'_>,
) {
    let mut id_seen = false;
    let mut id: Option<u16> = None;
    let mut code_seen = false;
    let mut code: Option<String> = None;
    let mut attrs = e.attributes();
    attrs.with_checks(false);
    for attribute in attrs.flatten() {
        match local(attribute.key.as_ref()) {
            b"numFmtId" if !id_seen => {
                if let Some(val) = decode_attr_cow(&attribute) {
                    id_seen = true;
                    id = val.parse::<u16>().ok();
                }
            }
            b"formatCode" if !code_seen => {
                if let Some(val) = decode_attr_cow(&attribute) {
                    code_seen = true;
                    if val.len() <= MAX_XLSX_FORMAT_CODE_BYTES {
                        code = Some(val.into_owned());
                    }
                }
            }
            _ => {}
        }
        if id_seen && code_seen {
            break;
        }
    }
    let (Some(id), Some(code)) = (id, code) else {
        return;
    };
    if !custom.contains_key(&id) && custom.len() >= MAX_XLSX_CUSTOM_NUMBER_FORMATS {
        return;
    }
    custom.insert(id, code);
}

#[inline]
fn parse_xf_numfmt_id(e: &quick_xml::events::BytesStart<'_>) -> u16 {
    let mut attrs = e.attributes();
    attrs.with_checks(false);
    for attribute in attrs.flatten() {
        if local(attribute.key.as_ref()) != b"numFmtId" {
            continue;
        }
        if let Some(val) = decode_attr_cow(&attribute) {
            return val.parse::<u16>().unwrap_or(0);
        }
    }
    0
}

pub(crate) fn parse_styles(xml: &str, theme: &ThemeColors) -> Styles {
    let mut styles = Styles::default();
    if !theme.source_valid() {
        add_differential_loss(&mut styles.losses, StyleLossKind::UnsupportedProperty, 1);
    }
    if xml.contains("indexedColors") {
        styles.indexed_colors = parse_indexed_colors(xml, &mut styles.losses);
    }

    // Single XML pass over `styles.xml` covering numFmts, fonts (with exact
    // provenance), fills, borders, cellStyleXfs, cellXfs, cellStyles, dxfs,
    // and tableStyles.
    let mut reader = Reader::from_str(xml);
    let mut depth = 0_usize;
    let mut saw_root = false;
    let mut root_open = false;

    // Fonts state (matching `parse_font_table` provenance rules).
    let mut in_fonts = false;
    let mut fonts_depth = None;
    let mut saw_fonts = false;
    let mut font_records_seen = 0_usize;
    let mut font_table_complete = true;
    let mut current_font: Option<Font> = None;
    let mut current_font_depth = None;
    let mut current_exact_size = ExactFontSize::Absent;
    let mut current_saw_name = false;
    let mut current_saw_bold = false;
    let mut current_saw_italic = false;
    let mut current_saw_vert_align = false;
    let mut fonts = Vec::new();
    let mut exact_font_sizes = Vec::new();

    // Fills & borders state.
    let mut in_fills = false;
    let mut current_fill: Option<Fill> = None;
    let mut fills = Vec::new();
    let mut in_borders = false;
    let mut current_border: Option<Border> = None;
    let mut border_edge: Option<BorderEdge> = None;
    let mut borders = Vec::new();

    // cellStyleXfs / cellXfs / cellStyles state (matching both provenance passes
    // and cell style/overlay extraction).
    let mut in_cell_style_xfs = false;
    let mut cell_style_xfs_depth = None;
    let mut saw_cell_style_xfs = false;
    let mut current_style_xf_depth = None;
    let mut cell_style_xf_font_ids: Vec<Option<usize>> = Vec::new();
    let mut cell_style_xf_count = 0_usize;

    let mut in_cell_xfs = false;
    let mut cell_xfs_depth = None;
    let mut saw_cell_xfs = false;
    let mut current_cell_xf_depth = None;
    let mut cell_xf_count = 0_usize;
    let mut first_cell_xf_font_id = None;
    let mut first_cell_xf_style_id = None;
    let mut saw_first_cell_xf = false;
    let mut cell_xf_font_candidates: Vec<Option<XlsxCellXfFontCandidate>> = Vec::new();
    let mut raw_cell_xfs: Vec<RawCellXf> = Vec::new();
    let mut current_cell_xf: Option<RawCellXf> = None;

    let mut in_cell_styles = false;
    let mut cell_styles_depth = None;
    let mut saw_cell_styles = false;
    let mut cell_style_count = 0_usize;
    let mut normal_xf_id = None;
    let mut saw_normal_style = false;
    let mut normal_is_ambiguous = false;

    let mut normal_provenance_ok = true;
    let mut cell_xf_provenance_ok = true;

    // Differential styles (`dxfs`) state.
    const MAX_DXFS: usize = 4_096;
    let mut in_dxfs = false;
    let mut dxf_current: Option<CellStyle> = None;
    let mut dxf_font: Option<Font> = None;
    let mut dxf_fill: Option<Fill> = None;
    let mut dxf_unresolved_fill_backgrounds = 0_u32;
    let mut dxf_border: Option<Border> = None;
    let mut dxf_border_edge: Option<BorderEdge> = None;
    let mut dxf_losses = Vec::<StyleLoss>::new();
    let mut differential_styles = Vec::<DifferentialStyle>::new();
    let mut dxf_current_numfmt_id: Option<u16> = None;
    let mut dxf_deferred_numfmt_ids: Vec<(usize, u16)> = Vec::new();
    let can_skip_extra_sections = xml.match_indices("fonts").count() <= 2
        && xml.match_indices("cellStyleXfs").count() <= 2
        && xml.match_indices("cellXfs").count() <= 2
        && xml.match_indices("cellStyles").count() <= 2;

    // Table styles (`tableStyles`) raw capture, resolved against `differential_styles`
    // after the loop so section order never matters.
    const MAX_TABLE_STYLES: usize = 4_096;
    const MAX_ELEMENTS_PER_TABLE_STYLE: usize = 64;
    const MAX_TABLE_STRIPE_SIZE: u32 = 1_048_576;
    #[derive(Clone, Copy)]
    struct RawTableRegion {
        region: TableStyleRegion,
        stripe_size: u32,
        dxf_id: usize,
    }
    struct RawTableStyle {
        elements: Vec<RawTableRegion>,
        losses: Vec<StyleLoss>,
    }
    let mut in_table_styles = false;
    let mut current_table_style_name: Option<String> = None;
    let mut current_table_elements = 0_usize;
    let mut raw_table_styles: HashMap<String, RawTableStyle> = HashMap::new();

    let retain_font = |fonts: &mut Vec<Font>,
                       exact_sizes: &mut Vec<Option<u16>>,
                       font: Font,
                       exact_size: Option<u16>,
                       losses: &mut Vec<StyleLoss>| {
        let previous_len = fonts.len();
        retain_xlsx_style_record(fonts, font, losses);
        if fonts.len() > previous_len {
            exact_sizes.push(exact_size);
        }
    };

    loop {
        match reader.read_event() {
            Ok(event @ (Event::Start(_) | Event::Empty(_))) => {
                let (e, is_empty) = match event {
                    Event::Start(e) => (e, false),
                    Event::Empty(e) => (e, true),
                    _ => continue,
                };
                let qualified_name = e.name();
                let name = local(qualified_name.as_ref());
                let element_depth = depth;
                if element_depth == 0 {
                    if saw_root || name != b"styleSheet" {
                        font_table_complete = false;
                    }
                    saw_root = true;
                    root_open = !is_empty;
                }

                let in_any_section = in_fonts
                    || in_fills
                    || in_borders
                    || in_cell_style_xfs
                    || in_cell_xfs
                    || in_cell_styles
                    || in_dxfs
                    || in_table_styles;
                if in_any_section {
                    match name {
                        b"fonts" => {
                            font_table_complete = false;
                            saw_fonts = true;
                        }
                        b"cellStyleXfs" | b"cellXfs" => {
                            normal_provenance_ok = false;
                            cell_xf_provenance_ok = false;
                        }
                        b"cellStyles" => {
                            normal_provenance_ok = false;
                        }
                        _ => {}
                    }
                }

                if in_fonts {
                    match name {
                        b"fonts" => {
                            font_table_complete = false;
                            saw_fonts = true;
                        }
                        b"font" => {
                            let is_direct_record =
                                fonts_depth.is_some_and(|table| element_depth == table + 1);
                            if !is_direct_record {
                                font_table_complete = false;
                            } else {
                                if current_font.is_some() {
                                    font_table_complete = false;
                                    retain_font(
                                        &mut fonts,
                                        &mut exact_font_sizes,
                                        current_font.take().unwrap_or_default(),
                                        current_exact_size.value().filter(|_| current_saw_name),
                                        &mut styles.losses,
                                    );
                                }
                                font_records_seen = font_records_seen.saturating_add(1);
                                if font_records_seen > MAX_XLSX_STYLE_RECORDS {
                                    font_table_complete = false;
                                    add_differential_loss(
                                        &mut styles.losses,
                                        StyleLossKind::LimitExceeded,
                                        1,
                                    );
                                    current_font = None;
                                    current_font_depth = None;
                                } else {
                                    current_font = Some(Font::default());
                                    current_font_depth = Some(element_depth);
                                    current_exact_size = ExactFontSize::Absent;
                                    current_saw_name = false;
                                    current_saw_bold = false;
                                    current_saw_italic = false;
                                    current_saw_vert_align = false;
                                    if is_empty {
                                        retain_font(
                                            &mut fonts,
                                            &mut exact_font_sizes,
                                            current_font.take().unwrap_or_default(),
                                            current_exact_size.value().filter(|_| current_saw_name),
                                            &mut styles.losses,
                                        );
                                        current_font_depth = None;
                                    }
                                }
                            }
                        }
                        b"name" if current_font.is_some() => {
                            if current_font_depth.is_none_or(|font| element_depth != font + 1)
                                || current_saw_name
                            {
                                current_exact_size = current_exact_size.invalidate();
                            }
                            current_saw_name = true;
                            let source = match unique_attr(&e, b"val") {
                                Ok(Some(value)) if !value.is_empty() => Some(value),
                                Ok(None) => {
                                    current_exact_size = current_exact_size.invalidate();
                                    None
                                }
                                Ok(Some(value)) => {
                                    current_exact_size = current_exact_size.invalidate();
                                    Some(value)
                                }
                                Err(()) => {
                                    current_exact_size = current_exact_size.invalidate();
                                    attr(&e, b"val")
                                }
                            };
                            if let Some(font) = current_font.as_mut() {
                                if source.as_ref().is_some_and(|name| {
                                    name.len() > crate::limits::MAX_FONT_NAME_BYTES
                                }) {
                                    current_exact_size = current_exact_size.invalidate();
                                    add_differential_loss(
                                        &mut styles.losses,
                                        StyleLossKind::LimitExceeded,
                                        1,
                                    );
                                } else {
                                    font.name = source;
                                }
                            }
                        }
                        b"sz" if current_font.is_some() => {
                            if current_font_depth.is_none_or(|font| element_depth != font + 1) {
                                current_exact_size = current_exact_size.invalidate();
                            }
                            let source = match unique_attr(&e, b"val") {
                                Ok(value) => value,
                                Err(()) => {
                                    current_exact_size = current_exact_size.invalidate();
                                    attr(&e, b"val")
                                }
                            };
                            if !matches!(current_exact_size, ExactFontSize::Invalid) {
                                current_exact_size = current_exact_size.observe(
                                    source.as_deref().and_then(exact_integral_xlsx_font_size),
                                );
                            }
                            if let Some(font) = current_font.as_mut() {
                                font.size_pt = source
                                    .and_then(|value| value.parse::<f32>().ok())
                                    .map(|value| {
                                        value.round().clamp(1.0, f32::from(u16::MAX)) as u16
                                    });
                            }
                        }
                        b"color" if current_font.is_some() => {
                            if let Some(font) = current_font.as_mut() {
                                font.color = color_attr(&e, theme, &styles.indexed_colors);
                            }
                        }
                        b"b" if current_font.is_some() => {
                            if current_font_depth.is_none_or(|font| element_depth != font + 1)
                                || current_saw_bold
                            {
                                current_exact_size = current_exact_size.invalidate();
                            }
                            current_saw_bold = true;
                            let enabled = match unique_attr(&e, b"val") {
                                Ok(None) => true,
                                Ok(Some(value)) => matches!(value.as_str(), "1" | "true" | "on"),
                                Err(()) => false,
                            };
                            if !enabled {
                                current_exact_size = current_exact_size.invalidate();
                            }
                            if let Some(font) = current_font.as_mut() {
                                font.bold = true;
                            }
                        }
                        b"i" if current_font.is_some() => {
                            if current_font_depth.is_none_or(|font| element_depth != font + 1)
                                || current_saw_italic
                            {
                                current_exact_size = current_exact_size.invalidate();
                            }
                            current_saw_italic = true;
                            let enabled = match unique_attr(&e, b"val") {
                                Ok(None) => true,
                                Ok(Some(value)) => matches!(value.as_str(), "1" | "true" | "on"),
                                Err(()) => false,
                            };
                            if !enabled {
                                current_exact_size = current_exact_size.invalidate();
                            }
                            if let Some(font) = current_font.as_mut() {
                                font.italic = true;
                            }
                        }
                        b"u" if current_font.is_some() => {
                            if let Some(font) = current_font.as_mut() {
                                font.underline = true;
                            }
                        }
                        b"strike" if current_font.is_some() => {
                            if let Some(font) = current_font.as_mut() {
                                font.strikethrough = true;
                            }
                        }
                        b"vertAlign" if current_font.is_some() => {
                            if current_font_depth.is_none_or(|font| element_depth != font + 1)
                                || current_saw_vert_align
                            {
                                current_exact_size = current_exact_size.invalidate();
                            }
                            current_saw_vert_align = true;
                            let source = match unique_attr(&e, b"val") {
                                Ok(value) => value,
                                Err(()) => {
                                    current_exact_size = current_exact_size.invalidate();
                                    attr(&e, b"val")
                                }
                            };
                            if let Some(font) = current_font.as_mut() {
                                font.script = match source.as_deref() {
                                    Some("superscript") => FormatScript::Superscript,
                                    Some("subscript") => FormatScript::Subscript,
                                    Some("baseline") => FormatScript::None,
                                    _ => {
                                        current_exact_size = current_exact_size.invalidate();
                                        FormatScript::None
                                    }
                                };
                            }
                        }
                        _ => {}
                    }
                } else if in_fills {
                    match name {
                        b"fill" => {
                            if let Some(previous) = current_fill.take() {
                                retain_xlsx_style_record(&mut fills, previous, &mut styles.losses);
                            }
                            if fills.len() >= MAX_XLSX_STYLE_RECORDS {
                                add_differential_loss(
                                    &mut styles.losses,
                                    StyleLossKind::LimitExceeded,
                                    1,
                                );
                                current_fill = None;
                            } else {
                                current_fill = Some(Fill::default());
                                if is_empty {
                                    retain_xlsx_style_record(
                                        &mut fills,
                                        current_fill.take().unwrap_or_default(),
                                        &mut styles.losses,
                                    );
                                }
                            }
                        }
                        b"patternFill" if current_fill.is_some() => {
                            if let Some(fill) = current_fill.as_mut() {
                                fill.pattern = format_pattern(attr(&e, b"patternType").as_deref());
                            }
                        }
                        b"fgColor" if current_fill.is_some() => {
                            if let Some(fill) = current_fill.as_mut() {
                                fill.foreground = color_attr(&e, theme, &styles.indexed_colors);
                            }
                        }
                        b"bgColor" if current_fill.is_some() => {
                            if let Some(fill) = current_fill.as_mut() {
                                fill.background = color_attr(&e, theme, &styles.indexed_colors);
                            }
                        }
                        _ => {}
                    }
                } else if in_borders {
                    match name {
                        b"border" => {
                            if let Some(previous) = current_border.take() {
                                retain_xlsx_style_record(
                                    &mut borders,
                                    previous,
                                    &mut styles.losses,
                                );
                            }
                            if borders.len() >= MAX_XLSX_STYLE_RECORDS {
                                add_differential_loss(
                                    &mut styles.losses,
                                    StyleLossKind::LimitExceeded,
                                    1,
                                );
                                current_border = None;
                            } else {
                                current_border = Some(Border::default());
                                if is_empty {
                                    retain_xlsx_style_record(
                                        &mut borders,
                                        current_border.take().unwrap_or_default(),
                                        &mut styles.losses,
                                    );
                                }
                            }
                        }
                        b"left" | b"right" | b"top" | b"bottom" if current_border.is_some() => {
                            let selected = match name {
                                b"left" => BorderEdge::Left,
                                b"right" => BorderEdge::Right,
                                b"top" => BorderEdge::Top,
                                _ => BorderEdge::Bottom,
                            };
                            if let Some(border) = current_border.as_mut() {
                                set_border_edge(
                                    border,
                                    selected,
                                    border_style(attr(&e, b"style").as_deref()),
                                );
                            }
                            border_edge = (!is_empty).then_some(selected);
                        }
                        b"color" if current_border.is_some() && border_edge.is_some() => {
                            if let (Some(border), Some(edge), Some(color)) = (
                                current_border.as_mut(),
                                border_edge,
                                color_attr(&e, theme, &styles.indexed_colors),
                            ) {
                                set_border_color(border, edge, color);
                            }
                        }
                        _ => {}
                    }
                } else if in_cell_style_xfs {
                    match name {
                        b"xf" => {
                            if cell_style_xfs_depth.is_none_or(|table| element_depth != table + 1) {
                                normal_provenance_ok = false;
                                cell_xf_provenance_ok = false;
                            } else {
                                if normal_provenance_ok {
                                    if cell_style_xf_font_ids.len() >= MAX_XLSX_STYLE_RECORDS {
                                        normal_provenance_ok = false;
                                    } else {
                                        match unique_parsed_attr_cow::<usize>(&e, b"fontId") {
                                            Ok(fid) => cell_style_xf_font_ids.push(fid),
                                            Err(()) => normal_provenance_ok = false,
                                        }
                                    }
                                }
                                if cell_xf_provenance_ok {
                                    if current_style_xf_depth.is_some()
                                        || cell_style_xf_count >= MAX_XLSX_STYLE_RECORDS
                                    {
                                        cell_xf_provenance_ok = false;
                                    } else {
                                        cell_style_xf_count += 1;
                                        if !is_empty {
                                            current_style_xf_depth = Some(element_depth);
                                        }
                                    }
                                }
                            }
                        }
                        b"cellStyleXfs" | b"cellXfs" | b"cellStyles" => {
                            normal_provenance_ok = false;
                            cell_xf_provenance_ok = false;
                        }
                        _ => {}
                    }
                } else if in_cell_xfs {
                    match name {
                        b"xf" => {
                            let parsed_xf = parse_cell_xf_attrs(&e);
                            // 1. xf_numfmt table (matching pass 2)
                            if styles.xf_numfmt.len() >= MAX_XLSX_STYLE_RECORDS {
                                add_differential_loss(
                                    &mut styles.losses,
                                    StyleLossKind::LimitExceeded,
                                    1,
                                );
                            } else {
                                styles.xf_numfmt.push(parsed_xf.raw.num_fmt_id);
                            }

                            // 2. Normal-font provenance (matching `verified_xlsx_normal_font_size`)
                            if cell_xfs_depth.is_none_or(|table| element_depth != table + 1) {
                                normal_provenance_ok = false;
                                cell_xf_provenance_ok = false;
                            } else {
                                if normal_provenance_ok {
                                    if cell_xf_count >= MAX_XLSX_STYLE_RECORDS {
                                        normal_provenance_ok = false;
                                    } else {
                                        cell_xf_count += 1;
                                        if !saw_first_cell_xf {
                                            saw_first_cell_xf = true;
                                            match (
                                                parsed_xf.normal_font_id,
                                                parsed_xf.normal_style_id,
                                            ) {
                                                (Ok(fid), Ok(sid)) => {
                                                    first_cell_xf_font_id = fid;
                                                    first_cell_xf_style_id = sid;
                                                }
                                                _ => normal_provenance_ok = false,
                                            }
                                        }
                                    }
                                }
                                if cell_xf_provenance_ok {
                                    if current_cell_xf_depth.is_some()
                                        || cell_xf_font_candidates.len() >= MAX_XLSX_STYLE_RECORDS
                                    {
                                        cell_xf_provenance_ok = false;
                                    } else {
                                        cell_xf_font_candidates.push(parsed_xf.font_candidate);
                                        if !is_empty {
                                            current_cell_xf_depth = Some(element_depth);
                                        }
                                    }
                                }
                            }

                            // 3. Cell style / overlay retention (deferred until after loop)
                            if raw_cell_xfs.len() >= MAX_XLSX_STYLE_RECORDS {
                                add_differential_loss(
                                    &mut styles.losses,
                                    StyleLossKind::LimitExceeded,
                                    1,
                                );
                                current_cell_xf = None;
                            } else if is_empty {
                                raw_cell_xfs.push(parsed_xf.raw);
                            } else {
                                current_cell_xf = Some(parsed_xf.raw);
                            }
                        }
                        b"alignment" if current_cell_xf.is_some() => {
                            if let Some(xf) = current_cell_xf.as_mut() {
                                xf.alignment = Some(parse_alignment(&e));
                            }
                        }
                        b"protection" if current_cell_xf.is_some() => {
                            if let Some(xf) = current_cell_xf.as_mut() {
                                xf.protection = Some(CellProtection {
                                    locked: attr(&e, b"locked")
                                        .as_deref()
                                        .and_then(parse_bool_attr),
                                    hidden: attr(&e, b"hidden").as_deref().is_some_and(attr_true),
                                });
                            }
                        }
                        b"cellStyleXfs" | b"cellXfs" | b"cellStyles" => {
                            normal_provenance_ok = false;
                            cell_xf_provenance_ok = false;
                        }
                        _ => {}
                    }
                } else if in_cell_styles {
                    match name {
                        b"cellStyle" => {
                            if cell_styles_depth.is_none_or(|table| element_depth != table + 1)
                                || cell_style_count >= MAX_XLSX_STYLE_RECORDS
                            {
                                normal_provenance_ok = false;
                            } else if normal_provenance_ok {
                                cell_style_count += 1;
                                match parse_cell_style_normal_attrs(&e) {
                                    Ok(CellStyleNormalAttrs {
                                        builtin_id,
                                        named_normal,
                                        xf_id: xf_id_res,
                                    }) => {
                                        if named_normal && builtin_id.is_some_and(|id| id != 0) {
                                            normal_is_ambiguous = true;
                                        }
                                        let is_normal = builtin_id == Some(0)
                                            || (builtin_id.is_none() && named_normal);
                                        if is_normal {
                                            match xf_id_res {
                                                Ok(candidate) => {
                                                    if candidate.is_none() || saw_normal_style {
                                                        normal_is_ambiguous = true;
                                                    } else {
                                                        normal_xf_id = candidate;
                                                    }
                                                    saw_normal_style = true;
                                                }
                                                Err(()) => normal_provenance_ok = false,
                                            }
                                        }
                                    }
                                    Err(()) => normal_provenance_ok = false,
                                }
                            }
                        }
                        b"cellStyleXfs" | b"cellXfs" | b"cellStyles" => {
                            normal_provenance_ok = false;
                        }
                        _ => {}
                    }
                } else if in_dxfs {
                    match name {
                        b"dxf" => {
                            add_differential_loss(
                                &mut dxf_losses,
                                StyleLossKind::UnresolvedColor,
                                std::mem::take(&mut dxf_unresolved_fill_backgrounds),
                            );
                            if dxf_current.is_some() && differential_styles.len() < MAX_DXFS {
                                let dxf_idx = differential_styles.len();
                                if let Some(nf_id) = dxf_current_numfmt_id.take() {
                                    dxf_deferred_numfmt_ids.push((dxf_idx, nf_id));
                                }
                                differential_styles.push(DifferentialStyle {
                                    style: dxf_current.take().unwrap_or_default(),
                                    losses: std::mem::take(&mut dxf_losses),
                                });
                            }
                            dxf_current = Some(CellStyle::default());
                            dxf_current_numfmt_id = None;
                            dxf_losses.clear();
                            dxf_font = None;
                            dxf_fill = None;
                            dxf_border = None;
                            dxf_border_edge = None;
                            if is_empty {
                                let style = dxf_current.take().unwrap_or_default();
                                if differential_styles.len() < MAX_DXFS {
                                    differential_styles.push(DifferentialStyle {
                                        style,
                                        losses: std::mem::take(&mut dxf_losses),
                                    });
                                }
                            }
                        }
                        b"font" if dxf_current.is_some() => {
                            dxf_font = (!is_empty).then(Font::default);
                        }
                        b"fill" if dxf_current.is_some() => {
                            add_differential_loss(
                                &mut dxf_losses,
                                StyleLossKind::UnresolvedColor,
                                std::mem::take(&mut dxf_unresolved_fill_backgrounds),
                            );
                            dxf_fill = (!is_empty).then(Fill::default);
                        }
                        b"border" if dxf_current.is_some() => {
                            dxf_border = (!is_empty).then(Border::default);
                        }
                        b"name" if dxf_font.is_some() => {
                            if let Some(font) = dxf_font.as_mut() {
                                match attr(&e, b"val") {
                                    Some(value)
                                        if value.len() > crate::limits::MAX_FONT_NAME_BYTES =>
                                    {
                                        add_differential_loss(
                                            &mut dxf_losses,
                                            StyleLossKind::LimitExceeded,
                                            1,
                                        );
                                    }
                                    value => font.name = value,
                                }
                            }
                        }
                        b"sz" if dxf_font.is_some() => {
                            if let Some(font) = dxf_font.as_mut() {
                                font.size_pt = attr(&e, b"val")
                                    .and_then(|value| value.parse::<f32>().ok())
                                    .map(|value| {
                                        value.round().clamp(1.0, f32::from(u16::MAX)) as u16
                                    });
                            }
                        }
                        b"color" if dxf_font.is_some() => {
                            let color = color_attr(&e, theme, &styles.indexed_colors);
                            if color.is_none() {
                                add_differential_loss(
                                    &mut dxf_losses,
                                    StyleLossKind::UnresolvedColor,
                                    1,
                                );
                            }
                            if let Some(font) = dxf_font.as_mut() {
                                font.color = color;
                            }
                        }
                        b"b" if dxf_font.is_some() => {
                            let enabled = attr(&e, b"val").as_deref().is_none_or(attr_true);
                            if !enabled {
                                add_differential_loss(
                                    &mut dxf_losses,
                                    StyleLossKind::UnsupportedProperty,
                                    1,
                                );
                            }
                            if let Some(font) = dxf_font.as_mut() {
                                font.bold = enabled;
                            }
                        }
                        b"i" if dxf_font.is_some() => {
                            let enabled = attr(&e, b"val").as_deref().is_none_or(attr_true);
                            if !enabled {
                                add_differential_loss(
                                    &mut dxf_losses,
                                    StyleLossKind::UnsupportedProperty,
                                    1,
                                );
                            }
                            if let Some(font) = dxf_font.as_mut() {
                                font.italic = enabled;
                            }
                        }
                        b"u" if dxf_font.is_some() => {
                            let enabled = attr(&e, b"val").as_deref().is_none_or(attr_true);
                            if !enabled {
                                add_differential_loss(
                                    &mut dxf_losses,
                                    StyleLossKind::UnsupportedProperty,
                                    1,
                                );
                            }
                            if let Some(font) = dxf_font.as_mut() {
                                font.underline = enabled;
                            }
                        }
                        b"strike" if dxf_font.is_some() => {
                            let enabled = attr(&e, b"val").as_deref().is_none_or(attr_true);
                            if !enabled {
                                add_differential_loss(
                                    &mut dxf_losses,
                                    StyleLossKind::UnsupportedProperty,
                                    1,
                                );
                            }
                            if let Some(font) = dxf_font.as_mut() {
                                font.strikethrough = enabled;
                            }
                        }
                        b"vertAlign" if dxf_font.is_some() => {
                            if let Some(font) = dxf_font.as_mut() {
                                font.script = match attr(&e, b"val").as_deref() {
                                    Some("superscript") => FormatScript::Superscript,
                                    Some("subscript") => FormatScript::Subscript,
                                    _ => FormatScript::None,
                                };
                            }
                        }
                        b"patternFill" if dxf_fill.is_some() => {
                            let source_pattern = attr(&e, b"patternType");
                            let pattern = format_pattern(source_pattern.as_deref());
                            if pattern == FormatPattern::None
                                && source_pattern
                                    .as_deref()
                                    .is_some_and(|value| value != "none")
                            {
                                add_differential_loss(
                                    &mut dxf_losses,
                                    StyleLossKind::UnsupportedProperty,
                                    1,
                                );
                            }
                            if let Some(fill) = dxf_fill.as_mut() {
                                fill.pattern = pattern;
                            }
                        }
                        b"fgColor" if dxf_fill.is_some() => {
                            let color = color_attr(&e, theme, &styles.indexed_colors);
                            if color.is_none() {
                                add_differential_loss(
                                    &mut dxf_losses,
                                    StyleLossKind::UnresolvedColor,
                                    1,
                                );
                            }
                            if let Some(fill) = dxf_fill.as_mut() {
                                fill.foreground = color;
                            }
                        }
                        b"bgColor" if dxf_fill.is_some() => {
                            let color = color_attr(&e, theme, &styles.indexed_colors);
                            if color.is_none() {
                                dxf_unresolved_fill_backgrounds =
                                    dxf_unresolved_fill_backgrounds.saturating_add(1);
                            }
                            if let Some(fill) = dxf_fill.as_mut() {
                                fill.background = color;
                            }
                        }
                        b"left" | b"right" | b"top" | b"bottom" if dxf_border.is_some() => {
                            let edge = match name {
                                b"left" => BorderEdge::Left,
                                b"right" => BorderEdge::Right,
                                b"top" => BorderEdge::Top,
                                _ => BorderEdge::Bottom,
                            };
                            let source_style = attr(&e, b"style");
                            let parsed_style = border_style(source_style.as_deref());
                            if parsed_style == BorderStyle::None
                                && source_style.as_deref().is_some_and(|value| value != "none")
                            {
                                add_differential_loss(
                                    &mut dxf_losses,
                                    StyleLossKind::UnsupportedProperty,
                                    1,
                                );
                            }
                            if let Some(border) = dxf_border.as_mut() {
                                set_border_edge(border, edge, parsed_style);
                            }
                            dxf_border_edge = (!is_empty).then_some(edge);
                        }
                        b"color" if dxf_border.is_some() && dxf_border_edge.is_some() => {
                            if let (Some(border), Some(edge), Some(color)) = (
                                dxf_border.as_mut(),
                                dxf_border_edge,
                                color_attr(&e, theme, &styles.indexed_colors),
                            ) {
                                set_border_color(border, edge, color);
                            } else {
                                add_differential_loss(
                                    &mut dxf_losses,
                                    StyleLossKind::UnresolvedColor,
                                    1,
                                );
                            }
                        }
                        b"gradientFill" if dxf_fill.is_some() => {
                            add_differential_loss(
                                &mut dxf_losses,
                                StyleLossKind::UnsupportedProperty,
                                1,
                            );
                        }
                        b"diagonal" | b"vertical" | b"horizontal" | b"start" | b"end"
                            if dxf_border.is_some() =>
                        {
                            add_differential_loss(
                                &mut dxf_losses,
                                StyleLossKind::UnsupportedProperty,
                                1,
                            );
                        }
                        b"numFmt" if dxf_current.is_some() => {
                            if let Some(style) = dxf_current.as_mut() {
                                dxf_current_numfmt_id = None;
                                let code = match attr(&e, b"formatCode") {
                                    Some(code) if code.len() > MAX_XLSX_FORMAT_CODE_BYTES => {
                                        add_differential_loss(
                                            &mut dxf_losses,
                                            StyleLossKind::LimitExceeded,
                                            1,
                                        );
                                        None
                                    }
                                    Some(code) => Some(code),
                                    None => {
                                        // Always defer `numFmtId` resolution until after the
                                        // stylesheet pass so `<numFmts>` appearing after
                                        // `<dxfs>` can still override built-in format IDs.
                                        dxf_current_numfmt_id = attr(&e, b"numFmtId")
                                            .and_then(|value| value.parse::<u16>().ok());
                                        None
                                    }
                                };
                                style.num_fmt = code;
                            }
                        }
                        b"alignment" if dxf_current.is_some() => {
                            if let Some(style) = dxf_current.as_mut() {
                                style.align = Some(parse_alignment(&e));
                            }
                            if differential_alignment_is_lossy(&e) {
                                add_differential_loss(
                                    &mut dxf_losses,
                                    StyleLossKind::UnsupportedProperty,
                                    1,
                                );
                            }
                        }
                        b"protection" if dxf_current.is_some() => {
                            if let Some(style) = dxf_current.as_mut() {
                                style.protection = Some(CellProtection {
                                    locked: attr(&e, b"locked")
                                        .as_deref()
                                        .and_then(parse_bool_attr),
                                    hidden: attr(&e, b"hidden").as_deref().is_some_and(attr_true),
                                });
                            }
                        }
                        _ if dxf_font.is_some() || dxf_fill.is_some() || dxf_border.is_some() => {
                            add_differential_loss(
                                &mut dxf_losses,
                                StyleLossKind::UnsupportedProperty,
                                1,
                            );
                        }
                        b"extLst" if dxf_current.is_some() => {
                            add_differential_loss(
                                &mut dxf_losses,
                                StyleLossKind::UnsupportedProperty,
                                1,
                            );
                        }
                        _ => {}
                    }
                } else if in_table_styles {
                    match name {
                        b"tableStyle" => {
                            current_table_elements = 0;
                            current_table_style_name = attr(&e, b"name").filter(|n| !n.is_empty());
                            if let Some(tname) = current_table_style_name.clone() {
                                if !raw_table_styles.contains_key(&tname)
                                    && raw_table_styles.len() >= MAX_TABLE_STYLES
                                {
                                    current_table_style_name = None;
                                } else {
                                    let duplicate = raw_table_styles.contains_key(&tname);
                                    let entry =
                                        raw_table_styles.entry(tname).or_insert_with(|| {
                                            RawTableStyle {
                                                elements: Vec::new(),
                                                losses: Vec::new(),
                                            }
                                        });
                                    if duplicate {
                                        add_differential_loss(
                                            &mut entry.losses,
                                            StyleLossKind::UnsupportedProperty,
                                            1,
                                        );
                                    }
                                }
                            }
                            if is_empty {
                                current_table_style_name = None;
                            }
                        }
                        b"tableStyleElement" if current_table_style_name.is_some() => {
                            current_table_elements = current_table_elements.saturating_add(1);
                            if let Some(raw_ts) = current_table_style_name
                                .as_ref()
                                .and_then(|n| raw_table_styles.get_mut(n))
                            {
                                if current_table_elements > MAX_ELEMENTS_PER_TABLE_STYLE
                                    || raw_ts.elements.len() >= MAX_ELEMENTS_PER_TABLE_STYLE
                                {
                                    add_differential_loss(
                                        &mut raw_ts.losses,
                                        StyleLossKind::LimitExceeded,
                                        1,
                                    );
                                } else if let Some(region) =
                                    attr(&e, b"type").as_deref().and_then(table_style_region)
                                {
                                    let stripe_size = if table_style_region_is_stripe(region) {
                                        match attr(&e, b"size") {
                                            None => 1,
                                            Some(value) => match value.parse::<u32>() {
                                                Ok(size @ 1..=MAX_TABLE_STRIPE_SIZE) => size,
                                                Ok(_) => {
                                                    add_differential_loss(
                                                        &mut raw_ts.losses,
                                                        StyleLossKind::LimitExceeded,
                                                        1,
                                                    );
                                                    1
                                                }
                                                Err(_) => {
                                                    add_differential_loss(
                                                        &mut raw_ts.losses,
                                                        StyleLossKind::UnsupportedProperty,
                                                        1,
                                                    );
                                                    1
                                                }
                                            },
                                        }
                                    } else {
                                        if attr(&e, b"size").is_some() {
                                            add_differential_loss(
                                                &mut raw_ts.losses,
                                                StyleLossKind::UnsupportedProperty,
                                                1,
                                            );
                                        }
                                        1
                                    };
                                    match attr(&e, b"dxfId")
                                        .and_then(|value| value.parse::<usize>().ok())
                                    {
                                        Some(dxf_id) => raw_ts.elements.push(RawTableRegion {
                                            region,
                                            stripe_size,
                                            dxf_id,
                                        }),
                                        None => add_differential_loss(
                                            &mut raw_ts.losses,
                                            StyleLossKind::MissingReference,
                                            1,
                                        ),
                                    }
                                } else {
                                    add_differential_loss(
                                        &mut raw_ts.losses,
                                        StyleLossKind::UnsupportedProperty,
                                        1,
                                    );
                                }
                            }
                        }
                        _ => {}
                    }
                } else {
                    match name {
                        b"numFmt" => retain_custom_number_format(&mut styles, &e),
                        b"fonts" => {
                            let is_direct_table = element_depth == 1 && root_open;
                            if !is_direct_table || saw_fonts || in_fonts || current_font.is_some() {
                                font_table_complete = false;
                            }
                            saw_fonts = true;
                            in_fonts = is_direct_table && !is_empty;
                            fonts_depth = in_fonts.then_some(element_depth);
                        }
                        b"fills" => in_fills = !is_empty,
                        b"borders" => in_borders = !is_empty,
                        b"cellStyleXfs" => {
                            if element_depth != 1 || saw_cell_style_xfs {
                                normal_provenance_ok = false;
                                cell_xf_provenance_ok = false;
                            }
                            saw_cell_style_xfs = true;
                            in_cell_style_xfs = !is_empty;
                            cell_style_xfs_depth = in_cell_style_xfs.then_some(element_depth);
                        }
                        b"cellXfs" => {
                            if element_depth != 1 || saw_cell_xfs {
                                normal_provenance_ok = false;
                                cell_xf_provenance_ok = false;
                            }
                            saw_cell_xfs = true;
                            in_cell_xfs = !is_empty;
                            cell_xfs_depth = in_cell_xfs.then_some(element_depth);
                        }
                        b"cellStyles" => {
                            if element_depth != 1 || saw_cell_styles {
                                normal_provenance_ok = false;
                            }
                            saw_cell_styles = true;
                            in_cell_styles = !is_empty;
                            cell_styles_depth = in_cell_styles.then_some(element_depth);
                        }
                        b"dxfs" => in_dxfs = !is_empty,
                        b"tableStyles" => in_table_styles = !is_empty,
                        b"colors" | b"extLst"
                            if can_skip_extra_sections && !is_empty && element_depth == 1 =>
                        {
                            if reader.read_to_end(qualified_name).is_err() {
                                font_table_complete = false;
                                exact_font_sizes.fill(None);
                                normal_provenance_ok = false;
                                cell_xf_provenance_ok = false;
                                break;
                            }
                            continue;
                        }
                        _ => {}
                    }
                }

                if !is_empty {
                    depth = depth.saturating_add(1);
                }
            }
            Ok(Event::End(e)) => {
                if depth == 0 {
                    font_table_complete = false;
                    normal_provenance_ok = false;
                    cell_xf_provenance_ok = false;
                    continue;
                }
                depth -= 1;
                let qualified_name = e.name();
                let name = local(qualified_name.as_ref());
                let element_depth = depth;
                if element_depth == 0 {
                    if name != b"styleSheet" || !root_open {
                        font_table_complete = false;
                    }
                    root_open = false;
                }

                if in_fonts {
                    match name {
                        b"font"
                            if current_font.is_some()
                                && current_font_depth == Some(element_depth) =>
                        {
                            retain_font(
                                &mut fonts,
                                &mut exact_font_sizes,
                                current_font.take().unwrap_or_default(),
                                current_exact_size.value().filter(|_| current_saw_name),
                                &mut styles.losses,
                            );
                            current_font_depth = None;
                        }
                        b"font" => {
                            font_table_complete = false;
                        }
                        b"fonts" => {
                            if fonts_depth != Some(element_depth) || current_font.is_some() {
                                font_table_complete = false;
                            }
                            in_fonts = false;
                            fonts_depth = None;
                        }
                        _ => {}
                    }
                } else if in_fills {
                    match name {
                        b"fill" if current_fill.is_some() => {
                            retain_xlsx_style_record(
                                &mut fills,
                                current_fill.take().unwrap_or_default(),
                                &mut styles.losses,
                            );
                        }
                        b"fills" => {
                            current_fill = None;
                            in_fills = false;
                        }
                        _ => {}
                    }
                } else if in_borders {
                    match name {
                        b"left" | b"right" | b"top" | b"bottom" => border_edge = None,
                        b"border" if current_border.is_some() => {
                            retain_xlsx_style_record(
                                &mut borders,
                                current_border.take().unwrap_or_default(),
                                &mut styles.losses,
                            );
                        }
                        b"borders" => {
                            current_border = None;
                            border_edge = None;
                            in_borders = false;
                        }
                        _ => {}
                    }
                } else if in_cell_style_xfs {
                    match name {
                        b"xf" => {
                            if current_style_xf_depth != Some(element_depth) {
                                cell_xf_provenance_ok = false;
                            }
                            current_style_xf_depth = None;
                        }
                        b"cellStyleXfs" => {
                            if cell_style_xfs_depth != Some(element_depth) {
                                normal_provenance_ok = false;
                                cell_xf_provenance_ok = false;
                            }
                            if current_style_xf_depth.is_some() {
                                cell_xf_provenance_ok = false;
                            }
                            in_cell_style_xfs = false;
                            cell_style_xfs_depth = None;
                        }
                        _ => {}
                    }
                } else if in_cell_xfs {
                    match name {
                        b"xf" => {
                            if current_cell_xf_depth != Some(element_depth) {
                                cell_xf_provenance_ok = false;
                            }
                            current_cell_xf_depth = None;
                            if let Some(xf) = current_cell_xf.take() {
                                raw_cell_xfs.push(xf);
                            }
                        }
                        b"cellXfs" => {
                            if cell_xfs_depth != Some(element_depth) {
                                normal_provenance_ok = false;
                                cell_xf_provenance_ok = false;
                            }
                            if current_cell_xf_depth.is_some() {
                                cell_xf_provenance_ok = false;
                            }
                            in_cell_xfs = false;
                            cell_xfs_depth = None;
                        }
                        _ => {}
                    }
                } else if in_cell_styles {
                    if name == b"cellStyles" {
                        if cell_styles_depth != Some(element_depth) {
                            normal_provenance_ok = false;
                        }
                        in_cell_styles = false;
                        cell_styles_depth = None;
                    }
                } else if in_dxfs {
                    match name {
                        b"font" if dxf_current.is_some() => {
                            let value = dxf_font.take().unwrap_or_default();
                            if value != Font::default() {
                                if let Some(style) = dxf_current.as_mut() {
                                    style.font = Some(value);
                                }
                            }
                        }
                        b"fill" if dxf_current.is_some() => {
                            let value = dxf_fill.take().unwrap_or_default();
                            let unresolved_backgrounds =
                                std::mem::take(&mut dxf_unresolved_fill_backgrounds);
                            if value.pattern != FormatPattern::Solid || value.foreground.is_none() {
                                add_differential_loss(
                                    &mut dxf_losses,
                                    StyleLossKind::UnresolvedColor,
                                    unresolved_backgrounds,
                                );
                            }
                            if value != Fill::default() {
                                if value.pattern == FormatPattern::Solid {
                                    if let Some(style) = dxf_current.as_mut() {
                                        style.fill = value.foreground.or(value.background);
                                    }
                                }
                                if let Some(style) = dxf_current.as_mut() {
                                    style.pattern_fill = Some(value);
                                }
                            }
                        }
                        b"left" | b"right" | b"top" | b"bottom" => dxf_border_edge = None,
                        b"border" if dxf_current.is_some() => {
                            let value = dxf_border.take().unwrap_or_default();
                            if value != Border::default() {
                                if let Some(style) = dxf_current.as_mut() {
                                    style.border = Some(value);
                                }
                            }
                        }
                        b"dxf" if dxf_current.is_some() => {
                            add_differential_loss(
                                &mut dxf_losses,
                                StyleLossKind::UnresolvedColor,
                                std::mem::take(&mut dxf_unresolved_fill_backgrounds),
                            );
                            if differential_styles.len() < MAX_DXFS {
                                let dxf_idx = differential_styles.len();
                                if let Some(nf_id) = dxf_current_numfmt_id.take() {
                                    dxf_deferred_numfmt_ids.push((dxf_idx, nf_id));
                                }
                                differential_styles.push(DifferentialStyle {
                                    style: dxf_current.take().unwrap_or_default(),
                                    losses: std::mem::take(&mut dxf_losses),
                                });
                            } else {
                                dxf_current = None;
                                dxf_current_numfmt_id = None;
                                dxf_losses.clear();
                            }
                            dxf_font = None;
                            dxf_fill = None;
                            dxf_border = None;
                            dxf_border_edge = None;
                        }
                        b"dxfs" => in_dxfs = false,
                        _ => {}
                    }
                } else if in_table_styles {
                    match name {
                        b"tableStyle" => {
                            current_table_style_name = None;
                            current_table_elements = 0;
                        }
                        b"tableStyles" => in_table_styles = false,
                        _ => {}
                    }
                }
            }
            Ok(Event::Eof) => {
                if depth != 0
                    || !saw_root
                    || root_open
                    || in_fonts
                    || fonts_depth.is_some()
                    || current_font.is_some()
                    || current_font_depth.is_some()
                {
                    font_table_complete = false;
                }
                if depth != 0
                    || in_cell_style_xfs
                    || in_cell_xfs
                    || in_cell_styles
                    || cell_style_xfs_depth.is_some()
                    || cell_xfs_depth.is_some()
                    || cell_styles_depth.is_some()
                {
                    normal_provenance_ok = false;
                }
                if depth != 0
                    || in_cell_style_xfs
                    || in_cell_xfs
                    || cell_style_xfs_depth.is_some()
                    || cell_xfs_depth.is_some()
                    || current_style_xf_depth.is_some()
                    || current_cell_xf_depth.is_some()
                {
                    cell_xf_provenance_ok = false;
                }
                break;
            }
            Err(_) => {
                font_table_complete = false;
                exact_font_sizes.fill(None);
                normal_provenance_ok = false;
                cell_xf_provenance_ok = false;
                break;
            }
            _ => {}
        }
    }

    // Resolve any `dxf` `<numFmt numFmtId/>` references seen before `<numFmts>`.
    for (dxf_idx, nf_id) in dxf_deferred_numfmt_ids {
        if let Some(dxf) = differential_styles.get_mut(dxf_idx) {
            if dxf.style.num_fmt.is_none() {
                dxf.style.num_fmt = styles
                    .custom
                    .get(&nf_id)
                    .cloned()
                    .or_else(|| built_in_num_fmt(nf_id).map(str::to_string));
            }
        }
    }

    // Build dense custom number-format lookup tables.
    if !styles.xf_numfmt.is_empty() {
        let mut id_to_slot: HashMap<u16, u32> =
            HashMap::with_capacity(styles.compiled_custom.len());
        let mut slots = Vec::with_capacity(styles.compiled_custom.len());
        for (id, compiled) in std::mem::take(&mut styles.compiled_custom) {
            if let Ok(slot) = u32::try_from(slots.len()) {
                id_to_slot.insert(id, slot);
                slots.push(compiled);
            }
        }
        styles.compiled_custom_slots = slots;
        styles.xf_compiled_custom = Vec::with_capacity(styles.xf_numfmt.len());
        styles.xf_kind = Vec::with_capacity(styles.xf_numfmt.len());
        for &numfmt_id in &styles.xf_numfmt {
            let slot = id_to_slot.get(&numfmt_id).copied();
            let kind = match slot {
                Some(slot) => styles.compiled_custom_slots[slot as usize].kind,
                None => format::classify(numfmt_id, None),
            };
            styles.xf_compiled_custom.push(slot);
            styles.xf_kind.push(kind);
        }
    }

    // Resolve verified Normal-style font size provenance.
    styles.xlsx_normal_font_size_pt =
        if font_table_complete && normal_provenance_ok && !normal_is_ambiguous {
            normal_xf_id.and_then(|normal_style_id| {
                if first_cell_xf_style_id != Some(normal_style_id) {
                    return None;
                }
                let first_font_id = first_cell_xf_font_id?;
                let normal_font_id = cell_style_xf_font_ids.get(normal_style_id)?.as_ref()?;
                let first_font = fonts.get(first_font_id)?;
                let normal_font = fonts.get(*normal_font_id)?;
                let first_points = exact_font_sizes.get(first_font_id).copied().flatten()?;
                let normal_points = exact_font_sizes.get(*normal_font_id).copied().flatten()?;
                (first_points == normal_points && first_font == normal_font).then_some(first_points)
            })
        } else {
            None
        };

    // Resolve verified per-cell-XF font size provenance.
    styles.xlsx_cell_xf_font_sizes_pt = if font_table_complete && cell_xf_provenance_ok {
        cell_xf_font_candidates
            .into_iter()
            .map(|candidate| {
                candidate.and_then(|candidate| {
                    exact_xlsx_cell_xf_font_size(candidate, &exact_font_sizes, cell_style_xf_count)
                })
            })
            .collect()
    } else {
        Vec::new()
    };

    // Resolve cell styles and sparse direct-format overlays under the style budget.
    let mut cell_styles = Vec::with_capacity(raw_cell_xfs.len());
    let mut cell_style_overlays = Vec::with_capacity(raw_cell_xfs.len());
    let mut style_budget = crate::limits::MAX_RETAINED_STYLE_BYTES;
    for raw_xf in raw_cell_xfs {
        if cell_styles.len() >= MAX_XLSX_STYLE_RECORDS || style_budget == 0 {
            add_differential_loss(&mut styles.losses, StyleLossKind::LimitExceeded, 1);
            continue;
        }
        let (style, overlay) = raw_xf.into_resolved(&fonts, &fills, &borders, &styles.custom);
        retain_cell_xf_style(
            &mut cell_styles,
            &mut cell_style_overlays,
            style,
            overlay,
            &mut style_budget,
            &mut styles.losses,
        );
    }
    styles.cell_styles = cell_styles;
    styles.cell_style_overlays = cell_style_overlays;

    // Resolve custom table styles against the parsed differential styles.
    let mut resolved_table_styles = HashMap::with_capacity(raw_table_styles.len());
    for (tname, raw_ts) in raw_table_styles {
        let mut parsed = ParsedTableStyle {
            definition: TableStyleDefinition::default(),
            losses: raw_ts.losses,
        };
        for element in raw_ts.elements {
            let Some(dxf) = differential_styles.get(element.dxf_id) else {
                add_differential_loss(&mut parsed.losses, StyleLossKind::MissingReference, 1);
                continue;
            };
            for loss in &dxf.losses {
                add_differential_loss(&mut parsed.losses, loss.kind, loss.occurrences);
            }
            if parsed
                .definition
                .insert(element.region, dxf.style.clone(), element.stripe_size)
                .is_some()
            {
                add_differential_loss(&mut parsed.losses, StyleLossKind::UnsupportedProperty, 1);
            }
        }
        resolved_table_styles.insert(tname, parsed);
    }
    styles.table_styles = resolved_table_styles;
    styles.differential_styles = differential_styles;
    styles
}

pub(super) fn add_differential_loss(
    losses: &mut Vec<StyleLoss>,
    kind: StyleLossKind,
    occurrences: u32,
) {
    if occurrences == 0 {
        return;
    }
    if let Some(loss) = losses.iter_mut().find(|loss| loss.kind == kind) {
        loss.occurrences = loss.occurrences.saturating_add(occurrences);
    } else {
        losses.push(StyleLoss { kind, occurrences });
    }
}

pub(super) fn retain_xlsx_style_record<T>(
    records: &mut Vec<T>,
    value: T,
    losses: &mut Vec<StyleLoss>,
) {
    if records.len() < MAX_XLSX_STYLE_RECORDS {
        records.push(value);
    } else {
        add_differential_loss(losses, StyleLossKind::LimitExceeded, 1);
    }
}

fn retain_cell_xf_style(
    styles: &mut Vec<CellStyle>,
    overlays: &mut Vec<CellStyleOverlay>,
    style: CellStyle,
    overlay: CellStyleOverlay,
    style_budget: &mut usize,
    losses: &mut Vec<StyleLoss>,
) {
    let cost = crate::limits::retained_style_cost(&style)
        .saturating_add(crate::limits::retained_style_cost(&overlay.style));
    if styles.len() < MAX_XLSX_STYLE_RECORDS && cost <= *style_budget {
        *style_budget -= cost;
        styles.push(style);
        overlays.push(overlay);
    } else {
        add_differential_loss(losses, StyleLossKind::LimitExceeded, 1);
    }
}

fn differential_alignment_is_lossy(e: &quick_xml::events::BytesStart<'_>) -> bool {
    let horizontal = attr(e, b"horizontal");
    let vertical = attr(e, b"vertical");
    let explicit_false = |name| {
        attr(e, name)
            .as_deref()
            .is_some_and(|value| !attr_true(value))
    };
    horizontal
        .as_deref()
        .is_some_and(|value| !matches!(value, "general" | "left" | "center" | "right"))
        || vertical
            .as_deref()
            .is_some_and(|value| !matches!(value, "top" | "center" | "bottom"))
        || attr(e, b"textRotation")
            .and_then(|value| value.parse::<i16>().ok())
            .is_some_and(|value| value > 180)
        || explicit_false(b"wrapText")
        || explicit_false(b"shrinkToFit")
        || attr(e, b"indent").as_deref() == Some("0")
        || [
            b"relativeIndent".as_slice(),
            b"justifyLastLine".as_slice(),
            b"readingOrder".as_slice(),
            b"mergeCell".as_slice(),
        ]
        .into_iter()
        .any(|name| attr(e, name).is_some())
}

fn table_style_region(value: &str) -> Option<TableStyleRegion> {
    match value {
        "wholeTable" => Some(TableStyleRegion::WholeTable),
        "firstColumnStripe" => Some(TableStyleRegion::FirstColumnStripe),
        "secondColumnStripe" => Some(TableStyleRegion::SecondColumnStripe),
        "firstRowStripe" => Some(TableStyleRegion::FirstRowStripe),
        "secondRowStripe" => Some(TableStyleRegion::SecondRowStripe),
        "firstColumn" => Some(TableStyleRegion::FirstColumn),
        "lastColumn" => Some(TableStyleRegion::LastColumn),
        "headerRow" => Some(TableStyleRegion::HeaderRow),
        "totalRow" => Some(TableStyleRegion::TotalRow),
        "firstHeaderCell" => Some(TableStyleRegion::FirstHeaderCell),
        "lastHeaderCell" => Some(TableStyleRegion::LastHeaderCell),
        "firstTotalCell" => Some(TableStyleRegion::FirstTotalCell),
        "lastTotalCell" => Some(TableStyleRegion::LastTotalCell),
        _ => None,
    }
}

fn table_style_region_is_stripe(region: TableStyleRegion) -> bool {
    matches!(
        region,
        TableStyleRegion::FirstColumnStripe
            | TableStyleRegion::SecondColumnStripe
            | TableStyleRegion::FirstRowStripe
            | TableStyleRegion::SecondRowStripe
    )
}

#[cfg(test)]
pub(super) fn parse_table_styles(
    xml: &str,
    dxfs: &[DifferentialStyle],
) -> HashMap<String, ParsedTableStyle> {
    const MAX_TABLE_STYLES: usize = 4_096;
    const MAX_ELEMENTS_PER_TABLE_STYLE: usize = 64;
    const MAX_TABLE_STRIPE_SIZE: u32 = 1_048_576;
    let mut reader = Reader::from_str(xml);
    let mut in_table_styles = false;
    let mut current_name: Option<String> = None;
    let mut current_elements = 0usize;
    let mut styles = HashMap::<String, ParsedTableStyle>::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) if !in_table_styles => {
                let qname = e.name();
                let name = local(qname.as_ref());
                if name == b"tableStyles" {
                    in_table_styles = true;
                } else if is_stylesheet_section(name) && reader.read_to_end(qname).is_err() {
                    break;
                }
            }
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match local(e.name().as_ref()) {
                b"tableStyles" => in_table_styles = true,
                b"tableStyle" if in_table_styles => {
                    current_elements = 0;
                    current_name = attr(&e, b"name").filter(|name| !name.is_empty());
                    if let Some(name) = current_name.clone() {
                        if !styles.contains_key(&name) && styles.len() >= MAX_TABLE_STYLES {
                            current_name = None;
                        } else {
                            let duplicate = styles.contains_key(&name);
                            let parsed = styles.entry(name).or_default();
                            if duplicate {
                                add_differential_loss(
                                    &mut parsed.losses,
                                    StyleLossKind::UnsupportedProperty,
                                    1,
                                );
                            }
                        }
                    }
                    if e.is_empty() {
                        current_name = None;
                    }
                }
                b"tableStyleElement" if current_name.is_some() => {
                    current_elements = current_elements.saturating_add(1);
                    let Some(parsed) = current_name.as_ref().and_then(|name| styles.get_mut(name))
                    else {
                        continue;
                    };
                    if current_elements > MAX_ELEMENTS_PER_TABLE_STYLE {
                        add_differential_loss(&mut parsed.losses, StyleLossKind::LimitExceeded, 1);
                        continue;
                    }
                    let Some(region) = attr(&e, b"type").as_deref().and_then(table_style_region)
                    else {
                        add_differential_loss(
                            &mut parsed.losses,
                            StyleLossKind::UnsupportedProperty,
                            1,
                        );
                        continue;
                    };
                    let stripe_size = if table_style_region_is_stripe(region) {
                        match attr(&e, b"size") {
                            None => 1,
                            Some(value) => match value.parse::<u32>() {
                                Ok(size @ 1..=MAX_TABLE_STRIPE_SIZE) => size,
                                Ok(_) => {
                                    add_differential_loss(
                                        &mut parsed.losses,
                                        StyleLossKind::LimitExceeded,
                                        1,
                                    );
                                    1
                                }
                                Err(_) => {
                                    add_differential_loss(
                                        &mut parsed.losses,
                                        StyleLossKind::UnsupportedProperty,
                                        1,
                                    );
                                    1
                                }
                            },
                        }
                    } else {
                        if attr(&e, b"size").is_some() {
                            add_differential_loss(
                                &mut parsed.losses,
                                StyleLossKind::UnsupportedProperty,
                                1,
                            );
                        }
                        1
                    };
                    let Some(dxf) = attr(&e, b"dxfId")
                        .and_then(|value| value.parse::<usize>().ok())
                        .and_then(|index| dxfs.get(index))
                    else {
                        add_differential_loss(
                            &mut parsed.losses,
                            StyleLossKind::MissingReference,
                            1,
                        );
                        continue;
                    };
                    for loss in &dxf.losses {
                        add_differential_loss(&mut parsed.losses, loss.kind, loss.occurrences);
                    }
                    if parsed
                        .definition
                        .insert(region, dxf.style.clone(), stripe_size)
                        .is_some()
                    {
                        add_differential_loss(
                            &mut parsed.losses,
                            StyleLossKind::UnsupportedProperty,
                            1,
                        );
                    }
                }
                _ => {}
            },
            Ok(Event::End(e)) => match local(e.name().as_ref()) {
                b"tableStyle" => {
                    current_name = None;
                    current_elements = 0;
                }
                b"tableStyles" => in_table_styles = false,
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    styles
}

pub(super) fn built_in_table_style(name: &str, theme: &ThemeColors) -> Option<ParsedTableStyle> {
    const OFFICE_ACCENTS: [Color; 6] = [
        Color::rgb(0x44, 0x72, 0xC4),
        Color::rgb(0xED, 0x7D, 0x31),
        Color::rgb(0xA5, 0xA5, 0xA5),
        Color::rgb(0xFF, 0xC0, 0x00),
        Color::rgb(0x5B, 0x9B, 0xD5),
        Color::rgb(0x70, 0xAD, 0x47),
    ];
    let (family, number) = ["TableStyleLight", "TableStyleMedium", "TableStyleDark"]
        .into_iter()
        .find_map(|prefix| {
            name.strip_prefix(prefix)
                .and_then(|suffix| suffix.parse::<usize>().ok())
                .map(|number| (prefix, number))
        })?;
    let valid = match family {
        "TableStyleLight" => (1..=21).contains(&number),
        "TableStyleMedium" => (1..=28).contains(&number),
        "TableStyleDark" => (1..=11).contains(&number),
        _ => false,
    };
    if !valid {
        return None;
    }
    let accent_index = match family {
        "TableStyleLight" => number.saturating_sub(2) % OFFICE_ACCENTS.len(),
        "TableStyleMedium" => number.saturating_sub(2) % OFFICE_ACCENTS.len(),
        "TableStyleDark" => number.saturating_sub(2) % OFFICE_ACCENTS.len(),
        _ => 0,
    };
    let accent = theme.colors[4 + accent_index].unwrap_or(OFFICE_ACCENTS[accent_index]);
    let white = Color::rgb(0xFF, 0xFF, 0xFF);
    let mut header = CellStyle::default();
    match family {
        "TableStyleLight" => {
            header.font = Some(Font {
                color: Some(accent),
                ..Font::default().bold()
            });
            header.border = Some(
                Border::default()
                    .with_bottom(BorderStyle::Medium)
                    .with_color(accent),
            );
        }
        "TableStyleMedium" | "TableStyleDark" => {
            header.font = Some(Font {
                color: Some(white),
                ..Font::default().bold()
            });
            header.fill = Some(accent);
            header.pattern_fill = Some(Fill::solid(accent));
        }
        _ => return None,
    }
    let mut definition = TableStyleDefinition::default();
    definition.insert(TableStyleRegion::HeaderRow, header, 1);
    definition.insert(
        TableStyleRegion::TotalRow,
        CellStyle {
            font: Some(Font::default().bold()),
            border: Some(
                Border::default()
                    .with_top(BorderStyle::Medium)
                    .with_color(accent),
            ),
            ..CellStyle::default()
        },
        1,
    );
    let emphasis = CellStyle {
        font: Some(Font::default().bold()),
        ..CellStyle::default()
    };
    definition.insert(TableStyleRegion::FirstColumn, emphasis.clone(), 1);
    definition.insert(TableStyleRegion::LastColumn, emphasis, 1);

    let stripe = match family {
        "TableStyleLight" => apply_tint(accent, 0.90),
        "TableStyleMedium" => apply_tint(accent, 0.80),
        "TableStyleDark" => apply_tint(accent, -0.15),
        _ => return None,
    };
    let stripe_style = CellStyle {
        fill: Some(stripe),
        pattern_fill: Some(Fill::solid(stripe)),
        ..CellStyle::default()
    };
    definition.insert(TableStyleRegion::FirstRowStripe, stripe_style.clone(), 1);
    definition.insert(TableStyleRegion::FirstColumnStripe, stripe_style, 1);
    if family == "TableStyleDark" {
        let body = apply_tint(accent, -0.30);
        definition.insert(
            TableStyleRegion::WholeTable,
            CellStyle {
                font: Some(Font::default().with_color(white)),
                fill: Some(body),
                pattern_fill: Some(Fill::solid(body)),
                ..CellStyle::default()
            },
            1,
        );
    }
    Some(ParsedTableStyle {
        definition,
        // The built-in family recipes preserve the visible cascade regions,
        // but they do not yet encode every per-style Office border/fill
        // variation. Surface that approximation instead of presenting it as
        // exact source fidelity.
        losses: vec![StyleLoss {
            kind: StyleLossKind::UnsupportedProperty,
            occurrences: 1,
        }],
    })
}

#[cfg(test)]
pub(super) fn built_in_table_header_style(name: &str, theme: &ThemeColors) -> Option<CellStyle> {
    built_in_table_style(name, theme).and_then(|style| {
        style
            .definition
            .get(TableStyleRegion::HeaderRow)
            .map(|element| element.style.clone())
    })
}

#[cfg(test)]
pub(super) fn parse_font_table(
    xml: &str,
    theme: &ThemeColors,
    indexed: &[Color],
    losses: &mut Vec<StyleLoss>,
) -> (Vec<Font>, Vec<Option<u16>>, bool) {
    #[derive(Clone, Copy)]
    enum ExactSize {
        Absent,
        Valid(u16),
        Invalid,
    }

    impl ExactSize {
        fn observe(self, value: Option<u16>) -> Self {
            match self {
                Self::Absent => value.map_or(Self::Invalid, Self::Valid),
                Self::Valid(_) | Self::Invalid => Self::Invalid,
            }
        }

        fn invalidate(self) -> Self {
            Self::Invalid
        }

        fn value(self) -> Option<u16> {
            match self {
                Self::Valid(value) => Some(value),
                Self::Absent | Self::Invalid => None,
            }
        }
    }

    let can_skip_non_font_sections = xml.match_indices("fonts").count() <= 2;
    let mut reader = Reader::from_str(xml);
    let mut depth = 0_usize;
    let mut saw_root = false;
    let mut root_open = false;
    let mut in_fonts = false;
    let mut fonts_depth = None;
    let mut saw_fonts = false;
    let mut font_records_seen = 0_usize;
    let mut provenance_complete = true;
    let mut current: Option<Font> = None;
    let mut current_font_depth = None;
    let mut current_exact_size = ExactSize::Absent;
    let mut current_saw_name = false;
    let mut current_saw_bold = false;
    let mut current_saw_italic = false;
    let mut current_saw_vert_align = false;
    let mut fonts = Vec::new();
    let mut exact_sizes = Vec::new();
    let retain_font = |fonts: &mut Vec<Font>,
                       exact_sizes: &mut Vec<Option<u16>>,
                       font: Font,
                       exact_size: Option<u16>,
                       losses: &mut Vec<StyleLoss>| {
        let previous_len = fonts.len();
        retain_xlsx_style_record(fonts, font, losses);
        if fonts.len() > previous_len {
            exact_sizes.push(exact_size);
        }
    };
    loop {
        match reader.read_event() {
            Ok(event @ (Event::Start(_) | Event::Empty(_))) => {
                let (e, is_empty) = match event {
                    Event::Start(e) => (e, false),
                    Event::Empty(e) => (e, true),
                    _ => continue,
                };
                let qualified_name = e.name();
                let name = local(qualified_name.as_ref());
                let element_depth = depth;
                if element_depth == 0 {
                    if saw_root || name != b"styleSheet" {
                        provenance_complete = false;
                    }
                    saw_root = true;
                    root_open = !is_empty;
                }
                match name {
                    b"fonts" => {
                        let is_direct_table = element_depth == 1 && root_open;
                        if !is_direct_table || saw_fonts || in_fonts || current.is_some() {
                            provenance_complete = false;
                        }
                        saw_fonts = true;
                        in_fonts = is_direct_table && !is_empty;
                        fonts_depth = in_fonts.then_some(element_depth);
                    }
                    b"font" if in_fonts => {
                        let is_direct_record =
                            fonts_depth.is_some_and(|table| element_depth == table + 1);
                        if !is_direct_record {
                            provenance_complete = false;
                        } else {
                            if current.is_some() {
                                provenance_complete = false;
                                retain_font(
                                    &mut fonts,
                                    &mut exact_sizes,
                                    current.take().unwrap_or_default(),
                                    current_exact_size.value().filter(|_| current_saw_name),
                                    losses,
                                );
                            }
                            font_records_seen = font_records_seen.saturating_add(1);
                            if font_records_seen > MAX_XLSX_STYLE_RECORDS {
                                provenance_complete = false;
                                add_differential_loss(losses, StyleLossKind::LimitExceeded, 1);
                                current = None;
                                current_font_depth = None;
                            } else {
                                current = Some(Font::default());
                                current_font_depth = Some(element_depth);
                                current_exact_size = ExactSize::Absent;
                                current_saw_name = false;
                                current_saw_bold = false;
                                current_saw_italic = false;
                                current_saw_vert_align = false;
                                if is_empty {
                                    retain_font(
                                        &mut fonts,
                                        &mut exact_sizes,
                                        current.take().unwrap_or_default(),
                                        current_exact_size.value().filter(|_| current_saw_name),
                                        losses,
                                    );
                                    current_font_depth = None;
                                }
                            }
                        }
                    }
                    b"name" if current.is_some() => {
                        if current_font_depth.is_none_or(|font| element_depth != font + 1) {
                            current_exact_size = current_exact_size.invalidate();
                        }
                        if current_saw_name {
                            current_exact_size = current_exact_size.invalidate();
                        }
                        current_saw_name = true;
                        let source = match unique_attr(&e, b"val") {
                            Ok(Some(value)) if !value.is_empty() => Some(value),
                            Ok(None) => {
                                current_exact_size = current_exact_size.invalidate();
                                None
                            }
                            Ok(Some(value)) => {
                                current_exact_size = current_exact_size.invalidate();
                                Some(value)
                            }
                            Err(()) => {
                                current_exact_size = current_exact_size.invalidate();
                                attr(&e, b"val")
                            }
                        };
                        if let Some(font) = current.as_mut() {
                            if source
                                .as_ref()
                                .is_some_and(|name| name.len() > crate::limits::MAX_FONT_NAME_BYTES)
                            {
                                current_exact_size = current_exact_size.invalidate();
                                add_differential_loss(losses, StyleLossKind::LimitExceeded, 1);
                            } else {
                                font.name = source;
                            }
                        }
                    }
                    b"sz" if current.is_some() => {
                        if current_font_depth.is_none_or(|font| element_depth != font + 1) {
                            current_exact_size = current_exact_size.invalidate();
                        }
                        let source = match unique_attr(&e, b"val") {
                            Ok(value) => value,
                            Err(()) => {
                                current_exact_size = current_exact_size.invalidate();
                                attr(&e, b"val")
                            }
                        };
                        if !matches!(current_exact_size, ExactSize::Invalid) {
                            current_exact_size = current_exact_size
                                .observe(source.as_deref().and_then(exact_integral_xlsx_font_size));
                        }
                        if let Some(font) = current.as_mut() {
                            font.size_pt = source
                                .and_then(|value| value.parse::<f32>().ok())
                                .map(|value| value.round().clamp(1.0, f32::from(u16::MAX)) as u16);
                        }
                    }
                    b"color" if current.is_some() => {
                        if let Some(font) = current.as_mut() {
                            font.color = color_attr(&e, theme, indexed);
                        }
                    }
                    b"b" if current.is_some() => {
                        if current_font_depth.is_none_or(|font| element_depth != font + 1)
                            || current_saw_bold
                        {
                            current_exact_size = current_exact_size.invalidate();
                        }
                        current_saw_bold = true;
                        let enabled = match unique_attr(&e, b"val") {
                            Ok(None) => true,
                            Ok(Some(value)) => matches!(value.as_str(), "1" | "true" | "on"),
                            Err(()) => false,
                        };
                        if !enabled {
                            current_exact_size = current_exact_size.invalidate();
                        }
                        if let Some(font) = current.as_mut() {
                            font.bold = true;
                        }
                    }
                    b"i" if current.is_some() => {
                        if current_font_depth.is_none_or(|font| element_depth != font + 1)
                            || current_saw_italic
                        {
                            current_exact_size = current_exact_size.invalidate();
                        }
                        current_saw_italic = true;
                        let enabled = match unique_attr(&e, b"val") {
                            Ok(None) => true,
                            Ok(Some(value)) => matches!(value.as_str(), "1" | "true" | "on"),
                            Err(()) => false,
                        };
                        if !enabled {
                            current_exact_size = current_exact_size.invalidate();
                        }
                        if let Some(font) = current.as_mut() {
                            font.italic = true;
                        }
                    }
                    b"u" if current.is_some() => {
                        if let Some(font) = current.as_mut() {
                            font.underline = true;
                        }
                    }
                    b"strike" if current.is_some() => {
                        if let Some(font) = current.as_mut() {
                            font.strikethrough = true;
                        }
                    }
                    b"vertAlign" if current.is_some() => {
                        if current_font_depth.is_none_or(|font| element_depth != font + 1)
                            || current_saw_vert_align
                        {
                            current_exact_size = current_exact_size.invalidate();
                        }
                        current_saw_vert_align = true;
                        let source = match unique_attr(&e, b"val") {
                            Ok(value) => value,
                            Err(()) => {
                                current_exact_size = current_exact_size.invalidate();
                                attr(&e, b"val")
                            }
                        };
                        if let Some(font) = current.as_mut() {
                            font.script = match source.as_deref() {
                                Some("superscript") => FormatScript::Superscript,
                                Some("subscript") => FormatScript::Subscript,
                                Some("baseline") => FormatScript::None,
                                _ => {
                                    current_exact_size = current_exact_size.invalidate();
                                    FormatScript::None
                                }
                            };
                        }
                    }
                    _ if can_skip_non_font_sections
                        && !is_empty
                        && element_depth == 1
                        && !in_fonts
                        && is_stylesheet_section(name) =>
                    {
                        if reader.read_to_end(qualified_name).is_err() {
                            provenance_complete = false;
                            exact_sizes.fill(None);
                            break;
                        }
                        continue;
                    }
                    _ => {}
                }
                if !is_empty {
                    depth = depth.saturating_add(1);
                }
            }
            Ok(Event::End(e)) => {
                if depth == 0 {
                    provenance_complete = false;
                    continue;
                }
                depth -= 1;
                let qualified_name = e.name();
                let name = local(qualified_name.as_ref());
                let element_depth = depth;
                if element_depth == 0 {
                    if name != b"styleSheet" || !root_open {
                        provenance_complete = false;
                    }
                    root_open = false;
                }
                match name {
                    b"font" if current.is_some() && current_font_depth == Some(element_depth) => {
                        retain_font(
                            &mut fonts,
                            &mut exact_sizes,
                            current.take().unwrap_or_default(),
                            current_exact_size.value().filter(|_| current_saw_name),
                            losses,
                        );
                        current_font_depth = None;
                    }
                    b"font" if in_fonts => {
                        provenance_complete = false;
                    }
                    b"fonts" => {
                        if !in_fonts || fonts_depth != Some(element_depth) || current.is_some() {
                            provenance_complete = false;
                        }
                        in_fonts = false;
                        fonts_depth = None;
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) => {
                if depth != 0
                    || !saw_root
                    || root_open
                    || in_fonts
                    || fonts_depth.is_some()
                    || current.is_some()
                    || current_font_depth.is_some()
                {
                    provenance_complete = false;
                }
                break;
            }
            Err(_) => {
                provenance_complete = false;
                exact_sizes.fill(None);
                break;
            }
            _ => {}
        }
    }
    (fonts, exact_sizes, provenance_complete)
}

fn exact_integral_xlsx_font_size(value: &str) -> Option<u16> {
    if value.is_empty() || value.len() > 64 {
        return None;
    }
    let (mantissa, exponent) = match value.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => {
            if exponent.contains(['e', 'E']) {
                return None;
            }
            (mantissa, exponent.parse::<i32>().ok()?)
        }
        None => (value, 0),
    };
    let mantissa = mantissa.strip_prefix('+').unwrap_or(mantissa);
    if mantissa.is_empty() || mantissa.starts_with('-') {
        return None;
    }

    let mut digits = 0_u128;
    let mut saw_digit = false;
    let mut saw_decimal = false;
    let mut fractional_digits = 0_i32;
    for byte in mantissa.bytes() {
        match byte {
            b'0'..=b'9' => {
                saw_digit = true;
                digits = digits
                    .checked_mul(10)?
                    .checked_add(u128::from(byte - b'0'))?;
                if saw_decimal {
                    fractional_digits = fractional_digits.checked_add(1)?;
                }
            }
            b'.' if !saw_decimal => saw_decimal = true,
            _ => return None,
        }
    }
    if !saw_digit {
        return None;
    }

    let decimal_scale = fractional_digits.checked_sub(exponent)?;
    let integral = if decimal_scale >= 0 {
        let divisor = 10_u128.checked_pow(decimal_scale as u32)?;
        if !digits.is_multiple_of(divisor) {
            return None;
        }
        digits / divisor
    } else {
        digits.checked_mul(10_u128.checked_pow(decimal_scale.unsigned_abs())?)?
    };
    let points = u16::try_from(integral).ok()?;
    (1..=MAX_VERIFIED_XLSX_FONT_SIZE_POINTS)
        .contains(&points)
        .then_some(points)
}

#[cfg(test)]
pub(super) fn verified_xlsx_normal_font_size(
    xml: &str,
    fonts: &[Font],
    exact_sizes: &[Option<u16>],
    font_table_complete: bool,
) -> Option<u16> {
    if !font_table_complete {
        return None;
    }

    let can_skip_unrelated = xml.match_indices("cellStyleXfs").count() <= 2
        && xml.match_indices("cellXfs").count() <= 2
        && xml.match_indices("cellStyles").count() <= 2;
    let mut reader = Reader::from_str(xml);
    let mut depth = 0_usize;
    let mut in_cell_style_xfs = false;
    let mut in_cell_xfs = false;
    let mut in_cell_styles = false;
    let mut cell_style_xfs_depth = None;
    let mut cell_xfs_depth = None;
    let mut cell_styles_depth = None;
    let mut saw_cell_style_xfs = false;
    let mut saw_cell_xfs = false;
    let mut saw_cell_styles = false;
    let mut cell_style_xf_font_ids = Vec::<Option<usize>>::new();
    let mut cell_xf_count = 0_usize;
    let mut cell_style_count = 0_usize;
    let mut first_cell_xf_font_id = None;
    let mut first_cell_xf_style_id = None;
    let mut saw_first_cell_xf = false;
    let mut normal_xf_id = None;
    let mut saw_normal_style = false;
    let mut normal_is_ambiguous = false;

    loop {
        match reader.read_event() {
            Ok(event @ (Event::Start(_) | Event::Empty(_))) => {
                let (e, is_empty) = match event {
                    Event::Start(e) => (e, false),
                    Event::Empty(e) => (e, true),
                    _ => continue,
                };
                let element_depth = depth;
                match local(e.name().as_ref()) {
                    b"cellStyleXfs" => {
                        if element_depth != 1
                            || saw_cell_style_xfs
                            || in_cell_style_xfs
                            || in_cell_xfs
                            || in_cell_styles
                        {
                            return None;
                        }
                        saw_cell_style_xfs = true;
                        in_cell_style_xfs = !is_empty;
                        cell_style_xfs_depth = in_cell_style_xfs.then_some(element_depth);
                    }
                    b"cellXfs" => {
                        if element_depth != 1
                            || saw_cell_xfs
                            || in_cell_style_xfs
                            || in_cell_xfs
                            || in_cell_styles
                        {
                            return None;
                        }
                        saw_cell_xfs = true;
                        in_cell_xfs = !is_empty;
                        cell_xfs_depth = in_cell_xfs.then_some(element_depth);
                    }
                    b"cellStyles" => {
                        if element_depth != 1
                            || saw_cell_styles
                            || in_cell_style_xfs
                            || in_cell_xfs
                            || in_cell_styles
                        {
                            return None;
                        }
                        saw_cell_styles = true;
                        in_cell_styles = !is_empty;
                        cell_styles_depth = in_cell_styles.then_some(element_depth);
                    }
                    b"xf" if in_cell_style_xfs => {
                        if cell_style_xfs_depth.is_none_or(|table| element_depth != table + 1) {
                            return None;
                        }
                        if cell_style_xf_font_ids.len() >= MAX_XLSX_STYLE_RECORDS {
                            return None;
                        }
                        cell_style_xf_font_ids
                            .push(unique_parsed_attr::<usize>(&e, b"fontId").ok()?);
                    }
                    b"xf" if in_cell_xfs => {
                        if cell_xfs_depth.is_none_or(|table| element_depth != table + 1) {
                            return None;
                        }
                        if cell_xf_count >= MAX_XLSX_STYLE_RECORDS {
                            return None;
                        }
                        cell_xf_count += 1;
                        if !saw_first_cell_xf {
                            saw_first_cell_xf = true;
                            first_cell_xf_font_id =
                                unique_parsed_attr::<usize>(&e, b"fontId").ok()?;
                            first_cell_xf_style_id =
                                unique_parsed_attr::<usize>(&e, b"xfId").ok()?;
                        }
                    }
                    b"cellStyle" if in_cell_styles => {
                        if cell_styles_depth.is_none_or(|table| element_depth != table + 1) {
                            return None;
                        }
                        if cell_style_count >= MAX_XLSX_STYLE_RECORDS {
                            return None;
                        }
                        cell_style_count += 1;
                        let builtin_id = unique_parsed_attr::<u32>(&e, b"builtinId").ok()?;
                        let name = unique_attr(&e, b"name").ok()?;
                        let named_normal = name
                            .as_deref()
                            .is_some_and(|name| name.eq_ignore_ascii_case("Normal"));
                        if named_normal && builtin_id.is_some_and(|id| id != 0) {
                            normal_is_ambiguous = true;
                        }
                        let is_normal =
                            builtin_id == Some(0) || (builtin_id.is_none() && named_normal);
                        if is_normal {
                            let candidate = unique_parsed_attr::<usize>(&e, b"xfId").ok()?;
                            if candidate.is_none() || saw_normal_style {
                                normal_is_ambiguous = true;
                            } else {
                                normal_xf_id = candidate;
                            }
                            saw_normal_style = true;
                        }
                    }
                    _ if can_skip_unrelated
                        && !is_empty
                        && element_depth == 1
                        && !in_cell_style_xfs
                        && !in_cell_xfs
                        && !in_cell_styles
                        && is_stylesheet_section(local(e.name().as_ref())) =>
                    {
                        reader.read_to_end(e.name()).ok()?;
                        continue;
                    }
                    _ => {}
                }
                if !is_empty {
                    depth = depth.checked_add(1)?;
                }
            }
            Ok(Event::End(e)) => {
                depth = depth.checked_sub(1)?;
                match local(e.name().as_ref()) {
                    b"cellStyleXfs" => {
                        if !in_cell_style_xfs || cell_style_xfs_depth != Some(depth) {
                            return None;
                        }
                        in_cell_style_xfs = false;
                        cell_style_xfs_depth = None;
                    }
                    b"cellXfs" => {
                        if !in_cell_xfs || cell_xfs_depth != Some(depth) {
                            return None;
                        }
                        in_cell_xfs = false;
                        cell_xfs_depth = None;
                    }
                    b"cellStyles" => {
                        if !in_cell_styles || cell_styles_depth != Some(depth) {
                            return None;
                        }
                        in_cell_styles = false;
                        cell_styles_depth = None;
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) => {
                if depth != 0
                    || in_cell_style_xfs
                    || in_cell_xfs
                    || in_cell_styles
                    || cell_style_xfs_depth.is_some()
                    || cell_xfs_depth.is_some()
                    || cell_styles_depth.is_some()
                {
                    return None;
                }
                break;
            }
            Err(_) => return None,
            _ => {}
        }
    }

    if normal_is_ambiguous {
        return None;
    }
    let normal_style_id = normal_xf_id?;
    if first_cell_xf_style_id != Some(normal_style_id) {
        return None;
    }
    let first_font_id = first_cell_xf_font_id?;
    let normal_font_id = cell_style_xf_font_ids.get(normal_style_id)?.as_ref()?;
    let first_font = fonts.get(first_font_id)?;
    let normal_font = fonts.get(*normal_font_id)?;
    let first_points = exact_sizes.get(first_font_id).copied().flatten()?;
    let normal_points = exact_sizes.get(*normal_font_id).copied().flatten()?;
    (first_points == normal_points && first_font == normal_font).then_some(first_points)
}

#[derive(Clone, Copy)]
enum XlsxCellXfFontUse {
    Explicit(bool),
    Implicit { style_xf_id: Option<usize> },
}

#[derive(Clone, Copy)]
struct XlsxCellXfFontCandidate {
    font_id: usize,
    font_use: XlsxCellXfFontUse,
}

fn exact_xlsx_cell_xf_font_size(
    candidate: XlsxCellXfFontCandidate,
    exact_sizes: &[Option<u16>],
    cell_style_xf_count: usize,
) -> Option<u16> {
    // LibreOffice's Xf::importXf/createPattern contract applies an omitted
    // `applyFont` directly when `xfId` is absent. With a parent style XF, the
    // cell font is still effective when it differs and otherwise names the
    // same font as the parent. A missing or invalid parent cannot establish
    // that provenance, so fail closed before using Calc's declared-height path.
    let applies = match candidate.font_use {
        XlsxCellXfFontUse::Explicit(applies) => applies,
        XlsxCellXfFontUse::Implicit { style_xf_id: None } => true,
        XlsxCellXfFontUse::Implicit {
            style_xf_id: Some(style_xf_id),
        } => style_xf_id < cell_style_xf_count,
    };
    if !applies {
        return None;
    }
    exact_sizes.get(candidate.font_id).copied().flatten()
}

fn format_pattern(value: Option<&str>) -> FormatPattern {
    match value.unwrap_or("none") {
        "solid" => FormatPattern::Solid,
        "mediumGray" => FormatPattern::MediumGray,
        "darkGray" => FormatPattern::DarkGray,
        "lightGray" => FormatPattern::LightGray,
        "darkHorizontal" => FormatPattern::DarkHorizontal,
        "darkVertical" => FormatPattern::DarkVertical,
        "darkDown" => FormatPattern::DarkDown,
        "darkUp" => FormatPattern::DarkUp,
        "darkGrid" => FormatPattern::DarkGrid,
        "darkTrellis" => FormatPattern::DarkTrellis,
        "lightHorizontal" => FormatPattern::LightHorizontal,
        "lightVertical" => FormatPattern::LightVertical,
        "lightDown" => FormatPattern::LightDown,
        "lightUp" => FormatPattern::LightUp,
        "lightGrid" => FormatPattern::LightGrid,
        "lightTrellis" => FormatPattern::LightTrellis,
        "gray125" => FormatPattern::Gray125,
        "gray0625" => FormatPattern::Gray0625,
        _ => FormatPattern::None,
    }
}

#[derive(Clone, Copy)]
enum BorderEdge {
    Left,
    Right,
    Top,
    Bottom,
}

fn border_style(value: Option<&str>) -> BorderStyle {
    match value.unwrap_or("none") {
        "thin" | "hair" | "dotted" | "dashed" | "dashDot" | "dashDotDot" => BorderStyle::Thin,
        "medium" | "mediumDashed" | "mediumDashDot" | "mediumDashDotDot" => BorderStyle::Medium,
        "thick" | "slantDashDot" => BorderStyle::Thick,
        "double" => BorderStyle::Double,
        _ => BorderStyle::None,
    }
}

fn set_border_edge(border: &mut Border, edge: BorderEdge, style: BorderStyle) {
    match edge {
        BorderEdge::Left => border.left = style,
        BorderEdge::Right => border.right = style,
        BorderEdge::Top => border.top = style,
        BorderEdge::Bottom => border.bottom = style,
    }
}

fn set_border_color(border: &mut Border, edge: BorderEdge, color: Color) {
    match edge {
        BorderEdge::Left => border.left_color = Some(color),
        BorderEdge::Right => border.right_color = Some(color),
        BorderEdge::Top => border.top_color = Some(color),
        BorderEdge::Bottom => border.bottom_color = Some(color),
    }
}

fn built_in_num_fmt(id: u16) -> Option<&'static str> {
    format::built_in_format_code(id)
}

fn parse_alignment(e: &quick_xml::events::BytesStart<'_>) -> Alignment {
    let mut horizontal_seen = false;
    let mut horizontal = None;
    let mut vertical_seen = false;
    let mut vertical = None;
    let mut rot_seen = false;
    let mut rotation = 0_i16;
    let mut wrap_seen = false;
    let mut wrap = false;
    let mut indent_seen = false;
    let mut indent = 0_u8;
    let mut shrink_seen = false;
    let mut shrink_to_fit = false;

    let mut attrs = e.attributes();
    attrs.with_checks(false);
    for a in attrs.flatten() {
        let key = local(a.key.as_ref());
        match key {
            b"horizontal" if !horizontal_seen => {
                if let Some(v) = decode_attr_cow(&a) {
                    horizontal_seen = true;
                    horizontal = match v.as_ref() {
                        "left" => Some(HAlign::Left),
                        "center" | "centerContinuous" | "distributed" => Some(HAlign::Center),
                        "right" => Some(HAlign::Right),
                        _ => None,
                    };
                }
            }
            b"vertical" if !vertical_seen => {
                if let Some(v) = decode_attr_cow(&a) {
                    vertical_seen = true;
                    vertical = match v.as_ref() {
                        "top" => Some(VAlign::Top),
                        "center" | "distributed" | "justify" => Some(VAlign::Middle),
                        "bottom" => Some(VAlign::Bottom),
                        _ => None,
                    };
                }
            }
            b"textRotation" if !rot_seen => {
                if let Some(v) = decode_attr_cow(&a) {
                    rot_seen = true;
                    let raw_rotation = v.parse::<i16>().unwrap_or(0);
                    rotation = if (91..=180).contains(&raw_rotation) {
                        90 - raw_rotation
                    } else if raw_rotation <= 90 {
                        raw_rotation
                    } else {
                        0
                    };
                }
            }
            b"wrapText" if !wrap_seen => {
                if let Some(v) = decode_attr_cow(&a) {
                    wrap_seen = true;
                    wrap = attr_true(&v);
                }
            }
            b"indent" if !indent_seen => {
                if let Some(v) = decode_attr_cow(&a) {
                    indent_seen = true;
                    indent = v.parse::<u8>().unwrap_or(0);
                }
            }
            b"shrinkToFit" if !shrink_seen => {
                if let Some(v) = decode_attr_cow(&a) {
                    shrink_seen = true;
                    shrink_to_fit = attr_true(&v);
                }
            }
            _ => {}
        }
    }
    Alignment {
        horizontal,
        vertical,
        wrap,
        rotation,
        indent,
        shrink_to_fit,
    }
}

#[cfg(test)]
mod stream_format_tests {
    use super::*;

    #[test]
    fn parse_stream_number_formats_skips_undecodable_duplicate_numfmt_id() {
        let styles_xml = concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:x="urn:x">"#,
            r#"<numFmts count="1"><numFmt numFmtId="164" formatCode="dd\.mm\.yyyy"/></numFmts>"#,
            r#"<cellXfs count="1"><xf numFmtId="&bad;" x:numFmtId="164"/></cellXfs>"#,
            r#"</styleSheet>"#,
        );
        let dom = parse_styles(styles_xml, &ThemeColors::default());
        let stream = parse_stream_number_formats(styles_xml);
        assert_eq!(dom.xf_numfmt[0], 164);
        assert!(stream.is_datetime(0));
        assert_eq!(
            stream.format_numeric(45366.0, 0, false).as_ref(),
            "15.03.2024"
        );
    }
}
