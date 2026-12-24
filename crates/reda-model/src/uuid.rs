//! UUIDs: the identity of every persisted object.
//!
//! Written in-house rather than taken from a crate: REDA needs only formatting, parsing and
//! the v4, v5 and v8 bit layouts. Generating them is the job of the engine's injected `IdSource`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A 128-bit identifier, written as a lowercase hyphenated string.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Uuid(u128);

impl Uuid {
    pub const NIL: Uuid = Uuid(0);

    pub const fn from_u128(value: u128) -> Uuid {
        Uuid(value)
    }

    /// Stable derived identity, for example for a child introduced by file migration.
    /// FNV-1a-128 over the parent bytes and the UTF-8 name, with the UUID v8 layout.
    pub fn child(self, name: &str) -> Self {
        let mut hash = 0x6c62272e07bb014262b821756295c58du128;
        for byte in self.0.to_be_bytes().into_iter().chain(name.bytes()) {
            hash ^= u128::from(byte);
            hash = hash.wrapping_mul(0x0000000001000000000000000000013b);
        }
        Self::v8_from_bits(hash)
    }

    /// The version-5 UUID of `name` in this one as its namespace (RFC 9562): the identity
    /// Library scripts give things by name, the same in every language that has UUIDs.
    pub fn named(self, name: &str) -> Uuid {
        let mut bytes = self.0.to_be_bytes().to_vec();
        bytes.extend_from_slice(name.as_bytes());
        let [a, b, c, d, _] = sha1(&bytes).map(u128::from);
        const VERSION_MASK: u128 = 0xf << 76;
        const VARIANT_MASK: u128 = 0x3 << 62;
        let bits = a << 96 | b << 64 | c << 32 | d;
        let bits = (bits & !VERSION_MASK) | (0x5 << 76);
        Uuid((bits & !VARIANT_MASK) | (0x2 << 62))
    }

    pub const fn as_u128(self) -> u128 {
        self.0
    }

    /// A version-4 UUID from 128 bits of entropy: the version and variant bits are forced,
    /// the remaining 122 bits are taken from `bits`.
    pub const fn v4_from_bits(bits: u128) -> Uuid {
        const VERSION_MASK: u128 = 0xf << 76;
        const VARIANT_MASK: u128 = 0x3 << 62;
        let bits = (bits & !VERSION_MASK) | (0x4 << 76);
        Uuid((bits & !VARIANT_MASK) | (0x2 << 62))
    }

    /// A version-8 UUID: an identifier REDA derives from other data, such as a hash, rather
    /// than draws at random. The version and variant bits are forced, the rest taken from
    /// `bits`.
    pub const fn v8_from_bits(bits: u128) -> Uuid {
        const VERSION_MASK: u128 = 0xf << 76;
        const VARIANT_MASK: u128 = 0x3 << 62;
        let bits = (bits & !VERSION_MASK) | (0x8 << 76);
        Uuid((bits & !VARIANT_MASK) | (0x2 << 62))
    }
}

/// SHA-1 (FIPS 180-4), which version-5 UUIDs are defined by. Nothing relies on it being
/// hard to forge.
fn sha1(message: &[u8]) -> [u32; 5] {
    let mut data = message.to_vec();
    data.push(0x80);
    data.resize(data.len().next_multiple_of(64), 0);
    if data.len() - message.len() < 9 {
        data.resize(data.len() + 64, 0);
    }
    let end = data.len() - 8;
    data[end..].copy_from_slice(&(message.len() as u64 * 8).to_be_bytes());
    let mut state = [
        0x6745_2301u32,
        0xefcd_ab89,
        0x98ba_dcfe,
        0x1032_5476,
        0xc3d2_e1f0,
    ];
    for block in data.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (word, four) in w.iter_mut().zip(block.chunks_exact(4)) {
            *word = u32::from_be_bytes([four[0], four[1], four[2], four[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = state;
        for (i, word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..20 => (b & c | !b & d, 0x5a82_7999u32),
                20..40 => (b ^ c ^ d, 0x6ed9_eba1),
                40..60 => (b & c | b & d | c & d, 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6),
            };
            let next = (a.rotate_left(5))
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, next);
        }
        for (s, v) in state.iter_mut().zip([a, b, c, d, e]) {
            *s = s.wrapping_add(v);
        }
    }
    state
}

impl fmt::Display for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hex = format!("{:032x}", self.0);
        write!(
            f,
            "{}-{}-{}-{}-{}",
            &hex[0..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..32]
        )
    }
}

impl fmt::Debug for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// A string that is not a hyphenated 8-4-4-4-12 hex UUID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseUuidError(String);

impl fmt::Display for ParseUuidError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} is not a hyphenated UUID", self.0)
    }
}

impl std::error::Error for ParseUuidError {}

impl FromStr for Uuid {
    type Err = ParseUuidError;

    /// Accepts either case, so hand edits load; writing normalises to lowercase.
    fn from_str(s: &str) -> Result<Uuid, ParseUuidError> {
        let err = || ParseUuidError(s.to_owned());
        let groups: Vec<&str> = s.split('-').collect();
        let lengths: Vec<usize> = groups.iter().map(|g| g.len()).collect();
        if lengths != [8, 4, 4, 4, 12] {
            return Err(err());
        }
        let mut value: u128 = 0;
        for c in groups.concat().chars() {
            value = (value << 4) | u128::from(c.to_digit(16).ok_or_else(err)?);
        }
        Ok(Uuid(value))
    }
}

impl Serialize for Uuid {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl schemars::JsonSchema for Uuid {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Uuid".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({ "type": "string", "format": "uuid" })
    }
}

impl<'de> Deserialize<'de> for Uuid {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Uuid, D::Error> {
        let s = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}
