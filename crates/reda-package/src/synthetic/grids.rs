//! Made-up ball grids as Model descriptions: the same clipped ball placed many times, so
//! that nothing but the place and number of a contact tells one layout from another.
//!
//! The places here are drawn from rows and columns. A test holds them against numbers it
//! works out on its own.

use serde_json::{Map, Value, json};

use super::Draft;
use super::described::{all, block, description, named};

/// The radius of a ball before it is clipped, and how far each clipped face is from its
/// centre, in mm.
pub const BALL: f64 = 0.2;
pub const CLIP: f64 = 0.15;

/// Which places of the grid hold a ball.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// 64 balls: 8 columns 0.8 mm apart by 8 rows 0.9 mm apart.
    Full,
    /// 64 balls between the same outer centres: 16 rows 0.42 mm apart, holding the odd
    /// columns and the even ones by turns.
    Staggered,
    /// 24 balls: 5 by 5, 0.8 mm apart, without the one at the top left.
    MissingCorner,
}

impl Layout {
    /// The centre of each ball in nm, in the order of their numbers: from the top row
    /// down, and along each row to the right.
    pub fn sites(self) -> Vec<[i64; 2]> {
        let grid = |columns: i64, rows: i64, pitch: [i64; 2]| {
            let place = move |n: i64, count: i64, pitch: i64| (2 * n - (count - 1)) * pitch / 2;
            (0..rows).flat_map(move |row| {
                (0..columns).map(move |column| {
                    let x = place(column, columns, pitch[0]);
                    ((row, column), [x, -place(row, rows, pitch[1])])
                })
            })
        };
        match self {
            Layout::Full => grid(8, 8, [800_000, 900_000]).map(|(_, at)| at).collect(),
            Layout::Staggered => grid(8, 16, [800_000, 420_000])
                .filter(|((row, column), _)| row % 2 == column % 2)
                .map(|(_, at)| at)
                .collect(),
            Layout::MissingCorner => grid(5, 5, [800_000, 800_000])
                .filter(|(place, _)| *place != (0, 0))
                .map(|(_, at)| at)
                .collect(),
        }
    }
}

/// A case on the balls of `layout`, ball `ball/<n>` carrying the contact numbered
/// `numbers[n - 1]`.
pub fn numbered(layout: Layout, numbers: &[String]) -> Value {
    let sites = layout.sites();
    assert_eq!(sites.len(), numbers.len(), "a number for every ball");
    let mut occurrences = Map::new();
    let mut contacts = Map::new();
    let mut roots = vec!["body".to_owned()];
    occurrences.insert("body".into(), json!({"places": "solid/body"}));
    for (i, ([x, y], number)) in sites.iter().zip(numbers).enumerate() {
        let name = format!("ball/{}", i + 1);
        let seats = json!([{"path": [&name], "seat": [0, 0, 0], "region": "region/ball"}]);
        let contact = json!({"number": number, "seats": seats});
        contacts.insert(format!("contact/{}", i + 1), contact);
        occurrences.insert(
            name.clone(),
            json!({"places": "solid/ball", "nm": [x, y, 0]}),
        );
        roots.push(name);
    }
    let mut ball = Draft::new(0);
    ball.clipped_ball(BALL, CLIP);
    ball.shell();
    let ball = named(&ball, &["seat", "top", "side"].map(String::from));
    description(json!({
        "solids": {
            "solid/body": block([7.0, 7.7], [2.0 * CLIP, 1.0], &[]),
            "solid/ball": ball,
        },
        "occurrences": occurrences,
        "configurations": {"state": {"name": "Seated", "roots": roots}},
        "regions": {
            "region/body": all("solid/body", "material/body"),
            "region/ball": all("solid/ball", "material/tin"),
        },
        "contacts": contacts,
    }))
}

/// A case on the balls of `layout`, numbered from 1.
pub fn grid(layout: Layout) -> Value {
    let numbers = 1..=layout.sites().len();
    numbered(layout, &numbers.map(|n| n.to_string()).collect::<Vec<_>>())
}
