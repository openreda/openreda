//! What tells one orderable Part from another: its Manufacturer and MPN.

/// A Manufacturer and MPN as they are compared, everywhere the same. Manufacturers and
/// distributors take an order in capitals or not, and none gives two devices numbers that
/// differ by that alone, so case is ignored, as are spaces around either. Everything within
/// counts: `EX-1` isn't `EX1`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OrderCode {
    manufacturer: String,
    mpn: String,
}

impl OrderCode {
    pub fn new(manufacturer: &str, mpn: &str) -> OrderCode {
        OrderCode {
            manufacturer: key(manufacturer),
            mpn: key(mpn),
        }
    }

    /// Whether it has both, so that it names one device.
    pub fn is_whole(&self) -> bool {
        !self.manufacturer.is_empty() && !self.mpn.is_empty()
    }
}

/// Whether two MPNs, or two names of a manufacturer, are the same in an [`OrderCode`].
pub fn same_code(a: &str, b: &str) -> bool {
    key(a) == key(b)
}

fn key(text: &str) -> String {
    text.trim().to_lowercase()
}
