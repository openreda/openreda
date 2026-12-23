//! Putting a model that was read into a built one as a product of its own (step.md, "Each
//! embedded model is written from its parsed records"): the model's records are copied in
//! renumbered, in millimetres and under the builder's AP214 application context, and its
//! top products are placed in a new product that names it.

use std::collections::HashSet;

use super::{AssemblyBuilder, ProductId, Rgba};
use crate::Transform;
use crate::mesh::assembly::product_name;
use crate::model::StepModel;
use crate::records::*;

impl AssemblyBuilder {
    /// Adds `model` (as read: any units, any protocol) as a product named `name`, which
    /// holds the model's top products at their own placements, and any shape no product of
    /// it reaches. Its lengths are converted to millimetres, and its application context
    /// and protocol are the builder's AP214 ones. With `material`, every colour of the
    /// model is dropped and each of its solids is styled in `material` instead.
    ///
    /// A model that draws nothing is still added: its records are what it is.
    pub fn model(&mut self, model: &StepModel, name: &str, material: Option<Rgba>) -> ProductId {
        let mut src = model.clone();
        src.to_millimetres();
        let wrapper = self.product(name);
        let range = self.copy(&src, material.is_some());
        let m = &self.m;
        let ids = || range.clone().map(RecordId::from_index);

        let children: HashSet<RecordId> = ids()
            .filter_map(|id| m.get::<NextAssemblyUsageOccurrence>(id))
            .map(|n| n.related_product_definition)
            .collect();
        let shape_of = |pd: RecordId| {
            ids()
                .filter_map(|id| m.get::<ShapeDefinitionRepresentation>(id))
                .find(|sdr| {
                    m.get::<ProductDefinitionShape>(sdr.definition)
                        .is_some_and(|pds| pds.definition == pd)
                })
                .map(|sdr| sdr.used_representation)
                .filter(|&rep| m.get::<Representation>(rep).is_some())
        };
        let tops: Vec<(RecordId, RecordId, String)> = ids()
            .filter(|id| m.get::<ProductDefinition>(*id).is_some() && !children.contains(id))
            .filter_map(|pd| shape_of(pd).map(|rep| (pd, rep, product_name(m, pd))))
            .collect();
        let loose = self.loose_shapes(range.clone());
        let solids: Vec<RecordId> = if material.is_some() {
            ids()
                .filter_map(|id| m.get::<Representation>(id))
                .filter(|r| is_shape(r.kind))
                .flat_map(|r| r.items.iter().copied())
                .flat_map(|item| styled_parts(m, item))
                .collect()
        } else {
            Vec::new()
        };

        for (definition, shape, occurrence) in tops {
            let origin = self.axis([0.0; 3], None, None);
            if let Some(r) = self.m.get_mut::<Representation>(shape) {
                r.items.push(origin);
            }
            let child = ProductId {
                definition,
                shape,
                origin,
            };
            self.place(wrapper, child, &occurrence, &Transform::IDENTITY);
        }
        for rep in loose {
            self.m.add(ShapeRepresentationRelationship {
                name: String::new(),
                description: String::new(),
                rep_1: wrapper.shape,
                rep_2: rep,
            });
        }
        if let Some(colour) = material {
            for item in solids {
                self.colour(item, colour);
            }
        }
        wrapper
    }

    /// Appends what `src`'s roots reach, renumbered, and returns the range of indices it
    /// took. Its application context becomes the builder's, and its protocol definition is
    /// left out (the builder declares AP214). With `unstyled`, its styles are left out too.
    fn copy(&mut self, src: &StepModel, unstyled: bool) -> std::ops::Range<usize> {
        let records = src.records();
        let n = records.len();
        let root = |r: &Record| {
            r.is_root()
                && !matches!(r, Record::ApplicationProtocolDefinition(_))
                && !(unstyled && is_style(r))
        };
        let mut keep = vec![false; n];
        let mut stack: Vec<usize> = (0..n).filter(|&i| root(&records[i])).collect();
        for &i in &stack {
            keep[i] = true;
        }
        while let Some(i) = stack.pop() {
            records[i].refs(&mut |id| {
                let j = id.index();
                if j < n && !keep[j] {
                    keep[j] = true;
                    stack.push(j);
                }
            });
        }
        let start = self.m.records().len();
        let mut new_id = vec![None; n];
        let mut next = start;
        for i in 0..n {
            if !keep[i] {
                continue;
            }
            new_id[i] = Some(if matches!(records[i], Record::ApplicationContext(_)) {
                self.application
            } else {
                next += 1;
                RecordId::from_index(next - 1)
            });
        }
        for i in (0..n).filter(|&i| keep[i]) {
            if matches!(records[i], Record::ApplicationContext(_)) {
                continue;
            }
            let mut record = records[i].clone();
            record.refs_mut(&mut |id| {
                *id = new_id[id.index()].expect("a kept record's references are kept");
            });
            self.m.add(record);
        }
        start..self.m.records().len()
    }

    /// The shapes among `range` that draw something and that no product reaches: neither
    /// a product's own shape nor tied to one, nor placed in an assembly or by a mapped item.
    fn loose_shapes(&self, range: std::ops::Range<usize>) -> Vec<RecordId> {
        let m = &self.m;
        let ids = || range.clone().map(RecordId::from_index);
        let mut reached: Vec<RecordId> = ids()
            .filter_map(|id| m.get::<ShapeDefinitionRepresentation>(id))
            .map(|sdr| sdr.used_representation)
            .collect();
        let links: Vec<(RecordId, RecordId)> = ids()
            .filter_map(|id| m.get::<ShapeRepresentationRelationship>(id))
            .map(|srr| (srr.rep_1, srr.rep_2))
            .collect();
        let mut i = 0;
        while i < reached.len() {
            let at = reached[i];
            for &(a, b) in &links {
                let other = if a == at {
                    b
                } else if b == at {
                    a
                } else {
                    continue;
                };
                if !reached.contains(&other) {
                    reached.push(other);
                }
            }
            i += 1;
        }
        for id in ids() {
            if let Some(t) = m.get::<ShapeRepresentationTransformation>(id) {
                reached.extend([t.rep_1, t.rep_2]);
            }
            if let Some(map) = m.get::<RepresentationMap>(id) {
                reached.push(map.mapped_representation);
            }
        }
        ids()
            .filter(|id| !reached.contains(id))
            .filter(|&id| {
                m.get::<Representation>(id).is_some_and(|r| {
                    is_shape(r.kind)
                        && r.items.iter().any(|&item| {
                            !styled_parts(m, item).is_empty() || m.get::<MappedItem>(item).is_some()
                        })
                })
            })
            .collect()
    }
}

/// A record that colours a model: a styled item, or the presentation that gathers them.
fn is_style(r: &Record) -> bool {
    match r {
        Record::StyledItem(_)
        | Record::OverRidingStyledItem(_)
        | Record::ContextDependentOverRidingStyledItem(_) => true,
        Record::Representation(rep) => {
            !is_shape(rep.kind) && rep.kind != RepresentationKind::Definitional
        }
        _ => false,
    }
}

/// Whether a representation of this kind holds shape, rather than styles.
fn is_shape(kind: RepresentationKind) -> bool {
    !matches!(
        kind,
        RepresentationKind::MechanicalDesignGeometricPresentation
            | RepresentationKind::DraughtingModel
            | RepresentationKind::Definitional
    )
}

/// What to style so a shape item is drawn in one colour: a solid itself, or each shell of
/// a surface model (a reader colours a shell of one by the shell's style). Nothing for an
/// item that draws no solid.
fn styled_parts(m: &StepModel, item: RecordId) -> Vec<RecordId> {
    if m.get::<SolidBrep>(item).is_some()
        || m.get::<BrepWithVoids>(item).is_some()
        || m.get::<Shell>(item).is_some()
    {
        vec![item]
    } else if let Some(s) = m.get::<ShellBasedSurfaceModel>(item) {
        s.sbsm_boundary.clone()
    } else {
        Vec::new()
    }
}
