//! `materials.json` and the variants: every value in its range, every picture of the kind
//! its channel needs, and every binding on a region that is there.

use std::collections::BTreeMap;

use reda_model::Uuid;

use super::surfaces::profile;
use super::{Content, Finder};
use crate::files::Document;
use crate::issue::{Code, Issue};
use crate::kind;
use crate::package::Package;
use crate::real::Real;
use crate::records::{Map, Material, Source, Variant};

pub(super) fn check(p: &Package, content: &BTreeMap<String, Content>, issues: &mut Vec<Issue>) {
    let mut find = Finder::new(Document::Materials, issues);
    for m in p.materials.values() {
        if let Some(why) = m.kind.as_deref().and_then(kind::unknown) {
            find.add(Code::MaterialKind, m.id, "/kind", why);
        }
        ranges(m, &mut find);
        inputs(p, m, content, &mut find);
    }
    art(p, content, &mut Finder::new(Document::Surfaces, issues));
    for (id, v) in &p.variants {
        let mut find = Finder {
            file: format!("variants/{id}.json"),
            issues,
        };
        variant(p, v, &mut find);
    }
}

fn ranges(m: &Material, find: &mut Finder<'_>) {
    let mut must = |at: &str, holds: bool, why: &str| {
        if !holds {
            find.add(Code::MaterialRange, m.id, at, why);
        }
    };
    let percent = |v: &Real| (0.0..=100.0).contains(&v.f64());
    let from_0_to_100 = "must be from 0 to 100";
    let percents = |v: Option<&[Real]>| v.is_none_or(|v| v.iter().all(percent));
    let list: [(&str, Option<&[Real]>); 6] = [
        ("/base", Some(&m.base.0)),
        ("/rough", Some(std::slice::from_ref(&m.rough))),
        ("/metal", Some(std::slice::from_ref(&m.metal))),
        (
            "/transmission",
            m.transmission.as_ref().map(std::slice::from_ref),
        ),
        ("/opacity", m.opacity.as_ref().map(std::slice::from_ref)),
        ("/attenuation", m.attenuation.as_ref().map(|p| &p.0[..])),
    ];
    for (at, values) in list {
        must(at, percents(values), from_0_to_100);
    }
    must(
        "/coat",
        percents(m.coat.as_ref().map(|p| &p.0[..])),
        from_0_to_100,
    );
    must(
        "/anisotropy/0",
        percents(m.anisotropy.as_ref().map(|p| &p.0[..1])),
        from_0_to_100,
    );
    must(
        "/ior",
        m.ior.as_ref().is_none_or(|v| v.f64() > 0.0),
        "must be above zero",
    );
    let glow = m
        .emission
        .as_ref()
        .is_none_or(|p| p.0.iter().all(|v| v.f64() >= 0.0));
    must("/emission", glow, "can't be negative");
}

/// The pictures, height image, recipe and profile of a material.
fn inputs(p: &Package, m: &Material, content: &BTreeMap<String, Content>, find: &mut Finder<'_>) {
    for (channel, map) in &m.maps {
        let at = format!("/maps/{channel}");
        if !matches!(content.get(&map.resource), Some(Content::Picture(_))) {
            let why = format!("there is no picture {}", map.resource);
            find.add(Code::ResourceMissing, m.id, format!("{at}/resource"), why);
        }
        if let Some(why) = misread(channel, map) {
            find.add(Code::MaterialMap, m.id, at, why);
        }
    }
    let evidence = |source: &Source, at: &str, find: &mut Finder<'_>| {
        if !p.evidence.contains_key(&source.evidence) {
            let why = format!("there is no evidence {}", source.evidence);
            find.add(
                Code::ReferenceMissing,
                m.id,
                format!("{at}/source/evidence"),
                why,
            );
        }
    };
    if let Some(height) = &m.height {
        if height.low >= height.high {
            find.add(
                Code::MaterialMap,
                m.id,
                "/height/low",
                "low must be below high",
            );
        }
        match content.get(&height.resource) {
            Some(Content::Picture(picture)) if picture.is_height() => {}
            Some(Content::Picture(_)) => {
                let why = "a height image needs one 16-bit gray channel and no transparency";
                find.add(Code::MaterialMap, m.id, "/height/resource", why);
            }
            _ => {
                let why = format!("there is no picture {}", height.resource);
                find.add(Code::ResourceMissing, m.id, "/height/resource", why);
            }
        }
        evidence(&height.source, "/height", find);
    }
    if let Some(texture) = &m.texture {
        if content.get(&texture.resource) != Some(&Content::Recipe) {
            let why = format!("there is no texture recipe {}", texture.resource);
            find.add(Code::ResourceMissing, m.id, "/texture/resource", why);
        }
        evidence(&texture.source, "/texture", find);
    }
    if let Some(paint) = &m.profile {
        profile(p, paint, |code, at, why| {
            find.add(code, m.id, format!("/profile{at}"), why)
        });
    }
}

/// Why a map can't be read as its channel asks, if it can't.
fn misread(channel: &str, map: &Map) -> Option<&'static str> {
    let colour = map.channel == "rgb";
    match channel {
        "normal" if !colour || map.space != "data" => Some("a normal map is RGB in the data space"),
        "normal" => None,
        "base" | "emission" if !colour => Some("a colour map is RGB"),
        "base" | "emission" if map.space == "data" => Some("a colour map is linear or sRGB"),
        "base" | "emission" => None,
        _ if colour => Some("this map takes one channel"),
        _ if map.space == "srgb" => Some("this map is linear, not sRGB"),
        _ => None,
    }
}

/// The pictures that art regions place.
fn art(p: &Package, content: &BTreeMap<String, Content>, find: &mut Finder<'_>) {
    for (id, region) in &p.surfaces {
        if let crate::records::Scope::Art { art, .. } = &region.scope
            && !matches!(content.get(art), Some(Content::Picture(_)))
        {
            find.add(
                Code::ResourceMissing,
                *id,
                "/art",
                format!("there is no picture {art}"),
            );
        }
    }
}

fn variant(p: &Package, v: &Variant, find: &mut Finder<'_>) {
    let id: Uuid = v.id;
    if v.evidence.windows(2).any(|w| w[0] >= w[1]) {
        find.add(
            Code::JsonOrder,
            id,
            "/evidence",
            "the evidence is not sorted, or repeats",
        );
    }
    for (i, evidence) in v.evidence.iter().enumerate() {
        let at = format!("/evidence/{i}");
        match (p.evidence.get(evidence), &v.order) {
            (None, _) => {
                find.add(
                    Code::ReferenceMissing,
                    id,
                    at,
                    format!("there is no evidence {evidence}"),
                );
            }
            (Some(e), Some(order)) if !e.orders.contains(order) => {
                let why = format!("the evidence doesn't cover the order code {order}");
                find.add(Code::VariantOrder, id, at, why);
            }
            _ => {}
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    if let Some(i) = v.markings.iter().position(|m| !seen.insert(*m)) {
        find.add(
            Code::IdDuplicate,
            id,
            format!("/markings/{i}"),
            "the marking is there twice",
        );
    }
    for (i, pair) in v.bindings.windows(2).enumerate() {
        let key = |b: &crate::records::Binding| (b.state, b.path.clone(), b.region);
        let at = format!("/bindings/{}", i + 1);
        match key(&pair[0]).cmp(&key(&pair[1])) {
            std::cmp::Ordering::Less => {}
            std::cmp::Ordering::Equal => {
                find.add(Code::VariantBinding, id, at, "this region is bound twice");
            }
            std::cmp::Ordering::Greater => {
                find.add(Code::JsonOrder, id, at, "the bindings are not sorted");
            }
        }
    }
    for (i, b) in v.bindings.iter().enumerate() {
        let at = format!("/bindings/{i}");
        super::contacts::target(p, b.state, &b.path, b.region, id, &at, find);
        if !p.materials.contains_key(&b.material) {
            let why = format!("there is no material {}", b.material);
            find.add(Code::ReferenceMissing, id, format!("{at}/material"), why);
        }
    }
}
