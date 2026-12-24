//! The size to model from the numbers a drawing prints,
//! exactly.

use std::collections::BTreeMap;

use serde_json::Value;

/// A size chosen from a recorded value.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Size {
    pub nm: i64,
    /// How it was chosen.
    pub basis: &'static str,
    /// The largest the drawing allows, in nm.
    pub largest: i64,
}

/// The size a recorded value stands for; `None` for one that isn't a length.
pub(super) fn chosen(value: &Value) -> Result<Option<Size>, String> {
    let name = value["name"].as_str().unwrap_or_default();
    let unit = match value["unit"].as_str() {
        Some("mm") => 1_000_000,
        Some("inch") => 25_400_000,
        _ => return Ok(None),
    };
    let read = |key: &str| match value[key].as_str() {
        None => Ok(None),
        Some(text) => (scaled(text, unit).map(Some))
            .ok_or_else(|| format!("{name:?} is {text}, which isn't a whole number of nm")),
    };
    let (low, high) = (read("min")?, read("max")?);
    if let (Some(low), Some(high)) = (low, high)
        && low > high
    {
        return Err(format!("{name:?} has a minimum above its maximum"));
    }
    let printed = [
        ("basic", "basic"),
        ("typ", "typical"),
        ("nominal", "nominal"),
    ];
    for (key, basis) in printed {
        if let Some(nm) = read(key)? {
            let largest = high.unwrap_or(nm);
            return Ok(Some(Size { nm, basis, largest }));
        }
    }
    if let (Some(low), Some(high)) = (low, high) {
        // Towards minus infinity, as the scripts do.
        return Ok(Some(Size {
            nm: (low + high).div_euclid(2),
            basis: "midpoint",
            largest: high,
        }));
    }
    // Neither binds the maker, so a limit that is printed holds against them.
    for basis in ["reference", "scaled"] {
        let Some(nm) = read(basis)? else { continue };
        if low.is_some_and(|low| nm < low) || high.is_some_and(|high| nm > high) {
            return Err(format!("the {basis} size of {name:?} is outside its limit"));
        }
        let largest = high.unwrap_or(nm);
        return Ok(Some(Size { nm, basis, largest }));
    }
    match high {
        Some(nm) => Ok(Some(Size {
            nm,
            basis: "maximum",
            largest: nm,
        })),
        None => Err(format!(
            "{name:?} has only a minimum, which needs a decision"
        )),
    }
}

/// What the rows of `dimensions` that are derived from others get wrong: a row has a `from`
/// when it is `derived` and not otherwise, its `nm` is what that works out to, and the sizes
/// it names are other rows of the same list.
pub(super) fn derived_faults(dimensions: &[Value]) -> Vec<String> {
    let name = |d: &Value| d["name"].as_str().unwrap_or_default().to_owned();
    let rows: BTreeMap<String, &Value> = dimensions.iter().map(|d| (name(d), d)).collect();
    (dimensions.iter())
        .filter_map(|d| {
            let name = name(d);
            let has = |field: &str| d.get(field).is_some();
            let is = d["basis"] == "derived";
            if is != has("from") || is && has("value") || !is && has("source") {
                return Some(format!(
                    "the dimension {name} needs a `from` and may have a `source` when its basis \
                     is `derived`, and neither when it isn't"
                ));
            }
            if !is {
                return None;
            }
            let why = match derived(d, &rows) {
                Ok(nm) if d["nm"].as_i64().map(i128::from) == Some(nm) => return None,
                Ok(nm) => format!("is {} nm, but it works out to {nm} nm", d["nm"]),
                Err(why) => why,
            };
            Some(format!("the dimension {name} {why}"))
        })
        .collect()
}

/// The size the row `of` works out to: the sum of its terms, over its divisor, in whole nm
/// towards minus infinity.
fn derived(of: &Value, rows: &BTreeMap<String, &Value>) -> Result<i128, String> {
    let terms = |d: &Value| {
        let terms = d["from"]["terms"].as_array().into_iter().flatten();
        let one = |t: &Value| {
            let name = t["name"].as_str().unwrap_or_default().to_owned();
            (name, t["times"].as_i64().unwrap_or_default())
        };
        terms.map(one).collect::<Vec<_>>()
    };
    let mut sum = 0i128;
    let mut open = Vec::new();
    for (name, times) in terms(of) {
        let row = rows
            .get(&name)
            .ok_or_else(|| format!("is derived from {name:?}, which isn't in its list"))?;
        let nm = i128::from(row["nm"].as_i64().unwrap_or_default());
        sum = (nm.checked_mul(times.into()))
            .and_then(|term| sum.checked_add(term))
            .ok_or("is too large to work out")?;
        open.push(name);
    }
    let mut seen = Vec::new();
    while let Some(name) = open.pop() {
        if of["name"] == *name {
            return Err("is derived from itself".into());
        }
        if let Some(row) = rows.get(&name).filter(|_| !seen.contains(&name)) {
            open.extend(terms(row).into_iter().map(|(name, _)| name));
            seen.push(name);
        }
    }
    let over = of["from"].get("over").and_then(Value::as_i64).unwrap_or(1);
    Ok(sum.div_euclid(i128::from(over.max(1))))
}

/// `text`, a decimal number, times `unit`, when that is a whole number.
fn scaled(text: &str, unit: i64) -> Option<i64> {
    let (sign, digits) = match text.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, text),
    };
    let (whole, part) = digits.split_once('.').unwrap_or((digits, ""));
    let part = part.trim_end_matches('0');
    let number: i128 = format!("{whole}{part}").parse().ok()?;
    let below = 10i128.checked_pow(part.len().try_into().ok()?)?;
    let nm = number.checked_mul(unit.into())?;
    (nm % below == 0).then(|| (sign * (nm / below)).try_into().ok())?
}
