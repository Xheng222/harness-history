//! Minimal protobuf wire and text-format readers for Antigravity metadata.

use hh_core::Millis;

#[derive(Debug, Clone, Copy)]
pub struct Field<'a> {
    pub number: u32,
    pub value: Wire<'a>,
}

#[derive(Debug, Clone, Copy)]
pub enum Wire<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Fixed32,
    Fixed64,
}

/// Decode top-level fields of a protobuf message. Returns `None` on malformed
/// wire data.
pub fn parse(data: &[u8]) -> Option<Vec<Field<'_>>> {
    let mut fields = Vec::new();
    let mut offset = 0;
    while offset < data.len() {
        let tag = varint_at(data, &mut offset)?;
        let number = u32::try_from(tag >> 3).ok()?;
        if number == 0 {
            return None;
        }
        let value = match tag & 7 {
            0 => Wire::Varint(varint_at(data, &mut offset)?),
            1 => {
                offset = offset.checked_add(8)?;
                if offset > data.len() {
                    return None;
                }
                Wire::Fixed64
            }
            2 => {
                let len = usize::try_from(varint_at(data, &mut offset)?).ok()?;
                let end = offset.checked_add(len)?;
                if end > data.len() {
                    return None;
                }
                let slice = &data[offset..end];
                offset = end;
                Wire::Bytes(slice)
            }
            5 => {
                offset = offset.checked_add(4)?;
                if offset > data.len() {
                    return None;
                }
                Wire::Fixed32
            }
            _ => return None,
        };
        fields.push(Field { number, value });
    }
    Some(fields)
}

fn varint_at(data: &[u8], offset: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..70).step_by(7) {
        let &byte = data.get(*offset)?;
        *offset += 1;
        if shift == 63 && byte > 1 {
            return None;
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Some(value);
        }
    }
    None
}

pub fn varint(fields: &[Field<'_>], number: u32) -> Option<u64> {
    fields.iter().find_map(|field| match field.value {
        Wire::Varint(value) if field.number == number => Some(value),
        _ => None,
    })
}

pub fn bytes<'a>(fields: &'a [Field<'a>], number: u32) -> Option<&'a [u8]> {
    fields.iter().find_map(|field| match field.value {
        Wire::Bytes(slice) if field.number == number => Some(slice),
        _ => None,
    })
}

pub fn all_bytes<'a>(fields: &'a [Field<'a>], number: u32) -> impl Iterator<Item = &'a [u8]> {
    fields.iter().filter_map(move |field| match field.value {
        Wire::Bytes(slice) if field.number == number => Some(slice),
        _ => None,
    })
}

pub fn text<'a>(fields: &'a [Field<'a>], number: u32) -> Option<&'a str> {
    let raw = bytes(fields, number)?;
    std::str::from_utf8(raw).ok()
}

/// Decode a `google.protobuf.Timestamp` message (seconds in field 1, nanos in
/// field 2) into Unix milliseconds.
pub fn timestamp_ms(data: &[u8]) -> Option<Millis> {
    let fields = parse(data)?;
    let seconds = i64::try_from(varint(&fields, 1)?).ok()?;
    if seconds <= 0 {
        return None;
    }
    let nanos = i64::try_from(varint(&fields, 2).unwrap_or_default()).ok()?;
    seconds.checked_mul(1000)?.checked_add(nanos / 1_000_000)
}

/// Decode a `google.protobuf.Duration` message into milliseconds.
pub fn duration_ms(data: &[u8]) -> Option<u64> {
    let fields = parse(data)?;
    let seconds = varint(&fields, 1).unwrap_or_default();
    let nanos = varint(&fields, 2).unwrap_or_default();
    let total = seconds.checked_mul(1000)?.checked_add(nanos / 1_000_000)?;
    (total > 0).then_some(total)
}

/// User-editable fields kept in `annotations/<id>.pbtxt`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Annotation {
    pub title: Option<String>,
    pub archived: bool,
}

/// Parse an Antigravity `annotations/<id>.pbtxt` file.
pub fn parse_annotation(input: &str) -> Annotation {
    let mut out = Annotation::default();
    for line in input.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        match key {
            "title" => {
                if let Some(title) = unquote_pbtxt(value) {
                    let trimmed = title.trim();
                    if !trimmed.is_empty() {
                        out.title = Some(trimmed.to_owned());
                    }
                }
            }
            "archived" => {
                if value == "true" {
                    out.archived = true;
                } else if value == "false" {
                    out.archived = false;
                }
            }
            _ => {}
        }
    }
    out
}

/// Decode a protobuf text-format string literal, including octal UTF-8 escapes
/// such as `\344\270\255`.
fn unquote_pbtxt(value: &str) -> Option<String> {
    let quote = value.as_bytes().first().copied()?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 1;
    let mut closed = false;
    while i < bytes.len() {
        let b = bytes[i];
        i += 1;
        if b == quote {
            closed = true;
            break;
        }
        if b != b'\\' {
            out.push(b);
            continue;
        }
        let esc = *bytes.get(i)?;
        i += 1;
        match esc {
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'\\' => out.push(b'\\'),
            b'"' => out.push(b'"'),
            b'\'' => out.push(b'\''),
            b'a' => out.push(0x07),
            b'b' => out.push(0x08),
            b'f' => out.push(0x0c),
            b'v' => out.push(0x0b),
            b'0'..=b'7' => {
                let mut val = u32::from(esc - b'0');
                for _ in 0..2 {
                    if let Some(&next) = bytes.get(i)
                        && (b'0'..=b'7').contains(&next)
                    {
                        val = val * 8 + u32::from(next - b'0');
                        i += 1;
                    } else {
                        break;
                    }
                }
                out.push((val & 0xff) as u8);
            }
            b'x' | b'X' => {
                let mut val = 0u8;
                let mut digits = 0;
                while digits < 2 {
                    if let Some(&next) = bytes.get(i)
                        && let Some(hex) = (next as char).to_digit(16)
                    {
                        val = val * 16 + hex as u8;
                        i += 1;
                        digits += 1;
                    } else {
                        break;
                    }
                }
                if digits == 0 {
                    return None;
                }
                out.push(val);
            }
            other => out.push(other),
        }
    }
    closed.then(|| String::from_utf8_lossy(&out).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_varint(mut n: u64, out: &mut Vec<u8>) {
        loop {
            let mut byte = (n & 0x7f) as u8;
            n >>= 7;
            if n != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if n == 0 {
                break;
            }
        }
    }

    fn encode_bytes(field: u32, payload: &[u8], out: &mut Vec<u8>) {
        encode_varint((u64::from(field) << 3) | 2, out);
        encode_varint(payload.len() as u64, out);
        out.extend_from_slice(payload);
    }

    fn encode_u64(field: u32, value: u64, out: &mut Vec<u8>) {
        encode_varint(u64::from(field) << 3, out);
        encode_varint(value, out);
    }

    #[test]
    fn decodes_fields_timestamps_and_rejects_malformed() {
        let mut ts = Vec::new();
        encode_u64(1, 1_700_000_000, &mut ts);
        encode_u64(2, 250_000_000, &mut ts);
        assert_eq!(timestamp_ms(&ts), Some(1_700_000_000_250));

        let mut dur = Vec::new();
        encode_u64(1, 2, &mut dur);
        encode_u64(2, 500_000_000, &mut dur);
        assert_eq!(duration_ms(&dur), Some(2500));

        let mut msg = Vec::new();
        encode_bytes(1, b"hello", &mut msg);
        encode_u64(2, 42, &mut msg);
        let fields = parse(&msg).unwrap();
        assert_eq!(text(&fields, 1), Some("hello"));
        assert_eq!(varint(&fields, 2), Some(42));

        // Truncated length-delimited field and field 0 are rejected.
        assert!(parse(&[0x0a, 0x05, b'a']).is_none());
        assert!(parse(&[0x00, 0x01]).is_none());
    }

    #[test]
    fn parses_pbtxt_annotations_including_octal_utf8() {
        let raw = "title:\"\\345\\220\\214\\346\\255\\245 \\\"API\\\"\"\narchived: true\n";
        let ann = parse_annotation(raw);
        assert_eq!(
            ann,
            Annotation {
                title: Some("同步 \"API\"".into()),
                archived: true,
            }
        );
    }
}
