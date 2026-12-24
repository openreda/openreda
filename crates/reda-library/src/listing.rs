//! The Parts of a Library collection, as lists and searches need them: every name, field,
//! Symbol and Footprint, without one Part or Model read.
//!
//! The file holds [`Page`]s of some hundred Parts each, by name, and a small [`Summary`] of
//! each page. A [`Listing`] keeps the summaries, which say where a word can't be, and reads
//! a page only when one of its Parts may match or is shown. So opening a Library and most
//! searches cost what they find, not what there is: it may hold a million Parts.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use reda_model::{ComponentType, Fields, Part, PinMap, Uuid};
use serde::{Deserialize, Serialize};

use crate::scan::ElementKind;
use crate::search::{SearchQuery, Token, searchable};
use crate::work;

/// The format of a [`Page`] and an [`ElementPage`].
const FORMAT: u32 = 1;

/// How many built-in fields there are.
const BUILT_IN: usize = Fields::BUILT_IN.len();

/// How many Parts a page may have: a place in one is 16 bits.
const ROWS: usize = 1 << 16;

/// Some Parts, by name and then UUID. Texts, UUIDs and lists of field names are held once
/// each and named by their place.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    format: u32,
    /// The names of free-form fields, in the order Parts have them.
    names: Vec<Vec<u32>>,
    parts: Vec<Row>,
    texts: Vec<String>,
    uuids: Vec<Uuid>,
}

/// One Part: its UUID, name, kind, Symbol, Footprints, built-in fields, the names of its
/// free-form ones and their values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Row(
    Uuid,
    u32,
    u8,
    Option<u32>,
    Vec<u32>,
    [u32; BUILT_IN],
    u32,
    Vec<u32>,
);

/// Some Symbols and Footprints, by UUID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElementPage {
    format: u32,
    pub elements: Vec<(Uuid, ElementKind, String)>,
}

impl ElementPage {
    pub fn of(elements: Vec<(Uuid, ElementKind, String)>) -> ElementPage {
        ElementPage {
            format: FORMAT,
            elements,
        }
    }

    /// The page in `bytes`.
    pub fn read(bytes: &[u8]) -> Result<ElementPage, String> {
        let page: ElementPage = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        match page.format {
            FORMAT => Ok(page),
            other => Err(format!("it is format {other}")),
        }
    }
}

/// The kind of a Part and whether it goes in the BOM and the CPL, in one number.
fn kind_of(part: &Part) -> u8 {
    place_of(part.component_type) | u8::from(part.in_bom) << 2 | u8::from(part.in_cpl) << 3
}

/// Values held once each, by their place in the order they came.
struct Once<T> {
    all: Vec<T>,
    places: HashMap<T, u32>,
}

impl<T: Clone + Eq + std::hash::Hash> Once<T> {
    fn new() -> Once<T> {
        Once {
            all: Vec::new(),
            places: HashMap::new(),
        }
    }

    fn at(&mut self, value: T) -> u32 {
        if let Some(place) = self.places.get(&value) {
            return *place;
        }
        let place = self.all.len() as u32;
        self.all.push(value.clone());
        self.places.insert(value, place);
        place
    }
}

impl Page {
    /// The page of `parts`, which come by name and then UUID.
    pub fn of<'a>(parts: impl IntoIterator<Item = &'a Part>) -> Page {
        let (mut texts, mut uuids, mut names) = (Once::new(), Once::new(), Once::new());
        let rows = parts.into_iter().map(|part| {
            let fields = &part.fields;
            let named = fields.custom.iter().map(|f| texts.at(f.name.clone()));
            let named = names.at(named.collect::<Vec<u32>>());
            Row(
                part.uuid,
                texts.at(part.name.clone()),
                kind_of(part),
                part.symbol.map(|s| uuids.at(s)),
                part.footprints.iter().map(|f| uuids.at(*f)).collect(),
                Fields::BUILT_IN.map(|name| texts.at(fields.get(name).to_owned())),
                named,
                (fields.custom.iter())
                    .map(|f| texts.at(f.value.clone()))
                    .collect(),
            )
        });
        let parts = rows.collect();
        Page {
            format: FORMAT,
            names: names.all,
            parts,
            texts: texts.all,
            uuids: uuids.all,
        }
    }

    /// The page in `bytes`, every place it names checked.
    pub fn read(bytes: &[u8]) -> Result<Page, String> {
        let page: Page = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if page.format != FORMAT {
            return Err(format!("it is format {}", page.format));
        }
        let text = |i: &u32| (*i as usize) < page.texts.len();
        let uuid = |i: &u32| (*i as usize) < page.uuids.len();
        let sound = |row: &Row| {
            let Row(_, name, kind, symbol, footprints, built_in, names, values) = row;
            let named = page.names.get(*names as usize);
            text(name)
                && usize::from(kind & 3) < ComponentType::ALL.len()
                && *kind < 16
                && symbol.iter().chain(footprints).all(uuid)
                && built_in.iter().chain(values).all(text)
                && named.is_some_and(|n| n.len() == values.len() && n.iter().all(text))
        };
        let own = |row: &Row| (page.texts.get(row.1 as usize), row.0);
        let sorted = || page.parts.is_sorted_by(|a, b| own(a) < own(b));
        match page.parts.len() <= ROWS && page.parts.iter().all(sound) && sorted() {
            true => Ok(page),
            false => Err("one of its rows makes no sense".into()),
        }
    }

    pub fn len(&self) -> usize {
        self.parts.len()
    }

    /// The names and field values that every Part has, [`searchable`] and in order.
    fn common(&self) -> Vec<String> {
        let texts = |row: &Row| -> BTreeSet<u32> {
            let fields = row.5.iter().chain(&row.7);
            fields.copied().chain([row.1]).collect()
        };
        let mut rows = self.parts.iter().map(texts);
        let mut common = rows.next().unwrap_or_default();
        for own in rows {
            common.retain(|text| own.contains(text));
        }
        let common = common
            .into_iter()
            .map(|i| searchable(&self.texts[i as usize]));
        let common: BTreeSet<String> = common.filter(|text| !text.is_empty()).collect();
        common.into_iter().collect()
    }

    /// What it says of each Part. The rest of a Part isn't there.
    pub fn whole(&self) -> Vec<Part> {
        let text = |i: &u32| self.texts[*i as usize].clone();
        let uuid = |i: &u32| self.uuids[*i as usize];
        let part = |row: &Row| {
            let Row(id, name, kind, symbol, footprints, built_in, names, values) = row;
            let mut fields = Fields::default();
            for (name, value) in Fields::BUILT_IN.iter().zip(built_in) {
                fields.set(name, &text(value));
            }
            let custom = self.names[*names as usize].iter().zip(values);
            fields.custom = custom
                .map(|(name, value)| reda_model::Field {
                    name: text(name),
                    value: text(value),
                })
                .collect();
            Part {
                uuid: *id,
                name: text(name),
                component_type: ComponentType::ALL[usize::from(kind & 3)],
                in_bom: kind & 4 != 0,
                in_cpl: kind & 8 != 0,
                symbol: symbol.as_ref().map(uuid),
                footprints: footprints.iter().map(uuid).collect(),
                fields,
                pin_map: PinMap::default(),
                provenance: None,
                appearance: None,
            }
        };
        self.parts.iter().map(part).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }
}

/// Where a page of Parts ends: after so many, or this much of it.
pub const PAGE: usize = 1000;

/// Splits Parts, which come by name and then UUID with how much of a page each takes, into
/// pages of at most [`PAGE`] with at most `limit`. Beside that only the UUID of a Part
/// decides whether a page starts with it, about every 400th does. So one that comes, goes or
/// changes touches the page it is in and leaves the others as they are.
pub fn paged(parts: impl IntoIterator<Item = (Uuid, u64)>, limit: u64) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut size = 0;
    for (i, (id, own)) in parts.into_iter().enumerate() {
        size += own;
        match out.last_mut() {
            Some(last)
                if last.len() < PAGE
                    && size <= limit
                    && !mixed(id.as_u128()).is_multiple_of(400) =>
            {
                last.end = i + 1;
            }
            _ => {
                out.push(i..i + 1);
                size = own;
            }
        }
    }
    out
}

/// A number whose every bit depends on all of `value` (SplitMix64's last step).
fn mixed(value: u128) -> u64 {
    let step = |x: u64| {
        let x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let x = (x ^ x >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let x = (x ^ x >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ x >> 31
    };
    step(step((value >> 64) as u64) ^ value as u64)
}

/// How many bytes the marks of a summary take.
const MARKS: usize = 2048;

/// What a page may hold, in short: marks for every one, two and three characters in a row
/// in its texts and for every Symbol and Footprint. One that isn't marked isn't there.
#[derive(Clone, PartialEq, Eq)]
struct Marks(Box<[u8; MARKS]>);

impl std::fmt::Debug for Marks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let set: u32 = self.0.iter().map(|b| b.count_ones()).sum();
        write!(f, "Marks({set} set)")
    }
}

/// The number that some characters in a row are marked by.
fn letters(some: &[char]) -> u128 {
    some.iter().fold(1, |all, c| all << 21 | u128::from(*c))
}

impl Marks {
    fn places(value: u128) -> [usize; 2] {
        let mixed = mixed(value);
        [mixed, mixed >> 32].map(|m| m as u32 as usize % (8 * MARKS))
    }

    fn set(&mut self, value: u128) {
        for place in Marks::places(value) {
            self.0[place / 8] |= 1 << (place % 8);
        }
    }

    fn has(&self, places: [usize; 2]) -> bool {
        let is_set = |place: &usize| self.0[place / 8] >> (place % 8) & 1 == 1;
        places.iter().all(is_set)
    }

    fn text(&mut self, text: &str) {
        let text: Vec<char> = searchable(text).chars().collect();
        for many in 1..=3 {
            text.windows(many).for_each(|some| self.set(letters(some)));
        }
    }

    /// Where the marks are that a page with `token` has.
    fn of(token: &Token) -> Vec<[usize; 2]> {
        let mut out = Vec::new();
        for piece in &token.pieces {
            let piece: Vec<char> = piece.chars().collect();
            if !piece.is_empty() {
                let windows = piece.windows(piece.len().min(3));
                out.extend(windows.map(|some| Marks::places(letters(some))));
            }
        }
        out
    }
}

/// What a listing keeps of a page without reading it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    /// How many Parts there are of each [`ComponentType`] without a Symbol, and then with.
    kinds: [u32; 2 * KINDS],
    marks: Marks,
    /// The name and the UUID of its first Part.
    first: (String, Uuid),
    /// The names and field values that every Part of it has, [`searchable`]. A word that is
    /// in one of them takes all of the page.
    common: Vec<String>,
}

const KINDS: usize = ComponentType::ALL.len();

/// How long a summary is before the first Part's name and the texts all Parts have.
const FIXED: usize = 4 * 2 * KINDS + MARKS + 16;

impl Summary {
    pub fn of(page: &Page) -> Summary {
        let mut out = Summary {
            kinds: [0; 2 * KINDS],
            marks: Marks(Box::new([0; MARKS])),
            first: page.parts.first().map_or_else(
                || (String::new(), Uuid::from_u128(0)),
                |row| (page.texts[row.1 as usize].clone(), row.0),
            ),
            common: page.common(),
        };
        for row in &page.parts {
            out.kinds[usize::from(row.2 & 3) + KINDS * usize::from(row.3.is_some())] += 1;
        }
        page.texts.iter().for_each(|text| out.marks.text(text));
        page.uuids.iter().for_each(|id| out.marks.set(id.as_u128()));
        out
    }

    /// Its bytes: the counts, each in four, the marks, the UUID, and the name and the common
    /// texts as JSON.
    pub fn write(&self) -> Vec<u8> {
        let mut out: Vec<u8> = self.kinds.iter().flat_map(|n| n.to_le_bytes()).collect();
        out.extend(&self.marks.0[..]);
        out.extend(self.first.1.as_u128().to_be_bytes());
        out.extend(
            serde_json::json!([self.first.0, self.common])
                .to_string()
                .bytes(),
        );
        out
    }

    pub fn read(bytes: &[u8]) -> Result<Summary, String> {
        let short = || "it is too short".to_owned();
        let (fixed, texts) = bytes.split_at_checked(FIXED).ok_or_else(short)?;
        let (kinds, rest) = fixed.split_at(4 * 2 * KINDS);
        let (marks, id) = rest.split_at(MARKS);
        let kinds: [u32; 2 * KINDS] =
            std::array::from_fn(|i| u32::from_le_bytes(std::array::from_fn(|b| kinds[4 * i + b])));
        let count: u64 = kinds.iter().map(|n| u64::from(*n)).sum();
        if count == 0 || count > ROWS as u64 {
            return Err(format!("it says that a page has {count} Parts"));
        }
        let (name, common): (String, Vec<String>) =
            serde_json::from_slice(texts).map_err(|e| e.to_string())?;
        Ok(Summary {
            kinds,
            marks: Marks(Box::new(std::array::from_fn(|i| marks[i]))),
            first: (
                name,
                Uuid::from_u128(u128::from_be_bytes(std::array::from_fn(|i| id[i]))),
            ),
            common,
        })
    }

    pub fn len(&self) -> usize {
        self.kinds.iter().map(|n| *n as usize).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether every Part of the page matches `token`, as far as that is known here.
    fn all_match(&self, token: &Token) -> bool {
        token.field.is_none()
            && (token.pieces.iter().all(String::is_empty)
                || self
                    .common
                    .iter()
                    .any(|text| token.matches_searchable(text)))
    }

    /// How many of its Parts a search takes that asks for no word.
    fn of_kind(&self, query: &SearchQuery) -> usize {
        let kind = query.component_type.map(place_of);
        let asked = |i: &usize| {
            kind.is_none_or(|k| usize::from(k) == i % KINDS) && (!query.placeable || *i >= KINDS)
        };
        let own = (0..2 * KINDS).filter(asked);
        own.map(|i| self.kinds[i] as usize).sum()
    }
}

/// The place of a kind of Part among all of them.
fn place_of(kind: ComponentType) -> u8 {
    let place = ComponentType::ALL.iter().position(|a| *a == kind);
    place.unwrap_or_default() as u8
}

/// Texts in one string, each after the other with a line break between.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Pool {
    all: String,
    /// Where each ends.
    ends: Vec<u32>,
}

impl Pool {
    fn push(&mut self, text: &str) -> Result<(), String> {
        self.all.push_str(text);
        let end = u32::try_from(self.all.len()).map_err(|_| "it has over 4 GB of text")?;
        self.ends.push(end);
        self.all.push('\n');
        Ok(())
    }

    fn shrink(&mut self) {
        self.all.shrink_to_fit();
        self.ends.shrink_to_fit();
    }

    fn start(&self, i: usize) -> usize {
        match i {
            0 => 0,
            _ => self.ends[i - 1] as usize + 1,
        }
    }

    fn get(&self, i: u32) -> &str {
        &self.all[self.start(i as usize)..self.ends[i as usize] as usize]
    }

    /// Which texts, all [`searchable`], `token` matches.
    fn matching(&self, token: &Token) -> Vec<bool> {
        let mut out = vec![false; self.ends.len()];
        // A piece holds no white space, so it never reaches over the end of a text.
        let Some(first) = token.pieces.iter().find(|p| !p.is_empty()) else {
            out.fill(true);
            return out;
        };
        let several = token.pieces.iter().filter(|p| !p.is_empty()).count() > 1;
        let mut i = 0;
        let mut from = 0;
        while let Some(at) = self.all[from..].find(first.as_str()) {
            let at = from + at;
            while (self.ends[i] as usize) < at {
                i += 1;
            }
            out[i] = !several || token.matches_searchable(self.get(i as u32));
            // On to the next text.
            from = self.ends[i] as usize + 1;
        }
        out
    }
}

/// A page in memory: its Parts by name and then UUID, and its texts as they are searched too.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sheet {
    texts: Pool,
    lower: Pool,
    uuids: Vec<Uuid>,
    /// The names of free-form fields.
    names: Vec<Vec<u32>>,
    ids: Vec<Uuid>,
    part_names: Vec<u32>,
    kinds: Vec<u8>,
    /// One more than the Symbol's place in `uuids`, or 0.
    symbols: Vec<u32>,
    footprints: Vec<u32>,
    /// Where the Footprints of each end.
    footprint_ends: Vec<u32>,
    row_names: Vec<u32>,
    /// The built-in fields and the free-form ones of each.
    values: Vec<u32>,
    value_ends: Vec<u32>,
}

impl Sheet {
    fn new(page: Page) -> Result<Sheet, String> {
        let mut out = Sheet {
            names: page.names,
            uuids: page.uuids,
            ..Sheet::default()
        };
        for text in &page.texts {
            out.texts.push(text)?;
            out.lower.push(&searchable(text))?;
        }
        let place = |n: usize| u32::try_from(n).map_err(|_| "it has too many fields".to_owned());
        for row in page.parts {
            let Row(id, name, kind, symbol, footprints, built_in, named, values) = row;
            out.ids.push(id);
            out.part_names.push(name);
            out.kinds.push(kind);
            out.symbols.push(symbol.map_or(0, |s| s + 1));
            out.footprints.extend(footprints);
            out.footprint_ends.push(place(out.footprints.len())?);
            out.row_names.push(named);
            out.values.extend(built_in);
            out.values.extend(values);
            out.value_ends.push(place(out.values.len())?);
        }
        out.texts.shrink();
        out.lower.shrink();
        out.values.shrink_to_fit();
        out.footprints.shrink_to_fit();
        Ok(out)
    }

    /// About how much memory it takes.
    fn size(&self) -> usize {
        let numbers = self.values.len()
            + self.footprints.len()
            + 6 * self.ids.len()
            + 2 * self.texts.ends.len();
        self.texts.all.len()
            + self.lower.all.len()
            + 4 * numbers
            + 16 * (self.uuids.len() + self.ids.len())
    }

    /// The Parts that match `query`, whatever Library it asks for.
    fn search(&self, query: &SearchQuery, tokens: &[Token]) -> Vec<u16> {
        let wanted: Vec<Wanted> = tokens.iter().map(|t| Wanted::of(self, t)).collect();
        let kind = query.component_type.map(place_of);
        (0..self.ids.len())
            .filter(|i| kind.is_none_or(|k| self.kinds[*i] & 3 == k))
            .filter(|i| !query.placeable || self.symbols[*i] != 0)
            .filter(|i| wanted.iter().all(|w| w.takes(self, *i)))
            .map(|i| i as u16)
            .collect()
    }

    fn key(&self, i: usize) -> (&str, Uuid) {
        (self.texts.get(self.part_names[i]), self.ids[i])
    }

    /// How many of its Parts come before one with this name and UUID, and whether it is
    /// there itself.
    fn place(&self, key: (&str, Uuid)) -> Result<usize, usize> {
        let (mut from, mut to) = (0, self.ids.len());
        while from < to {
            let middle = from.midpoint(to);
            match self.key(middle).cmp(&key) {
                std::cmp::Ordering::Less => from = middle + 1,
                std::cmp::Ordering::Equal => return Ok(middle),
                std::cmp::Ordering::Greater => to = middle,
            }
        }
        Err(from)
    }

    fn uses(&self, i: usize, element: Uuid) -> bool {
        let row = PartRow::Listed(self, i as u32);
        row.symbol() == Some(element) || row.has_footprint(element)
    }

    fn values_of(&self, i: usize) -> &[u32] {
        let start = if i == 0 { 0 } else { self.value_ends[i - 1] };
        &self.values[start as usize..self.value_ends[i] as usize]
    }

    fn footprints_of(&self, i: usize) -> &[u32] {
        let start = if i == 0 {
            0
        } else {
            self.footprint_ends[i - 1]
        };
        &self.footprints[start as usize..self.footprint_ends[i] as usize]
    }

    fn is_blank(&self, text: u32) -> bool {
        self.texts.get(text).is_empty()
    }
}

/// How much memory a search may fill with pages it read, for the next one. Those that are
/// shown stay beside it.
const KEPT: usize = 256 << 20;

/// Reads one page. `None` when it can't be read, which is reported where it was tried.
pub type Load<'a> = &'a (dyn Fn(usize) -> Option<Page> + Sync);

/// Every Part of a Library collection, by name and then UUID, page by page, with its
/// Symbols and Footprints by name.
#[derive(Debug, Default)]
pub struct Listing {
    pages: Vec<Summary>,
    sheets: Vec<OnceLock<Box<Sheet>>>,
    /// How much memory the sheets take that a search left here.
    kept: AtomicUsize,
    elements: Vec<(Uuid, ElementKind, String)>,
}

/// Some Parts of a [`Listing`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Rows {
    pages: Vec<Taken>,
    /// How many there are up to the end of each page.
    ends: Vec<usize>,
}

/// The page and row where a Part is, or in `Err` where it would be.
pub(crate) type Place = Result<(usize, usize), (usize, usize)>;

/// Which Parts of a page.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Taken {
    All(usize),
    Some(Box<[u16]>),
}

impl Taken {
    fn len(&self) -> usize {
        match self {
            Taken::All(count) => *count,
            Taken::Some(rows) => rows.len(),
        }
    }

    /// How many come before row `row`.
    fn before(&self, row: usize) -> usize {
        match self {
            Taken::All(count) => row.min(*count),
            Taken::Some(rows) => rows.partition_point(|r| usize::from(*r) < row),
        }
    }

    fn without(self, out: &[usize]) -> Taken {
        let left = |r: &u16| !out.contains(&usize::from(*r));
        match self {
            Taken::All(count) => (0..count).map(|r| r as u16).filter(left).collect(),
            Taken::Some(rows) => rows.into_iter().filter(left).collect(),
        }
    }
}

impl FromIterator<u16> for Taken {
    fn from_iter<T: IntoIterator<Item = u16>>(rows: T) -> Taken {
        Taken::Some(rows.into_iter().collect())
    }
}

impl Rows {
    fn new(pages: Vec<Taken>) -> Rows {
        let mut end = 0;
        let ends = pages.iter().map(|page| {
            end += page.len();
            end
        });
        Rows {
            ends: ends.collect(),
            pages,
        }
    }

    pub fn len(&self) -> usize {
        self.ends.last().copied().unwrap_or(0)
    }

    /// The page and row of the one at `i`.
    fn at(&self, i: usize) -> Option<(usize, usize)> {
        let page = self.ends.partition_point(|end| *end <= i);
        let from = if page == 0 { 0 } else { self.ends[page - 1] };
        match self.pages.get(page)? {
            Taken::All(_) => Some((page, i - from)),
            Taken::Some(rows) => Some((page, usize::from(rows[i - from]))),
        }
    }

    /// How many come before a place in the listing: a page, and a row there.
    fn before(&self, (page, row): (usize, usize)) -> usize {
        let from = if page == 0 { 0 } else { self.ends[page - 1] };
        from + self.pages.get(page).map_or(0, |taken| taken.before(row))
    }

    /// Takes the Parts at these places out.
    pub fn without(mut self, places: impl IntoIterator<Item = (usize, usize)>) -> Rows {
        let mut out: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (page, row) in places {
            out.entry(page).or_default().push(row);
        }
        if out.is_empty() {
            return self;
        }
        for (page, rows) in out {
            let taken = std::mem::replace(&mut self.pages[page], Taken::All(0));
            self.pages[page] = taken.without(&rows);
        }
        Rows::new(self.pages)
    }
}

/// A sheet a search reads: one that stays, or one only for now.
enum Read<'a> {
    Kept(&'a Sheet),
    Now(Box<Sheet>),
}

impl std::ops::Deref for Read<'_> {
    type Target = Sheet;

    fn deref(&self) -> &Sheet {
        match self {
            Read::Kept(sheet) => sheet,
            Read::Now(sheet) => sheet,
        }
    }
}

impl Listing {
    /// The listing of the pages with these summaries, in their order, and `elements`.
    pub fn new(pages: Vec<Summary>, elements: impl IntoIterator<Item = ElementPage>) -> Listing {
        let mut elements: Vec<(Uuid, ElementKind, String)> =
            elements.into_iter().flat_map(|p| p.elements).collect();
        elements.sort_by(|a, b| (a.1, &a.2, a.0).cmp(&(b.1, &b.2, b.0)));
        Listing {
            sheets: pages.iter().map(|_| OnceLock::new()).collect(),
            pages,
            kept: AtomicUsize::new(0),
            elements,
        }
    }

    pub fn len(&self) -> usize {
        self.pages.iter().map(Summary::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }

    /// How many pages were read and stay in memory.
    pub fn pages_kept(&self) -> usize {
        self.sheets.iter().filter(|s| s.get().is_some()).count()
    }

    /// The Symbols and then the Footprints, by name and then UUID.
    pub fn elements(&self) -> impl Iterator<Item = (Uuid, ElementKind, &str)> {
        self.elements
            .iter()
            .map(|(id, kind, name)| (*id, *kind, name.as_str()))
    }

    /// Page `i` from the file; one without a Part when it can't be read.
    fn load(&self, i: usize, load: Load<'_>) -> Box<Sheet> {
        let sheet = load(i).and_then(|page| Sheet::new(page).ok());
        // What the summary counted is what there is, or a place would lead nowhere.
        let sheet = sheet.filter(|s| s.ids.len() == self.pages[i].len());
        Box::new(sheet.unwrap_or_default())
    }

    /// Page `i`, which stays.
    fn sheet(&self, i: usize, load: Load<'_>) -> &Sheet {
        self.sheets[i].get_or_init(|| self.load(i, load))
    }

    /// Page `i`, which stays while there is room.
    fn read(&self, i: usize, load: Load<'_>) -> Read<'_> {
        if let Some(sheet) = self.sheets[i].get() {
            return Read::Kept(sheet);
        }
        let sheet = self.load(i, load);
        let size = sheet.size();
        if self.kept.fetch_add(size, Ordering::Relaxed) + size > KEPT {
            self.kept.fetch_sub(size, Ordering::Relaxed);
            return Read::Now(sheet);
        }
        Read::Kept(self.sheets[i].get_or_init(|| sheet))
    }

    /// The Parts that match `query`, whatever Library it asks for.
    pub(crate) fn search(&self, query: &SearchQuery, tokens: &[Token], load: Load<'_>) -> Rows {
        let marks: Vec<[usize; 2]> = tokens.iter().flat_map(Marks::of).collect();
        self.pick(
            load,
            |i| {
                let page = &self.pages[i];
                let own = page.of_kind(query);
                if own == 0 || !marks.iter().all(|m| page.marks.has(*m)) {
                    Some(Taken::All(0))
                } else if own == page.len() && tokens.iter().all(|t| page.all_match(t)) {
                    Some(Taken::All(own))
                } else {
                    None
                }
            },
            |sheet| sheet.search(query, tokens).into_iter().collect(),
        )
    }

    /// The Parts whose Symbol, or one of whose Footprints, is `element`.
    pub(crate) fn using(&self, element: Uuid, load: Load<'_>) -> Rows {
        let mark = Marks::places(element.as_u128());
        self.pick(
            load,
            |i| (!self.pages[i].marks.has(mark)).then_some(Taken::All(0)),
            |sheet| {
                let own = (0..sheet.ids.len()).filter(|r| sheet.uses(*r, element));
                own.map(|r| r as u16).collect()
            },
        )
    }

    /// The Parts that `known` says of each page by its place, and `find` where it can't.
    fn pick(
        &self,
        load: Load<'_>,
        known: impl Fn(usize) -> Option<Taken>,
        find: impl Fn(&Sheet) -> Taken + Sync,
    ) -> Rows {
        let mut taken: Vec<Option<Taken>> = (0..self.pages.len()).map(known).collect();
        let open: Vec<usize> = (0..taken.len()).filter(|i| taken[*i].is_none()).collect();
        let found = work::each(&open, |i| find(&self.read(*i, load)));
        for (i, found) in open.into_iter().zip(found) {
            taken[i] = Some(found);
        }
        Rows::new(taken.into_iter().flatten().collect())
    }

    /// The Part at `i` of `rows`. `None` when its page can't be read.
    pub(crate) fn row(&self, rows: &Rows, i: usize, load: Load<'_>) -> Option<PartRow<'_>> {
        let (page, row) = rows.at(i)?;
        let sheet = self.sheet(page, load);
        (row < sheet.ids.len()).then_some(PartRow::Listed(sheet, row as u32))
    }

    /// Where the Parts with these names and UUIDs are, or would be: the page and the row
    /// there of each. A page is read once for all of them, so they had best come many at
    /// once.
    pub(crate) fn places(&self, parts: &[(&str, Uuid)], load: Load<'_>) -> Vec<Place> {
        let mut of_page: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        let mut out = vec![Err((0, 0)); parts.len()];
        for (i, part) in parts.iter().enumerate() {
            let after = |p: &Summary| (p.first.0.as_str(), p.first.1) <= *part;
            if let Some(page) = self.pages.partition_point(after).checked_sub(1) {
                of_page.entry(page).or_default().push(i);
            }
        }
        let of_page: Vec<(usize, Vec<usize>)> = of_page.into_iter().collect();
        let found = work::each(&of_page, |(page, own)| {
            let sheet = self.read(*page, load);
            let place = |i: &usize| match sheet.place(parts[*i]) {
                Ok(row) => Ok((*page, row)),
                Err(row) => Err((*page, row)),
            };
            own.iter().map(place).collect::<Vec<Place>>()
        });
        for ((_, own), found) in of_page.iter().zip(found) {
            own.iter().zip(found).for_each(|(i, place)| out[*i] = place);
        }
        out
    }

    /// How many of `rows` come before one of the [`places`](Listing::places).
    pub(crate) fn before(&self, rows: &Rows, place: (usize, usize)) -> usize {
        rows.before(place)
    }
}

/// One word of a search, held against every text once.
struct Wanted {
    texts: Vec<bool>,
    field: Field,
}

/// Which text of a Part a word is held against.
enum Field {
    /// None: a word that is only `*`s takes every Part.
    Nothing,
    /// Its name and every field.
    Any,
    Name,
    BuiltIn(usize),
    /// The place of the free-form field, by the place of a list of names.
    Custom(Vec<Option<u32>>),
}

impl Wanted {
    fn of(listing: &Sheet, token: &Token) -> Wanted {
        let field = match token.field.as_deref() {
            None if token.pieces.iter().all(String::is_empty) => Field::Nothing,
            None => Field::Any,
            Some("name") => Field::Name,
            Some(field) => match Fields::BUILT_IN.iter().position(|b| *b == field) {
                Some(place) => Field::BuiltIn(place),
                None => {
                    let place = |names: &Vec<u32>| {
                        let same = |n: &u32| listing.lower.get(*n) == field;
                        names.iter().position(same).map(|p| p as u32)
                    };
                    Field::Custom(listing.names.iter().map(place).collect())
                }
            },
        };
        let mut texts = listing.lower.matching(token);
        // An empty field isn't there.
        for (i, takes) in texts.iter_mut().enumerate() {
            *takes &= !listing.is_blank(i as u32);
        }
        Wanted { texts, field }
    }

    fn takes(&self, listing: &Sheet, i: usize) -> bool {
        let takes = |text: u32| self.texts[text as usize];
        let name = listing.part_names[i];
        let values = listing.values_of(i);
        match &self.field {
            Field::Nothing => true,
            Field::Any => takes(name) || values.iter().any(|v| takes(*v)),
            Field::Name => takes(name),
            Field::BuiltIn(place) => takes(values[*place]),
            Field::Custom(places) => places[listing.row_names[i] as usize]
                .is_some_and(|p| takes(values[BUILT_IN + p as usize])),
        }
    }
}

/// A Part as lists show it, wherever it is held.
#[derive(Clone, Copy, Debug)]
pub enum PartRow<'a> {
    /// One that was read whole.
    Whole(&'a Part),
    /// One in a Library collection, by its place on a page.
    Listed(&'a Sheet, u32),
}

impl PartialEq for PartRow<'_> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (PartRow::Whole(a), PartRow::Whole(b)) => a == b,
            (PartRow::Listed(a, i), PartRow::Listed(b, j)) => std::ptr::eq(*a, *b) && i == j,
            _ => false,
        }
    }
}

impl Eq for PartRow<'_> {}

impl<'a> PartRow<'a> {
    pub fn uuid(self) -> Uuid {
        match self {
            PartRow::Whole(part) => part.uuid,
            PartRow::Listed(l, i) => l.ids[i as usize],
        }
    }

    pub fn name(self) -> &'a str {
        match self {
            PartRow::Whole(part) => &part.name,
            PartRow::Listed(l, i) => l.texts.get(l.part_names[i as usize]),
        }
    }

    pub fn component_type(self) -> ComponentType {
        match self {
            PartRow::Whole(part) => part.component_type,
            PartRow::Listed(l, i) => ComponentType::ALL[usize::from(l.kinds[i as usize] & 3)],
        }
    }

    pub fn in_bom(self) -> bool {
        match self {
            PartRow::Whole(part) => part.in_bom,
            PartRow::Listed(l, i) => l.kinds[i as usize] & 4 != 0,
        }
    }

    pub fn in_cpl(self) -> bool {
        match self {
            PartRow::Whole(part) => part.in_cpl,
            PartRow::Listed(l, i) => l.kinds[i as usize] & 8 != 0,
        }
    }

    pub fn symbol(self) -> Option<Uuid> {
        match self {
            PartRow::Whole(part) => part.symbol,
            PartRow::Listed(l, i) => {
                let place = l.symbols[i as usize].checked_sub(1)?;
                Some(l.uuids[place as usize])
            }
        }
    }

    /// The alternate Footprints, the default first.
    pub fn footprints(self) -> Vec<Uuid> {
        match self {
            PartRow::Whole(part) => part.footprints.clone(),
            PartRow::Listed(l, i) => {
                let own = l.footprints_of(i as usize).iter();
                own.map(|f| l.uuids[*f as usize]).collect()
            }
        }
    }

    /// Whether `footprint` is one of its Footprints.
    pub fn has_footprint(self, footprint: Uuid) -> bool {
        match self {
            PartRow::Whole(part) => part.footprints.contains(&footprint),
            PartRow::Listed(l, i) => {
                let mut own = l.footprints_of(i as usize).iter();
                own.any(|f| l.uuids[*f as usize] == footprint)
            }
        }
    }

    /// A field by its name, as [`Fields::get`] gives it.
    pub fn field(self, name: &str) -> &'a str {
        match self {
            PartRow::Whole(part) => part.fields.get(name),
            PartRow::Listed(l, i) => {
                let values = l.values_of(i as usize);
                let place = match Fields::BUILT_IN.iter().position(|b| *b == name) {
                    Some(place) => Some(place),
                    None => (l.names[l.row_names[i as usize] as usize].iter())
                        .position(|n| l.texts.get(*n) == name)
                        .map(|p| BUILT_IN + p),
                };
                place.map_or("", |p| l.texts.get(values[p]))
            }
        }
    }

    /// Every field.
    pub fn fields(self) -> Fields {
        match self {
            PartRow::Whole(part) => part.fields.clone(),
            PartRow::Listed(l, i) => {
                let values = l.values_of(i as usize);
                let mut out = Fields::default();
                for (name, value) in Fields::BUILT_IN.iter().zip(values) {
                    out.set(name, l.texts.get(*value));
                }
                let names = &l.names[l.row_names[i as usize] as usize];
                let custom = names.iter().zip(&values[BUILT_IN..]);
                out.custom = custom
                    .map(|(name, value)| reda_model::Field {
                        name: l.texts.get(*name).to_owned(),
                        value: l.texts.get(*value).to_owned(),
                    })
                    .collect();
                out
            }
        }
    }
}
