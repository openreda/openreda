//! One entry of the mesh cache as a file: a header with the format's version, the key, what the
//! payload is and its digest, then the payload, deflated where that is smaller. Numbers are
//! little endian. A file is taken whole or not at all: every length is held against what is
//! there before anything is read by it, and every index against what it points into.

use std::io::{Read, Write};
use std::sync::Arc;

use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use reda_package::sha256_hex;
use reda_render::Rgba;
use reda_step::{Circle, Hotspot, HotspotKind};

use super::{Key, Made, Part};
use crate::scene::{FaceHotspots, Mesh};

/// The version of the file format; part of every key.
pub const VERSION: u32 = 1;

const MAGIC: &[u8; 8] = b"REDAMESH";
/// The digests are in hexadecimal.
const DIGEST: usize = 64;
const HEADER: usize = MAGIC.len() + 4 + DIGEST + DIGEST + 1 + 8;
/// The most a payload may inflate to: far over any Model, far under what a machine has.
const MOST: u64 = 1 << 30;

/// The file of `made` under `key`.
pub fn written(key: &Key, made: &Made) -> Vec<u8> {
    let mut raw = Vec::new();
    put(&mut raw, made);
    let mut deflate = DeflateEncoder::new(Vec::new(), Compression::fast());
    let packed = (deflate.write_all(&raw).ok())
        .and_then(|()| deflate.finish().ok())
        .filter(|packed| packed.len() < raw.len());
    let (deflated, payload) = match &packed {
        Some(packed) => (1u8, packed),
        None => (0, &raw),
    };
    let mut out = Vec::with_capacity(HEADER + payload.len());
    out.extend(MAGIC);
    out.extend(VERSION.to_le_bytes());
    out.extend(key.name().as_bytes());
    out.extend(sha256_hex(payload).as_bytes());
    out.push(deflated);
    out.extend((raw.len() as u64).to_le_bytes());
    out.extend(payload);
    out
}

/// What `file` holds for `key`; `None` for another key's, another version's or a damaged one.
pub fn read(key: &Key, file: &[u8]) -> Option<Made> {
    let mut at = Reader(file);
    if at.take(MAGIC.len())? != MAGIC
        || at.u32()? != VERSION
        || at.take(DIGEST)? != key.name().as_bytes()
    {
        return None;
    }
    let digest = at.take(DIGEST)?;
    let [deflated] = at.array()?;
    let long = u64::from_le_bytes(at.array()?);
    let payload = at.0;
    if long > MOST || sha256_hex(payload).as_bytes() != digest {
        return None;
    }
    let inflated;
    let raw = match deflated {
        0 => payload,
        1 => {
            let mut raw = Vec::new();
            let mut inflate = DeflateDecoder::new(payload).take(long + 1);
            inflate.read_to_end(&mut raw).ok()?;
            inflated = raw;
            &inflated[..]
        }
        _ => return None,
    };
    if raw.len() as u64 != long {
        return None;
    }
    let mut at = Reader(raw);
    let made = at.made()?;
    at.0.is_empty().then_some(made)
}

fn count(out: &mut Vec<u8>, n: usize) {
    out.extend((n as u32).to_le_bytes());
}

fn reals<const N: usize>(out: &mut Vec<u8>, v: [f64; N]) {
    out.extend(v.iter().flat_map(|v| v.to_le_bytes()));
}

fn put(out: &mut Vec<u8>, made: &Made) {
    match &made.undrawn {
        None => count(out, 0),
        Some((first, of)) => {
            count(out, *of as usize);
            count(out, first.len());
            out.extend(first.as_bytes());
        }
    }
    count(out, made.meshes.len());
    for (part, mesh) in &made.meshes {
        match part {
            Part::Region(id) => {
                out.push(0);
                out.extend(id.to_string().as_bytes());
            }
            Part::Colour(None) => out.push(1),
            Part::Colour(Some(c)) => {
                out.push(2);
                out.extend(c.0);
            }
        }
        count(out, mesh.positions.len());
        for v in mesh.positions.iter().chain(&mesh.normals).flatten() {
            out.extend(v.to_le_bytes());
        }
        count(out, mesh.indices.len());
        out.extend(mesh.indices.iter().flat_map(|i| i.to_le_bytes()));
        count(out, mesh.regions.len());
        out.extend(mesh.regions.iter().flat_map(|r| r.to_le_bytes()));
        let Some(hotspots) = &mesh.hotspots else {
            count(out, 0);
            continue;
        };
        count(out, hotspots.faces.len());
        let faces = (hotspots.faces.iter())
            .zip(&hotspots.planes)
            .zip(&hotspots.circles);
        for ((points, plane), circles) in faces {
            count(out, points.len());
            for p in points {
                reals(out, p.point);
                out.push(kinds().iter().position(|k| *k == p.kind).unwrap_or(0) as u8);
            }
            out.push(u8::from(plane.is_some()));
            reals(out, plane.unwrap_or_default());
            count(out, circles.len());
            for c in circles {
                reals(out, c.centre);
                reals(out, c.axis);
                reals(out, [c.radius]);
            }
        }
        out.extend(hotspots.triangle_face.iter().flat_map(|f| f.to_le_bytes()));
    }
}

/// What is left of a file.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(taken)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }

    /// How many things of at least `size` bytes each follow: no more than there is room for.
    fn count(&mut self, size: usize) -> Option<usize> {
        let n = self.u32()? as usize;
        (n.checked_mul(size)? <= self.0.len()).then_some(n)
    }

    fn list<T>(&mut self, n: usize, mut one: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        (0..n).map(|_| one(self)).collect()
    }

    /// `N` finite numbers.
    fn singles<const N: usize>(&mut self) -> Option<[f32; N]> {
        let mut out = [0.0; N];
        for v in &mut out {
            *v = f32::from_le_bytes(self.array()?);
        }
        out.iter().all(|v| v.is_finite()).then_some(out)
    }

    fn reals<const N: usize>(&mut self) -> Option<[f64; N]> {
        let mut out = [0.0; N];
        for v in &mut out {
            *v = f64::from_le_bytes(self.array()?);
        }
        out.iter().all(|v| v.is_finite()).then_some(out)
    }

    fn made(&mut self) -> Option<Made> {
        let undrawn = match self.u32()? {
            0 => None,
            of => {
                let long = self.count(1)?;
                let first = std::str::from_utf8(self.take(long)?).ok()?;
                Some((first.to_owned(), of))
            }
        };
        let meshes = self.count(1)?;
        let meshes = self.list(meshes, |r| Some((r.part()?, Arc::new(r.mesh()?))))?;
        Some(Made { meshes, undrawn })
    }

    fn part(&mut self) -> Option<Part> {
        Some(match self.array()? {
            [0] => Part::Region(std::str::from_utf8(self.take(36)?).ok()?.parse().ok()?),
            [1] => Part::Colour(None),
            [2] => Part::Colour(Some(Rgba(self.array()?))),
            _ => return None,
        })
    }

    fn mesh(&mut self) -> Option<Mesh> {
        let vertices = self.count(24)?;
        let positions = self.list(vertices, Self::singles)?;
        let normals = self.list(vertices, Self::singles)?;
        let indices = self.count(4)?;
        let indices = self.list(indices, Self::u32)?;
        let regions = self.count(2)?;
        let regions = self.list(regions, |r| r.array().map(u16::from_le_bytes))?;
        let sound = indices.len() % 3 == 0
            && indices.iter().all(|i| (*i as usize) < vertices)
            && (regions.is_empty() || regions.len() == vertices);
        if !sound {
            return None;
        }
        // A face takes 33 bytes at least.
        let faces = self.count(33)?;
        let hotspots = match faces {
            0 => None,
            _ => Some(Arc::new(self.hotspots(faces, indices.len() / 3)?)),
        };
        Some(Mesh {
            positions,
            normals,
            indices,
            regions,
            hotspots,
        })
    }

    fn hotspots(&mut self, faces: usize, triangles: usize) -> Option<FaceHotspots> {
        let mut out = FaceHotspots::default();
        for _ in 0..faces {
            let points = self.count(25)?;
            out.faces.push(self.list(points, |r| {
                let point = r.reals()?;
                let [kind] = r.array()?;
                let kind = *kinds().get(usize::from(kind))?;
                Some(Hotspot { point, kind })
            })?);
            let [flat] = self.array()?;
            let plane = self.reals()?;
            out.planes.push((flat == 1).then_some(plane));
            let circles = self.count(56)?;
            out.circles.push(self.list(circles, |r| {
                let (centre, axis, [radius]) = (r.reals()?, r.reals()?, r.reals()?);
                Some(Circle {
                    centre,
                    axis,
                    radius,
                })
            })?);
        }
        out.triangle_face = self.list(triangles, Self::u32)?;
        (out.triangle_face.iter().all(|f| (*f as usize) < faces)).then_some(out)
    }
}

/// The kinds of Hotspot by their numbers in a file.
fn kinds() -> [HotspotKind; 4] {
    [
        HotspotKind::Vertex,
        HotspotKind::EdgeMidpoint,
        HotspotKind::Centre,
        HotspotKind::FaceCentre,
    ]
}
