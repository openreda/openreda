//! The library search query behind the Library panel's search box.

use reda_model::{ComponentType, Fields, Part, Uuid};

use crate::index::{Library, LibraryIndex};
use crate::listing::{PartRow, Place, Rows};
use crate::packed::Packed;

/// A search over the Parts of the scanned Libraries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchQuery {
    /// Words separated by spaces, each of which must match, ignoring case. A plain word
    /// matches a substring of the Part's name or any of its field values (Value,
    /// Description, Keywords, MPN, the free-form fields…). A `field:value` word, such as
    /// `mpn:GRM188` or `lcsc:C14`, matches only that field (`name:` is the Part's name),
    /// and never a Part that lacks the field; `mpn:` alone matches any Part with an MPN.
    /// `*` stands for any run of characters. Empty matches every Part. A value with a unit is
    /// found however it is typed: `10uF`, `10µF` and `10 µF` find each other
    /// ([`searchable`]).
    pub text: String,
    /// Only Parts of this Library.
    pub library: Option<Uuid>,
    /// Only Parts of this Component Type.
    pub component_type: Option<ComponentType>,
    /// Only Parts with a Symbol, which a sheet can take.
    pub placeable: bool,
}

/// One Part a search found, with the Library that holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchHit<'a> {
    pub library: &'a Library,
    pub part: PartRow<'a>,
}

/// What a search found, sorted by name and then UUID: places in the [`LibraryIndex`] it was
/// made in, and in no other. A Part of a Library collection is only read from it when
/// [`Matches::get`] asks for it, so a million of them take little.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Matches {
    /// Those in the Library collection with the most of them, and which Library that is.
    most: Option<(usize, Rows)>,
    /// All others, each with its place among all.
    others: Vec<(usize, Other)>,
    /// What the search found in further Library collections.
    further: Vec<(usize, Rows)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Other {
    /// A Part of a folder, and which Library that is.
    Whole(usize, Uuid),
    /// Which of the further Libraries, and a place among what was found in it.
    Listed(usize, usize),
}

impl Matches {
    pub fn len(&self) -> usize {
        self.others.len() + self.most.as_ref().map_or(0, |(_, rows)| rows.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The Part at `i`. `None` past the end, and for one that can't be read from its file,
    /// which [`LibraryIndex::problems`] then names.
    pub fn get<'a>(&self, index: &'a LibraryIndex, i: usize) -> Option<SearchHit<'a>> {
        let before = self.others.partition_point(|(at, _)| *at < i);
        match self.others.get(before) {
            Some((at, Other::Whole(library, part))) if *at == i => {
                let library = index.libraries().nth(*library)?;
                let part = PartRow::Whole(library.parts.get(part)?);
                Some(SearchHit { library, part })
            }
            Some((at, Other::Listed(further, place))) if *at == i => {
                listed(index, self.further.get(*further)?, *place)
            }
            _ => listed(index, self.most.as_ref()?, i - before),
        }
    }

    /// `count` of them from `from` on.
    pub fn some<'a>(
        &self,
        index: &'a LibraryIndex,
        from: usize,
        count: usize,
    ) -> impl Iterator<Item = SearchHit<'a>> {
        (from..from.saturating_add(count).min(self.len())).filter_map(|i| self.get(index, i))
    }

    /// Where the Part `part` is among them.
    pub fn place(&self, index: &LibraryIndex, part: Uuid) -> Option<usize> {
        let whole = |(at, other): &(usize, Other)| match other {
            Other::Whole(_, id) => (*id == part).then_some(*at),
            Other::Listed(..) => None,
        };
        if let Some(at) = self.others.iter().find_map(whole) {
            return Some(at);
        }
        let (library, rows) = self.most.as_ref()?;
        let packed = index.libraries().nth(*library)?.packed.as_ref()?;
        if !packed.holds(part) {
            return None;
        }
        let name = packed.part(part)?.part.name.as_str();
        let place = places(packed, &[(name, part)])[0].ok()?;
        let own = packed.listing().before(rows, place);
        // The ones before it among the others are those with a smaller place than its own.
        let mut at = own;
        for (other, _) in &self.others {
            at += usize::from(*other <= at);
        }
        (self.get(index, at)?.part.uuid() == part).then_some(at)
    }
}

fn places(packed: &Packed, parts: &[(&str, Uuid)]) -> Vec<Place> {
    packed.listing().places(parts, &|i| packed.page(i))
}

/// The Part at `i` of what was found in a Library collection.
fn listed<'a>(
    index: &'a LibraryIndex,
    (library, rows): &(usize, Rows),
    i: usize,
) -> Option<SearchHit<'a>> {
    let library = index.libraries().nth(*library)?;
    let packed = library.packed.as_ref()?;
    let part = packed.listing().row(rows, i, &|i| packed.page(i))?;
    Some(SearchHit { library, part })
}

impl LibraryIndex {
    /// The Parts matching `query`.
    pub fn find(&self, query: &SearchQuery) -> Matches {
        let tokens: Vec<Token> = query.text.split_whitespace().map(Token::parse).collect();
        self.matches(
            |library| query.library.is_none_or(|l| l == library.info.uuid),
            |part| {
                (query.component_type).is_none_or(|t| t == part.component_type)
                    && (!query.placeable || part.symbol.is_some())
                    && tokens.iter().all(|t| t.matches(part))
            },
            |packed| packed.listing().search(query, &tokens, &|i| packed.page(i)),
        )
    }

    /// The Parts matching `query`, sorted by name and then UUID, all at once: for a search
    /// that finds few. [`LibraryIndex::find`] takes any.
    pub fn search(&self, query: &SearchQuery) -> Vec<SearchHit<'_>> {
        let found = self.find(query);
        found.some(self, 0, found.len()).collect()
    }

    /// The Parts that `takes` of the folders among the Libraries `of`, and that `find` finds
    /// in one that is a file.
    pub(crate) fn matches(
        &self,
        of: impl Fn(&Library) -> bool,
        takes: impl Fn(&Part) -> bool,
        find: impl Fn(&Packed) -> Rows,
    ) -> Matches {
        let mut others: Vec<((&str, Uuid), Other)> = Vec::new();
        let mut files: Vec<(usize, Rows)> = Vec::new();
        for (i, library) in self.libraries().enumerate().filter(|(_, l)| of(l)) {
            let own = library.parts.values().filter(|part| takes(part));
            others.extend(own.map(|p| ((p.name.as_str(), p.uuid), Other::Whole(i, p.uuid))));
            if let Some(packed) = &library.packed {
                let rows = find(packed);
                if rows.len() > 0 {
                    let hidden = self.hidden().iter().filter(|(l, _)| *l == i);
                    files.push((i, rows.without(hidden.map(|(_, place)| *place))));
                }
            }
        }
        files.sort_by_key(|(_, rows)| std::cmp::Reverse(rows.len()));
        let mut files = files.into_iter();
        let most = files.next();
        let further: Vec<(usize, Rows)> = files.collect();
        for (k, file) in further.iter().enumerate() {
            for i in 0..file.1.len() {
                if let Some(PartRow::Listed(sheet, row)) = listed(self, file, i).map(|h| h.part) {
                    let row = PartRow::Listed(sheet, row);
                    others.push(((row.name(), row.uuid()), Other::Listed(k, i)));
                }
            }
        }
        others.sort_by_key(|(key, _)| *key);
        let keys: Vec<(&str, Uuid)> = others.iter().map(|(key, _)| *key).collect();
        // How many of `most` come before each.
        let before: Vec<usize> = (most.as_ref())
            .and_then(|(library, rows)| {
                let packed = self.libraries().nth(*library)?.packed.as_ref()?;
                let places = places(packed, &keys).into_iter();
                let places = places.map(|p| packed.listing().before(rows, p.unwrap_or_else(|p| p)));
                Some(places.collect())
            })
            .unwrap_or_else(|| vec![0; keys.len()]);
        let others = others.into_iter().zip(before).enumerate();
        let others = others.map(|(i, ((_, other), before))| (i + before, other));
        let others = others.collect();
        Matches {
            most,
            others,
            further,
        }
    }

    /// The Parts of Library collections that a folder holds too, which is where their
    /// UUIDs lead: which Library, and the place there.
    fn hidden(&self) -> &[(usize, (usize, usize))] {
        self.hidden.get_or_init(|| {
            let mut out = Vec::new();
            for (i, library) in self.libraries().enumerate() {
                let Some(packed) = &library.packed else {
                    continue;
                };
                let own: Vec<(&str, Uuid)> = self
                    .parts()
                    .map(|(_, p)| (p.name.as_str(), p.uuid))
                    .collect();
                let mut unlike = Vec::new();
                for (place, (_, id)) in places(packed, &own).into_iter().zip(own) {
                    match place {
                        Ok(place) => out.push((i, place)),
                        // It may have another name there.
                        Err(_) => unlike.push(id),
                    }
                }
                let held = packed.held(&unlike).into_iter();
                let held: Vec<(&str, Uuid)> = held
                    .filter_map(|id| Some((packed.part(id)?.part.name.as_str(), id)))
                    .collect();
                let held = places(packed, &held).into_iter();
                out.extend(held.filter_map(|place| Some((i, place.ok()?))));
            }
            out
        })
    }
}

/// `text` as a search compares it, in a folder and in the collection file alike: in lower case,
/// with `u` for both micro signs, and with no space between a number and its unit.
pub fn searchable(text: &str) -> String {
    let lower = text.to_lowercase();
    let spaced = |two: &[u8]| two[0].is_ascii_digit() && (two[1] == b' ' || !two[1].is_ascii());
    if !lower.contains(MICRO) && !lower.as_bytes().windows(2).any(spaced) {
        return lower;
    }
    let mut out = String::with_capacity(lower.len());
    let mut rest = lower.as_str();
    while let Some(c) = rest.chars().next() {
        let after = rest.trim_start_matches([' ', '\u{a0}', '\u{202f}', '\u{2009}']);
        let number = out.ends_with(|c: char| c.is_ascii_digit());
        if after.len() < rest.len() && number && starts_with_unit(after) {
            rest = after;
            continue;
        }
        out.push(if MICRO.contains(&c) { 'u' } else { c });
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// The micro sign and the Greek letter it looks like.
const MICRO: [char; 2] = ['\u{b5}', '\u{3bc}'];

/// Whether `text`, in lower case, starts with a unit and nothing more of a word.
fn starts_with_unit(text: &str) -> bool {
    const UNITS: [&str; 8] = ["f", "h", "v", "a", "w", "ω", "ohm", "hz"];
    let word = text.split(|c: char| !c.is_alphanumeric()).next();
    let word = word.unwrap_or_default();
    let scaled = word.strip_prefix(['p', 'n', 'u', 'm', 'k', 'g', MICRO[0], MICRO[1]]);
    UNITS.contains(&word) || scaled.is_some_and(|unit| UNITS.contains(&unit))
}

impl SearchQuery {
    /// Whether an element called `name` (a Symbol or Footprint, which have no fields)
    /// matches the search text: every plain word and every `name:` word must match the
    /// name, and a word for any other field never does.
    pub fn matches_name(&self, name: &str) -> bool {
        self.text
            .split_whitespace()
            .map(Token::parse)
            .all(|t| t.field.as_deref().is_none_or(|f| f == "name") && t.matches_text(name))
    }
}

/// One word of a search: a pattern, optionally restricted to one field.
pub(crate) struct Token {
    /// The field name, [`searchable`], of a `field:value` word.
    pub field: Option<String>,
    /// The [`searchable`] pattern split at its `*`s.
    pub pieces: Vec<String>,
}

impl Token {
    fn parse(word: &str) -> Token {
        let word = searchable(word);
        let (field, pattern) = match word.split_once(':') {
            Some((field, pattern)) if !field.is_empty() => (Some(field.to_owned()), pattern),
            _ => (None, word.as_str()),
        };
        Token {
            field,
            pieces: pattern.split('*').map(str::to_owned).collect(),
        }
    }

    fn matches(&self, part: &Part) -> bool {
        match &self.field {
            None => std::iter::once(part.name.as_str())
                .chain(part.fields.values())
                .any(|text| self.matches_text(text)),
            Some(field) => field_value(part, field).is_some_and(|v| self.matches_text(v)),
        }
    }

    /// Whether the pieces occur in `text` in order.
    fn matches_text(&self, text: &str) -> bool {
        self.matches_searchable(&searchable(text))
    }

    /// [`Token::matches_text`] of a text that is [`searchable`] already.
    pub fn matches_searchable(&self, text: &str) -> bool {
        let mut rest = text;
        for piece in &self.pieces {
            match rest.find(piece.as_str()) {
                Some(at) => rest = &rest[at + piece.len()..],
                None => return false,
            }
        }
        true
    }
}

/// The non-empty value of the field called `field` ([`searchable`]), if the Part has one.
fn field_value<'a>(part: &'a Part, field: &str) -> Option<&'a str> {
    let value = if field == "name" {
        part.name.as_str()
    } else if Fields::BUILT_IN.contains(&field) {
        part.fields.get(field)
    } else {
        let custom = part.fields.custom.iter();
        custom
            .filter(|f| searchable(&f.name) == field)
            .map(|f| f.value.as_str())
            .next()
            .unwrap_or("")
    };
    (!value.is_empty()).then_some(value)
}
