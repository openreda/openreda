//! The fixed list of formatters: how a
//! value of a Part is written on it. Values are read and written exactly, never rounded; one
//! a code can't write is an error that says why.

use std::collections::BTreeMap;

/// The inputs of a rule, by name.
pub(super) type Inputs = BTreeMap<String, String>;

/// A number, `digits` × 10^`power`, with no zero at the end of its digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Decimal {
    digits: i128,
    power: i32,
}

/// The most digits a value may have: far past any part's, and safe to calculate with.
const MOST_DIGITS: usize = 24;

impl Decimal {
    fn new(mut digits: i128, mut power: i32) -> Decimal {
        while digits != 0 && digits % 10 == 0 {
            digits /= 10;
            power += 1;
        }
        if digits == 0 {
            power = 0;
        }
        Decimal { digits, power }
    }

    /// `text` as a plain decimal number without a sign.
    fn parse(text: &str) -> Option<Decimal> {
        let (whole, part) = match text.split_once('.') {
            Some((_, "")) => return None,
            Some(split) => split,
            None => (text, ""),
        };
        let digits = format!("{whole}{part}");
        let fine = !whole.is_empty()
            && digits.len() <= MOST_DIGITS
            && digits.bytes().all(|b| b.is_ascii_digit());
        fine.then(|| Decimal::new(digits.parse().unwrap_or(0), -(part.len() as i32)))
    }

    fn times_ten_to(self, power: i32) -> Decimal {
        Decimal::new(self.digits, self.power + power)
    }

    /// The whole number it is, if it is one that small.
    fn whole(self) -> Option<i128> {
        let up = u32::try_from(self.power).ok().filter(|p| *p <= 12)?;
        self.digits.checked_mul(10i128.pow(up))
    }

    /// With exactly `places` digits after the point, when that loses nothing.
    fn fixed(self, places: u32) -> Option<String> {
        let all = self.times_ten_to(places as i32);
        let all = match all.whole() {
            Some(all) => all.to_string(),
            None if all.power > 0 => format!("{}{}", all.digits, "0".repeat(all.power as usize)),
            None => return None,
        };
        let places = places as usize;
        let all = format!("{all:0>width$}", width = places + 1);
        let (whole, part) = all.split_at(all.len() - places);
        Some(match part {
            "" => whole.to_owned(),
            part => format!("{whole}.{part}"),
        })
    }

    /// As short as it can be written without a power of ten.
    fn plain(self) -> String {
        let places = u32::try_from(-self.power).unwrap_or(0);
        self.fixed(places).unwrap_or_default()
    }
}

/// The exponent a unit's prefix stands for.
fn prefix(c: &str) -> Option<i32> {
    Some(match c {
        "" => 0,
        "p" => -12,
        "n" => -9,
        "u" | "µ" | "μ" => -6,
        "m" => -3,
        "k" => 3,
        "M" => 6,
        "G" => 9,
        _ => return None,
    })
}

/// `text` in base units: `4.7 µH` in H is 0.0000047.
fn value(text: &str, unit: &str) -> Result<Decimal, String> {
    let read = || {
        let rest = text.strip_suffix(unit)?;
        let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.');
        let (number, rest) = rest.split_at(end.unwrap_or(rest.len()));
        let scale = prefix(rest.strip_prefix(' ').unwrap_or(rest))?;
        Some(Decimal::parse(number)?.times_ten_to(scale))
    };
    read().ok_or_else(|| format!("{text:?} is not a value in {unit}"))
}

fn input<'a>(inputs: &'a Inputs, name: &str) -> Result<&'a str, String> {
    let given = inputs.get(name).map(String::as_str);
    given.ok_or_else(|| format!("it has no input {name:?}"))
}

/// `value` as `count` significant digits and a power of ten, or, below ten to the
/// `count` − 1, with an R for the decimal point.
fn digits(value: Decimal, count: i32) -> Option<String> {
    if value.digits <= 0 {
        return None;
    }
    // How many digits it has before its point; none or fewer for one below 1.
    let before = value.digits.to_string().len() as i32 + value.power;
    if before >= count {
        let power = before - count;
        let base = value.times_ten_to(-power).whole()?;
        return (power <= 9).then(|| format!("{base}{power}"));
    }
    let places = (count - before).clamp(0, count);
    let text = value.fixed(places as u32)?;
    let (whole, part) = text.split_once('.')?;
    Some(format!("{}R{part}", if whole == "0" { "" } else { whole }))
}

/// The two figures and the letter of an EIA-96 code.
fn eia_96(ohms: Decimal) -> Option<String> {
    "ZYXABCDEF".chars().zip(-3..).find_map(|(letter, power)| {
        let base = ohms.times_ten_to(-power).whole()?;
        let step = |i: i32| (100.0 * 10f64.powf(f64::from(i) / 96.0)).round() as i128;
        let i = (0..96).find(|i| step(*i) == base)?;
        Some(format!("{:02}{letter}", i + 1))
    })
}

const COLOURS: [&str; 10] = [
    "black", "brown", "red", "orange", "yellow", "green", "blue", "violet", "grey", "white",
];

/// The colour of a tolerance in %.
fn tolerance(percent: &str) -> Option<&'static str> {
    Some(match percent {
        "1" => "brown",
        "2" => "red",
        "0.5" => "green",
        "0.25" => "blue",
        "0.1" => "violet",
        "5" => "gold",
        "10" => "silver",
        _ => return None,
    })
}

/// The colour bands of a resistor, in reading order.
pub(super) fn bands(inputs: &Inputs) -> Result<Vec<String>, String> {
    let count = input(inputs, "count")?;
    let figures = match count {
        "4" => 2,
        "5" | "6" => 3,
        _ => return Err(format!("{count:?} is not 4, 5 or 6 bands")),
    };
    let text = input(inputs, "value")?;
    let ohms = value(text, "Ω")?;
    let cannot = || format!("{text:?} can't be written exactly in {count} bands");
    let (base, power) = (-2..10)
        .find_map(|power| {
            let base = ohms.times_ten_to(-power).whole()?.to_string();
            (base.len() == figures && ohms.digits > 0).then_some((base, power))
        })
        .ok_or_else(cannot)?;
    let mut out: Vec<String> = (base.bytes())
        .map(|b| COLOURS[usize::from(b - b'0')].to_owned())
        .collect();
    out.push(match power {
        -2 => "silver".into(),
        -1 => "gold".into(),
        power => COLOURS[power as usize].into(),
    });
    let given = input(inputs, "tolerance")?;
    let percent = value(given.trim_start().trim_start_matches('±'), "%")?.plain();
    let colour = tolerance(&percent);
    out.push((colour.ok_or_else(|| format!("the tolerance {given:?} has no colour"))?).into());
    if count == "6" {
        out.push(input(inputs, "tempco")?.to_owned());
    }
    Ok(out)
}

/// `inputs` written by the formatter `kind`, all but `lookup` and `bands`.
pub(super) fn text(kind: &str, inputs: &Inputs) -> Result<String, String> {
    if kind == "text" {
        return match input(inputs, "text")? {
            "" => Err("its text is empty; a rule for a blank says `blank`".into()),
            text => Ok(text.to_owned()),
        };
    }
    let given = input(inputs, "value")?;
    let code = |unit: &str, scale: i32, count: i32, name: &str| {
        let read = value(given, unit)?.times_ten_to(scale);
        digits(read, count).ok_or_else(|| format!("{given:?} can't be written as a {name}"))
    };
    match kind {
        "chip-code-3" => code("Ω", 0, 2, "three-digit code"),
        "chip-code-4" => code("Ω", 0, 3, "four-digit code"),
        "eia-96" => {
            eia_96(value(given, "Ω")?).ok_or_else(|| format!("{given:?} is not an EIA-96 value"))
        }
        "capacitance-uf" => Ok(value(given, "F")?.times_ten_to(6).plain()),
        "capacitance-code" => code("F", 12, 2, "capacitance code"),
        "inductance-code" => code("H", 6, 2, "inductance code"),
        "rating" => {
            let unit = input(inputs, "unit")?;
            Ok(format!("{}{unit}", value(given, unit)?.plain()))
        }
        "frequency" => {
            let unit = input(inputs, "unit")?;
            let scale = unit.strip_suffix("Hz").and_then(prefix);
            let scale = scale.ok_or_else(|| format!("{unit:?} is not a unit of frequency"))?;
            let places = input(inputs, "digits")?;
            let digits: Option<u32> = places.parse().ok().filter(|d| *d <= 9);
            let digits = digits.ok_or_else(|| format!("{places:?} is not 0 to 9 digits"))?;
            let read = value(given, "Hz")?.times_ten_to(-scale);
            (read.fixed(digits))
                .ok_or_else(|| format!("{given:?} isn't exact at {digits} digits of {unit}"))
        }
        other => Err(format!("this version of REDA has no formatter {other:?}")),
    }
}
