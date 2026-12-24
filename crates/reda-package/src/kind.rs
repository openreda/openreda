//! What a material can be made of: the
//! one list of `kind`s. It says nothing about how a material is drawn. Kinds are only added,
//! never renamed or taken out, so that every package keeps its meaning.

/// The kinds of each group.
const GROUPS: &[(&str, &[&str])] = &[
    (
        "metal",
        &[
            "alloy-42",
            "aluminium",
            "beryllium-copper",
            "brass",
            "bronze",
            "chrome-plate",
            "copper",
            "copper-alloy",
            "gold",
            "gold-plate",
            "iron-powder",
            "kovar",
            "magnet-alloy",
            "manganin",
            "metal",
            "nickel",
            "nickel-palladium-gold-plate",
            "nickel-plate",
            "nickel-silver",
            "phosphor-bronze",
            "silver",
            "silver-plate",
            "solder",
            "stainless-steel",
            "steel",
            "tantalum",
            "tin",
            "tin-plate",
            "tungsten",
            "zinc-alloy",
            "zinc-plate",
        ],
    ),
    (
        "plastic",
        &[
            "abs",
            "acrylic",
            "epoxy",
            "lcp",
            "mould-compound",
            "nylon",
            "pbt",
            "peek",
            "pet",
            "phenolic",
            "plastic",
            "polycarbonate",
            "polyethylene",
            "polyimide",
            "polypropylene",
            "polyurethane",
            "pom",
            "ppa",
            "pps",
            "ptfe",
            "pvc",
        ],
    ),
    (
        "rubber",
        &["epdm", "neoprene", "nitrile-rubber", "rubber", "silicone"],
    ),
    (
        "ceramic",
        &[
            "alumina",
            "aluminium-nitride",
            "barium-titanate",
            "ceramic",
            "ferrite",
            "ltcc",
            "steatite",
            "zinc-oxide",
            "zirconia",
        ],
    ),
    (
        "glass",
        &[
            "borosilicate-glass",
            "glass",
            "quartz",
            "sapphire",
            "soda-lime-glass",
        ],
    ),
    (
        "semiconductor",
        &[
            "gallium-arsenide",
            "gallium-nitride",
            "silicon",
            "silicon-carbide",
        ],
    ),
    (
        "laminate",
        &[
            "bt-laminate",
            "fr4",
            "laminate",
            "paper-phenolic",
            "solder-mask",
        ],
    ),
    (
        "ink",
        &[
            "black-ink",
            "ink",
            "lacquer",
            "laser-mark",
            "paint",
            "silver-ink",
            "white-ink",
        ],
    ),
    ("other", &["adhesive", "graphite", "paper"]),
];

/// Every kind and its group, group by group.
pub fn all() -> impl Iterator<Item = (&'static str, &'static str)> {
    (GROUPS.iter()).flat_map(|(group, kinds)| kinds.iter().map(|kind| (*kind, *group)))
}

/// The group of `kind`, such as `metal` for `tin-plate`; `None` for one that isn't known.
pub fn group(kind: &str) -> Option<&'static str> {
    all()
        .find(|(known, _)| *known == kind)
        .map(|(_, group)| group)
}

/// Why `kind` can't be used, with the names nearest to it; `None` when it can.
pub fn unknown(kind: &str) -> Option<String> {
    if group(kind).is_some() {
        return None;
    }
    // One that shares a word, such as `glass` with `glass-bead`, before one that is only
    // spelt somewhat like it.
    let words = |name: &str| name.split('-').map(str::to_owned).collect::<Vec<_>>();
    let own = words(kind);
    let shared = |name: &str| words(name).iter().filter(|w| own.contains(w)).count();
    let mut near: Vec<&str> = all().map(|(name, _)| name).collect();
    near.sort_by_key(|name| {
        let apart = apart(kind, name);
        (apart > 2, std::cmp::Reverse(shared(name)), apart, *name)
    });
    near.truncate(3);
    Some(format!(
        "{kind:?} isn't a kind of material REDA knows; the nearest are {}",
        near.join(", ")
    ))
}

/// How many letters have to be added, taken out or changed to make `a` into `b`.
fn apart(a: &str, b: &str) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.bytes().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, y) in b.bytes().enumerate() {
            let change = corner + usize::from(x != y);
            corner = row[j + 1];
            row[j + 1] = change.min(row[j] + 1).min(corner + 1);
        }
    }
    row[b.len()]
}
