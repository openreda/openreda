//! Binary DXF (DXF Reference, "Binary DXF Files"): the sentinel, then the same groups as
//! an ASCII file, each a group code and a value in the type its code gives ("Group Code
//! Value Types"). Numbers are little-endian; strings end with a NUL byte. Integers take
//! the bytes their type gives: 280–289 are 16-bit integers, so two bytes, like 60–79.
//!
//! Group codes take two bytes from AutoCAD R13 on, and one byte before (255 and then two
//! bytes for a code above 254). The first group is always `0 SECTION`, so a zero byte after
//! the code's first zero byte marks the two-byte form.

use std::borrow::Cow;

use crate::tags::{Place, Raw, ReadError};

/// The 22 bytes every binary DXF file starts with.
pub(crate) const SENTINEL: &[u8] = b"AutoCAD Binary DXF\r\n\x1a\0";

/// How a group's value is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Value {
    Text,
    Real,
    Int16,
    Int32,
    Int64,
    /// One byte, 0 or 1.
    Bool,
    /// A length byte and that many bytes, written out as hex as an ASCII file has them.
    Chunk,
}

fn value_type(code: i32) -> Option<Value> {
    Some(match code {
        0..=9
        | 100..=105
        | 300..=309
        | 320..=369
        | 390..=399
        | 410..=419
        | 430..=439
        | 470..=481
        | 999
        | 1000..=1003
        | 1005..=1009 => Value::Text,
        10..=59 | 110..=149 | 210..=239 | 460..=469 | 1010..=1059 => Value::Real,
        60..=79 | 170..=179 | 270..=289 | 370..=389 | 400..=409 | 1060..=1070 => Value::Int16,
        90..=99 | 420..=429 | 440..=459 | 1071 => Value::Int32,
        160..=169 => Value::Int64,
        290..=299 => Value::Bool,
        310..=319 | 1004 => Value::Chunk,
        _ => return None,
    })
}

struct Reader<'a> {
    bytes: &'a [u8],
    /// Where `bytes` starts in the file, for the places errors give.
    offset: usize,
    wide: bool,
}

impl<'a> Reader<'a> {
    fn place(&self, at: usize) -> Place {
        Place::Byte(self.offset + at)
    }

    fn take(&self, at: usize, n: usize) -> Result<&'a [u8], ReadError> {
        self.bytes
            .get(at..at + n)
            .ok_or_else(|| ReadError::at(self.place(at), "the file ends inside a group"))
    }

    fn array<const N: usize>(&self, at: usize) -> Result<[u8; N], ReadError> {
        Ok(self.take(at, N)?.try_into().expect("N bytes taken"))
    }

    /// The group code at `at`, and the bytes it takes; `None` at the end of the file.
    fn code_at(&self, at: usize) -> Option<(i32, usize)> {
        let byte = |i: usize| self.bytes.get(at + i).copied();
        let pair = |i: usize| Some(i32::from(u16::from_le_bytes([byte(i)?, byte(i + 1)?])));
        if self.wide {
            Some((pair(0)?, 2))
        } else if byte(0)? == 255 {
            Some((pair(1)?, 3))
        } else {
            Some((i32::from(byte(0)?), 1))
        }
    }

    /// The group at `at` and where the next one starts; `None` at the end of the file.
    fn group(&self, at: usize) -> Result<Option<(Raw<'a>, usize)>, ReadError> {
        let Some((code, len)) = self.code_at(at) else {
            if at < self.bytes.len() {
                return Err(ReadError::at(
                    self.place(at),
                    "the file ends inside a group code",
                ));
            }
            return Ok(None);
        };
        let Some(kind) = value_type(code) else {
            return Err(ReadError::at(
                self.place(at),
                format!("{code} is not a DXF group code"),
            ));
        };
        let at = at + len;
        let (value, next): (Cow<'a, [u8]>, usize) = match kind {
            Value::Text => {
                let rest = &self.bytes[at.min(self.bytes.len())..];
                let end = rest.iter().position(|b| *b == 0).ok_or_else(|| {
                    ReadError::at(self.place(at), "a string has no closing NUL byte")
                })?;
                (Cow::Borrowed(&rest[..end]), at + end + 1)
            }
            Value::Real => (number(f64::from_le_bytes(self.array(at)?)), at + 8),
            Value::Int16 => (
                integer(i64::from(i16::from_le_bytes(self.array(at)?))),
                at + 2,
            ),
            Value::Int32 => (
                integer(i64::from(i32::from_le_bytes(self.array(at)?))),
                at + 4,
            ),
            Value::Int64 => (integer(i64::from_le_bytes(self.array(at)?)), at + 8),
            Value::Bool => (integer(i64::from(self.array::<1>(at)?[0])), at + 1),
            Value::Chunk => {
                let len = usize::from(self.array::<1>(at)?[0]);
                let chunk = self.take(at + 1, len)?;
                (
                    Cow::Owned(chunk.iter().flat_map(|b| hex(*b)).collect()),
                    at + 1 + len,
                )
            }
        };
        Ok(Some((
            Raw {
                code,
                value,
                at: self.place(at),
            },
            next,
        )))
    }
}

fn number(value: f64) -> Cow<'static, [u8]> {
    // Shortest round-trip form, so the text reads back as the same number.
    Cow::Owned(format!("{value:e}").into_bytes())
}

fn integer(value: i64) -> Cow<'static, [u8]> {
    Cow::Owned(value.to_string().into_bytes())
}

fn hex(byte: u8) -> [u8; 2] {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    [
        DIGITS[usize::from(byte >> 4)],
        DIGITS[usize::from(byte & 15)],
    ]
}

/// The groups of a binary file after its sentinel, which ends `offset` bytes in, up to and
/// including `0 EOF`.
pub(crate) fn raw_tags(bytes: &[u8], offset: usize) -> Result<Vec<Raw<'_>>, ReadError> {
    let reader = Reader {
        bytes,
        offset,
        wide: bytes.starts_with(&[0, 0]),
    };
    let mut tags = Vec::new();
    let mut at = 0;
    while let Some((tag, next)) = reader.group(at)? {
        let eof = tag.code == 0 && tag.value.as_ref() == b"EOF";
        tags.push(tag);
        at = next;
        if eof {
            break;
        }
    }
    Ok(tags)
}
