//! The textures of materials as the shader reads them (`gpu/relief.wgsl`): each recipe and
//! each picture held once, however many materials and copies use it.

use std::collections::HashMap;

use crate::texture::{Channel, Chart, Field, Map, Picture, Texture, Wrap};

use super::prints::reals;
use super::records::Record;

/// Where everything written so far is.
#[derive(Default)]
pub(super) struct Textures {
    fields: HashMap<*const Field, u32>,
    pictures: HashMap<*const Picture, u32>,
    /// What is written, compared whole: a board's equal parts share it.
    written: Vec<(Texture, u32)>,
}

fn next(out: &[Record]) -> u32 {
    out.len() as u32
}

impl Textures {
    /// Where `texture` is: its field, how many maps it has, its chart and what its height
    /// stays within; the chart's two rows; three records a map; and the five records of a
    /// chart round a cylinder.
    pub fn write(&mut self, texture: &Texture, out: &mut Vec<Record>) -> u32 {
        if let Some((_, at)) = self.written.iter().find(|(t, _)| t == texture) {
            return *at;
        }
        let field = texture.field.as_ref().map_or(0, |f| {
            let at = self.fields.entry(std::sync::Arc::as_ptr(f));
            *at.or_insert_with(|| field(f, out))
        });
        let pictures: Vec<u32> = (texture.maps.iter())
            .map(|m| {
                let at = self.pictures.entry(std::sync::Arc::as_ptr(&m.picture));
                *at.or_insert_with(|| picture(&m.picture, out))
            })
            .collect();
        let at = next(out);
        let (chart, rows) = match texture.chart {
            Chart::Faces => (0, [[0.0; 4]; 2]),
            Chart::Around(radius) => (1, [[radius, 0.0, 0.0, 0.0], [0.0; 4]]),
            Chart::Rows(rows) => (2, rows),
            Chart::Round(..) => (3, [[0.0; 4]; 2]),
        };
        let [low, high] = texture.range().map(f32::to_bits);
        out.push([field, texture.maps.len() as u32 | chart << 8, low, high]);
        out.extend(rows.map(reals));
        for (m, picture) in texture.maps.iter().zip(pictures) {
            out.push([picture, how(m), 0, 0]);
            out.extend(m.rows.map(|[u, v, shift]| reals([u, v, shift, 0.0])));
        }
        if let Chart::Round(rows, round) = texture.chart {
            let [[a, b, c], [d, e, f]] = round.rows;
            out.extend(rows.map(reals));
            out.push(reals([a, b, c, round.radius]));
            out.push(reals([d, e, f, 0.0]));
        }
        self.written.push((texture.clone(), at));
        at
    }
}

/// What a map varies, and how its picture is read.
fn how(m: &Map) -> u32 {
    let channel = match m.channel {
        Channel::Base => 0,
        Channel::Emission => 1,
        Channel::Rough => 2,
        Channel::Metal => 3,
        Channel::Cover => 4,
        Channel::Coat => 5,
        Channel::Grain => 6,
        Channel::Normal => 7,
        Channel::Height => 8,
    };
    let wrap = match m.wrap {
        Wrap::Repeat => 0,
        Wrap::Clamp => 1,
        Wrap::Mirror => 2,
    };
    channel | wrap << 8 | u32::from(m.nearest) << 16 | u32::from(m.part) << 24
}

/// A field's steps: how many and where its results are, its frame, and two records a step.
fn field(f: &Field, out: &mut Vec<Record>) -> u32 {
    let at = next(out);
    let place = |k: usize| f.results[k].map_or(0xff, u32::from) << (8 * (k % 4));
    let results = [0, 1, 2, 3].map(place).iter().sum();
    let more = [4, 5, 6].map(place).iter().sum();
    out.push([f.code.len() as u32, results, more, f.charted.into()]);
    out.extend(f.frame.map(reals));
    for step in &f.code {
        let [a, b, c] = step.from.map(u32::from);
        let op = u32::from(step.op) | u32::from(step.to) << 8;
        out.push([op, a | b << 8 | c << 16, step.seed, 0]);
        let [x, y, z] = step.numbers;
        out.push(reals([x, y, z, 0.0]));
    }
    at
}

/// A picture: its size, then its texels, two to a record.
fn picture(p: &Picture, out: &mut Vec<Record>) -> u32 {
    let at = next(out);
    out.push([p.size[0], p.size[1], 0, 0]);
    let pairs = p.texels.chunks(2).map(|pair| {
        let [a, b] = pair[0];
        let [c, d] = pair.get(1).copied().unwrap_or_default();
        [a, b, c, d]
    });
    out.extend(pairs);
    at
}
