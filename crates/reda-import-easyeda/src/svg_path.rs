//! SVG path data, as EasyEDA writes arcs, pin lines and filled regions: `M`, `L`, `H`,
//! `V`, `A` and `Z` (either case). Curves (`C`, `S`, `Q`, `T`) are drawn as a line to
//! their end and counted, since REDA's shapes have none.

use reda_model::Shape;
use reda_model::geom::{Millideg, Nm, Point};

use crate::number::{Frame, num};

type Xy = (f64, f64);

#[derive(Clone, Debug, PartialEq)]
pub enum Segment {
    Line(Xy, Xy),
    Arc {
        from: Xy,
        to: Xy,
        radius: Xy,
        large: bool,
        /// SVG's sweep flag: the positive-angle direction, which is clockwise on a y-down
        /// canvas.
        sweep: bool,
    },
}

impl Segment {
    fn end(&self) -> Xy {
        match *self {
            Segment::Line(_, to) | Segment::Arc { to, .. } => to,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SubPath {
    pub start: Xy,
    pub segments: Vec<Segment>,
    pub closed: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Path {
    pub subpaths: Vec<SubPath>,
    /// Curves drawn as straight lines.
    pub curves: usize,
}

impl Path {
    /// Every point the path reaches: subpath starts and segment ends.
    pub fn points(&self) -> Vec<Xy> {
        let mut out = Vec::new();
        for s in &self.subpaths {
            out.push(s.start);
            out.extend(s.segments.iter().map(Segment::end));
        }
        out
    }
}

enum Token {
    Command(char),
    Number(f64),
}

fn tokens(d: &str) -> Option<Vec<Token>> {
    let bytes = d.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i] as char;
        if c.is_ascii_whitespace() || c == ',' {
            i += 1;
        } else if c.is_ascii_alphabetic() && c != 'e' && c != 'E' {
            out.push(Token::Command(c));
            i += 1;
        } else {
            let start = i;
            if matches!(bytes[i], b'+' | b'-') {
                i += 1;
            }
            let mut seen_dot = false;
            while i < bytes.len() {
                match bytes[i] {
                    b'0'..=b'9' => i += 1,
                    b'.' if !seen_dot => {
                        seen_dot = true;
                        i += 1;
                    }
                    b'e' | b'E' => {
                        i += 1;
                        if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
                            i += 1;
                        }
                    }
                    _ => break,
                }
            }
            if i == start {
                return None;
            }
            out.push(Token::Number(num(&d[start..i])?));
        }
    }
    Some(out)
}

/// Reads path data; `None` when it is not path data.
pub fn parse(d: &str) -> Option<Path> {
    let tokens = tokens(d)?;
    let mut path = Path::default();
    let mut current: Option<SubPath> = None;
    let mut at: Xy = (0.0, 0.0);
    let mut i = 0;
    let mut command = None;
    let number = |i: &mut usize| -> Option<f64> {
        match tokens.get(*i) {
            Some(Token::Number(v)) => {
                *i += 1;
                Some(*v)
            }
            _ => None,
        }
    };
    while i < tokens.len() {
        if let Token::Command(c) = tokens[i] {
            command = Some(c);
            i += 1;
        }
        let c = command?;
        let relative = c.is_ascii_lowercase();
        let base = if relative { at } else { (0.0, 0.0) };
        match c.to_ascii_uppercase() {
            'M' => {
                let (x, y) = (number(&mut i)?, number(&mut i)?);
                at = (base.0 + x, base.1 + y);
                if let Some(done) = current.take() {
                    path.subpaths.push(done);
                }
                current = Some(SubPath {
                    start: at,
                    ..SubPath::default()
                });
                // Further pairs are lines.
                command = Some(if relative { 'l' } else { 'L' });
            }
            'L' | 'H' | 'V' | 'C' | 'S' | 'Q' | 'T' => {
                let upper = c.to_ascii_uppercase();
                let args = match upper {
                    'H' | 'V' => 1,
                    'L' | 'T' => 2,
                    'S' | 'Q' => 4,
                    _ => 6,
                };
                let mut values = Vec::with_capacity(args);
                for _ in 0..args {
                    values.push(number(&mut i)?);
                }
                let to = match upper {
                    'H' => (base.0 + values[0], at.1),
                    'V' => (at.0, base.1 + values[0]),
                    _ => (base.0 + values[args - 2], base.1 + values[args - 1]),
                };
                if matches!(upper, 'C' | 'S' | 'Q' | 'T') {
                    path.curves += 1;
                }
                current.as_mut()?.segments.push(Segment::Line(at, to));
                at = to;
            }
            'A' => {
                let (rx, ry, _rotation) = (number(&mut i)?, number(&mut i)?, number(&mut i)?);
                let (large, sweep) = (number(&mut i)?, number(&mut i)?);
                let (x, y) = (number(&mut i)?, number(&mut i)?);
                let to = (base.0 + x, base.1 + y);
                current.as_mut()?.segments.push(Segment::Arc {
                    from: at,
                    to,
                    radius: (rx.abs(), ry.abs()),
                    large: large != 0.0,
                    sweep: sweep != 0.0,
                });
                at = to;
            }
            'Z' => {
                let sub = current.as_mut()?;
                sub.closed = true;
                at = sub.start;
                command = None;
            }
            _ => return None,
        }
    }
    if let Some(done) = current.take() {
        path.subpaths.push(done);
    }
    Some(path)
}

/// What [`shapes`] made, and the elliptical arcs it could not.
pub struct Drawn {
    pub shapes: Vec<Shape>,
    pub elliptical: usize,
}

/// The path's shapes in `frame`. A closed subpath of lines is one Polygon when `fill`;
/// otherwise each segment is a Line or an Arc, with the closing line when closed.
pub fn shapes(path: &Path, frame: &Frame, fill: bool) -> Drawn {
    let mut out = Drawn {
        shapes: Vec::new(),
        elliptical: 0,
    };
    for sub in &path.subpaths {
        let lines_only = sub.segments.iter().all(|s| matches!(s, Segment::Line(..)));
        if sub.closed && fill && lines_only && sub.segments.len() >= 2 {
            let mut points = vec![frame.point(sub.start.0, sub.start.1)];
            points.extend(sub.segments.iter().map(|s| {
                let (x, y) = s.end();
                frame.point(x, y)
            }));
            points.dedup();
            if points.len() > 2 && points.first() == points.last() {
                points.pop();
            }
            if points.len() >= 3 {
                out.shapes.push(Shape::Polygon { points });
            }
            continue;
        }
        let mut segments = sub.segments.clone();
        let end = segments.last().map_or(sub.start, Segment::end);
        if sub.closed && end != sub.start {
            segments.push(Segment::Line(end, sub.start));
        }
        for segment in &segments {
            match segment {
                Segment::Line(a, b) => {
                    let (start, end) = (frame.point(a.0, a.1), frame.point(b.0, b.1));
                    if start != end {
                        out.shapes.push(Shape::Line { start, end });
                    }
                }
                Segment::Arc {
                    from,
                    to,
                    radius,
                    large,
                    sweep,
                } => {
                    let (rx, ry) = *radius;
                    if (rx - ry).abs() > 1e-6 * rx.max(ry) {
                        out.elliptical += 1;
                        continue;
                    }
                    if let Some(arc) = arc(frame, *from, *to, rx, *large, *sweep) {
                        out.shapes.push(arc);
                    }
                }
            }
        }
    }
    out
}

/// A circular SVG arc from `from` to `to` of `radius` (canvas units) as a REDA Arc, or
/// `None` when its ends meet. A radius too small to span the ends is grown to half the
/// chord, as SVG does.
pub fn arc(
    frame: &Frame,
    from: Xy,
    to: Xy,
    radius: f64,
    large: bool,
    sweep: bool,
) -> Option<Shape> {
    let s = frame.point_f(from.0, from.1);
    let e = frame.point_f(to.0, to.1);
    let (dx, dy) = (e.0 - s.0, e.1 - s.1);
    let chord = dx.hypot(dy);
    if chord < 1.0 {
        return None;
    }
    let r = (radius * frame.unit).max(chord / 2.0);
    let h = (r * r - chord * chord / 4.0).max(0.0).sqrt();
    let mid = ((s.0 + e.0) / 2.0, (s.1 + e.1) / 2.0);
    let n = (-dy / chord, dx / chord);
    // Clockwise on the y-down canvas is clockwise on screen, which with y up is negative.
    let ccw = !sweep;
    let sweep_about = |c: Xy| {
        let a0 = (s.1 - c.1).atan2(s.0 - c.0);
        let a1 = (e.1 - c.1).atan2(e.0 - c.0);
        let turn = (a1 - a0).to_degrees().rem_euclid(360.0);
        if ccw { turn } else { turn - 360.0 }
    };
    let candidates = [
        (mid.0 + h * n.0, mid.1 + h * n.1),
        (mid.0 - h * n.0, mid.1 - h * n.1),
    ];
    let (center, degrees) = candidates
        .iter()
        .map(|&c| (c, sweep_about(c)))
        .find(|(_, d)| (d.abs() > 180.0 + 1e-9) == large)
        .unwrap_or((candidates[0], sweep_about(candidates[0])));
    let degrees = if h == 0.0 {
        if ccw { 180.0 } else { -180.0 }
    } else {
        degrees
    };
    let round = |v: f64| Nm(v.round() as i64);
    Some(Shape::Arc {
        center: Point::new(round(center.0), round(center.1)),
        start: frame.point(from.0, from.1),
        sweep: Millideg((degrees * 1000.0).round() as i64),
    })
}
