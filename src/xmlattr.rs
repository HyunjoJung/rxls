//! Attribute value decoding shared by the XLSX, XLSB drawing and ODS readers.
//!
//! An attribute value is normalized as a whole, so one reference that cannot be
//! resolved would discard the complete value.

use std::borrow::Cow;

use quick_xml::events::attributes::Attribute;
use quick_xml::events::BytesStart;
use quick_xml::XmlVersion;

/// Borrow an attribute value directly when it needs no XML 1.0 normalization
/// or entity decoding; otherwise fall back to [`decode`].
///
/// Under XML 1.0 §3.3.3 (Attribute-Value Normalization), an attribute value
/// containing no `&`, `\t`, `\r`, or `\n` is already normalized.
#[cfg_attr(not(feature = "xlsx"), allow(dead_code))]
pub(crate) fn decode_cow<'a>(attribute: &'a Attribute<'a>) -> Option<Cow<'a, str>> {
    let raw = attribute.value.as_ref();
    if !raw
        .as_bytes()
        .iter()
        .any(|&b| matches!(b, b'&' | b'\t' | b'\r' | b'\n'))
    {
        return Some(Cow::Borrowed(raw));
    }
    decode(attribute).map(Cow::Owned)
}

/// Decode an attribute value.
///
/// A reference to U+FFFE or U+FFFF, which the `Char` production of XML 1.0
/// section 2.2 excludes, becomes U+FFFD. Its digits must not reach the value:
/// `B2&#xFFFF;` would otherwise parse as another cell reference. Any other
/// reference that cannot be resolved makes the value unavailable.
pub(crate) fn decode(attribute: &Attribute<'_>) -> Option<String> {
    normalize(attribute).or_else(|| {
        rewrite_references(attribute, |reference| {
            let forbidden = matches!(
                reference.and_then(char_ref_code),
                Some(Some(0xFFFE | 0xFFFF))
            );
            forbidden.then_some(Rewrite::ReplacementCharacter)
        })
    })
}

/// The `name` attribute of a sheet element, keeping every reference that cannot
/// be resolved as written, the way cell text does.
///
/// Sheets are found by name when they are edited, so a damaged name must stay
/// distinguishable from another damaged name rather than become empty.
pub(crate) fn sheet_name(element: &BytesStart<'_>) -> Option<String> {
    element
        .attributes()
        .flatten()
        .find(|attribute| attribute.key.local_name().as_ref() == "name")
        .and_then(|attribute| decode_sheet_name(&attribute))
}

fn decode_sheet_name(attribute: &Attribute<'_>) -> Option<String> {
    normalize(attribute).or_else(|| {
        rewrite_references(attribute, |reference| {
            let resolvable = reference.is_some_and(|reference| match char_ref_code(reference) {
                Some(code) => code.is_some_and(|code| {
                    !matches!(code, 0 | 0xFFFE | 0xFFFF) && char::from_u32(code).is_some()
                }),
                None => quick_xml::escape::resolve_xml_entity(reference).is_some(),
            });
            (!resolvable).then_some(Rewrite::Literal)
        })
    })
}

fn normalize(attribute: &Attribute<'_>) -> Option<String> {
    attribute
        .normalized_value_with(
            XmlVersion::Implicit1_0,
            1,
            quick_xml::escape::resolve_xml_entity,
        )
        .ok()
        .map(|value| value.into_owned())
}

enum Rewrite {
    /// Escape the `&` so that the reference survives as text.
    Literal,
    /// Replace the terminated reference with U+FFFD.
    ReplacementCharacter,
}

/// Normalize the value after rewriting the references selected by `rewrite`,
/// which receives `None` for an `&` that does not start a terminated reference.
fn rewrite_references(
    attribute: &Attribute<'_>,
    rewrite: impl Fn(Option<&str>) -> Option<Rewrite>,
) -> Option<String> {
    let mut rest = attribute.value.as_ref();
    let mut rewritten = String::new();
    let mut changed = false;
    while let Some((before, after)) = rest.split_once('&') {
        rewritten.push_str(before);
        rest = after;
        // A reference cannot contain `&`, so stopping there keeps this linear.
        let reference = after
            .split_once([';', '&'])
            .filter(|(name, _)| after.as_bytes().get(name.len()) == Some(&b';'));
        match (rewrite(reference.map(|(name, _)| name)), reference) {
            (Some(Rewrite::ReplacementCharacter), Some((_, tail))) => {
                rewritten.push(char::REPLACEMENT_CHARACTER);
                rest = tail;
                changed = true;
            }
            (Some(_), _) => {
                rewritten.push_str("&amp;");
                changed = true;
            }
            (None, _) => rewritten.push('&'),
        }
    }
    if !changed {
        return None;
    }
    rewritten.push_str(rest);
    normalize(&Attribute {
        key: attribute.key,
        value: rewritten.into(),
    })
}

/// The code of a character reference: `None` when `reference` names an entity,
/// `Some(None)` when its number is malformed.
fn char_ref_code(reference: &str) -> Option<Option<u32>> {
    let number = reference.strip_prefix('#')?;
    let (digits, radix) = match number.strip_prefix('x') {
        Some(hex) => (hex, 16),
        None => (number, 10),
    };
    if digits.starts_with(['+', '-']) {
        return Some(None);
    }
    Some(u32::from_str_radix(digits, radix).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attribute(value: &str) -> Attribute<'_> {
        Attribute::from(("name", value))
    }

    fn raw(value: &'static str) -> Attribute<'static> {
        Attribute {
            value: value.into(),
            ..attribute("")
        }
    }

    #[test]
    fn valid_values_are_normalized() {
        for (value, expected) in [
            ("", ""),
            ("plain", "plain"),
            ("a&amp;b&#x41;&#66;\t\r\nc", "a&bAB  c"),
            ("&amp;#xFFFF;", "&#xFFFF;"),
        ] {
            assert_eq!(decode(&raw(value)).as_deref(), Some(expected));
            assert_eq!(decode_cow(&raw(value)).as_deref(), Some(expected));
            assert_eq!(decode_sheet_name(&raw(value)).as_deref(), Some(expected));
        }
    }

    #[test]
    fn forbidden_character_references_do_not_discard_the_value() {
        for (value, decoded, sheet_name) in [
            ("S&#xFFFF;x", "S\u{FFFD}x", "S&#xFFFF;x"),
            (
                "&#xfffe;&amp;&#65535;",
                "\u{FFFD}&\u{FFFD}",
                "&#xfffe;&&#65535;",
            ),
            ("a\tb&#x0FFFF;", "a b\u{FFFD}", "a b&#x0FFFF;"),
        ] {
            assert_eq!(decode(&raw(value)).as_deref(), Some(decoded));
            assert_eq!(decode_cow(&raw(value)).as_deref(), Some(decoded));
            assert_eq!(decode_sheet_name(&raw(value)).as_deref(), Some(sheet_name));
        }
    }

    #[test]
    fn only_sheet_names_keep_other_unresolvable_references() {
        for (value, expected) in [
            ("a&nbsp;b", "a&nbsp;b"),
            ("a&#0;b", "a&#0;b"),
            ("a&#xD800;b", "a&#xD800;b"),
            ("a&#x110000;b", "a&#x110000;b"),
            ("a&#+65;&#;&;b", "a&#+65;&#;&;b"),
            ("R & D", "R & D"),
            ("R & D &amp; &#x41;", "R & D & A"),
            ("&&&", "&&&"),
            ("a&#xFFFF;&nbsp;", "a&#xFFFF;&nbsp;"),
        ] {
            assert_eq!(decode(&raw(value)), None, "{value}");
            assert_eq!(decode_cow(&raw(value)), None, "{value}");
            assert_eq!(
                decode_sheet_name(&raw(value)).as_deref(),
                Some(expected),
                "{value}"
            );
        }
    }
}
