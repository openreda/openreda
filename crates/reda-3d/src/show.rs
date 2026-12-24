//! How a 3D view draws its Scene: the
//! Show set switches each kind on or off and fades it, and a selected object takes the
//! selection colour, as in 2D. A Board Image takes the same Show set.

use std::collections::BTreeSet;
use std::sync::Arc;

use reda_model::Uuid;
use reda_render::{Rgba, SurfaceMaterial};

use crate::scene::{Scene, SceneMesh, ShowKind, Source};

/// How far a selected object's colour is lifted towards white: as the 2D canvas lifts a
/// selected shape's (`reda-render`'s `scene.wgsl`).
pub const SELECTED_LIFT: f64 = 0.35;

/// One row of the Show set: a switch and an opacity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    pub on: bool,
    /// 0 (clear) to 1 (as built), scaling the kind's own alpha.
    pub opacity: f32,
}

impl Default for Row {
    fn default() -> Row {
        Row {
            on: true,
            opacity: 1.0,
        }
    }
}

/// The Show set: a [`Row`] for each of Bodies, Silkscreen, Copper and Board, and a switch
/// each for the solder mask, Height Areas and Missing Models. Everything is on at full
/// opacity by default, but Height Areas and Missing Models, which are off.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Show {
    pub bodies: Row,
    pub silkscreen: Row,
    pub copper: Row,
    pub board: Row,
    pub solder_mask: bool,
    pub height_areas: bool,
    /// Whether an editor marks the Components whose Models are missing
    /// ([`Scene::missing`]). The mark is the editor's own: no mesh is made for it.
    pub missing_models: bool,
}

impl Default for Show {
    fn default() -> Show {
        Show {
            bodies: Row::default(),
            silkscreen: Row::default(),
            copper: Row::default(),
            board: Row::default(),
            solder_mask: true,
            height_areas: false,
            missing_models: false,
        }
    }
}

impl Show {
    /// The row of `kind`; the opacity of a kind with a switch only is always 1.
    pub fn row(&self, kind: ShowKind) -> Row {
        match kind {
            ShowKind::Bodies => self.bodies,
            ShowKind::Silkscreen => self.silkscreen,
            ShowKind::Copper => self.copper,
            ShowKind::Board => self.board,
            ShowKind::SolderMask => Row {
                on: self.solder_mask,
                opacity: 1.0,
            },
            ShowKind::HeightAreas => Row {
                on: self.height_areas,
                opacity: 1.0,
            },
            ShowKind::MissingModels => Row {
                on: self.missing_models,
                opacity: 1.0,
            },
        }
    }

    /// Switches `kind` and sets its opacity, each when given. Refuses an opacity outside
    /// 0 to 1, or one for a kind with a switch only, and changes nothing then.
    pub fn set(
        &mut self,
        kind: ShowKind,
        on: Option<bool>,
        opacity: Option<f32>,
    ) -> Result<(), String> {
        if let Some(o) = opacity {
            if !kind.fades() {
                return Err(format!("{} has a switch only, no opacity", kind.name()));
            }
            if !(0.0..=1.0).contains(&o) {
                return Err(format!("the opacity {o} is not between 0 and 1"));
            }
        }
        let row = match kind {
            ShowKind::Bodies => &mut self.bodies,
            ShowKind::Silkscreen => &mut self.silkscreen,
            ShowKind::Copper => &mut self.copper,
            ShowKind::Board => &mut self.board,
            ShowKind::SolderMask | ShowKind::HeightAreas | ShowKind::MissingModels => {
                let switch = match kind {
                    ShowKind::SolderMask => &mut self.solder_mask,
                    ShowKind::HeightAreas => &mut self.height_areas,
                    _ => &mut self.missing_models,
                };
                if let Some(on) = on {
                    *switch = on;
                }
                return Ok(());
            }
        };
        if let Some(on) = on {
            row.on = on;
        }
        if let Some(o) = opacity {
            row.opacity = o;
        }
        Ok(())
    }

    /// The materials `mesh` is drawn in, its object `selected` or not: its own finishes,
    /// faded and in the selection colour. `None` when it is not drawn: its kind is off, or
    /// it is inner copper inside a board shown opaque, which hides it.
    pub fn materials(&self, mesh: &SceneMesh, selected: bool) -> Option<Arc<[SurfaceMaterial]>> {
        let row = self.row(mesh.source.kind());
        let hidden_inside = matches!(mesh.source, Source::InnerCopper(_))
            && self.board.on
            && self.board.opacity >= 1.0;
        if !row.on || hidden_inside {
            return None;
        }
        if row.opacity == 1.0 && !selected {
            return Some(mesh.materials.clone());
        }
        let shown = |material: &SurfaceMaterial| {
            let mut colour = material.base;
            colour.0[3] = (f32::from(colour.0[3]) * row.opacity).round() as u8;
            material.recoloured(match selected {
                true => selected_colour(colour),
                false => colour,
            })
        };
        Some(mesh.materials.iter().map(shown).collect())
    }
}

/// `colour` as a selected object shows it: lifted [`SELECTED_LIFT`] of the way to white,
/// its alpha kept.
pub fn selected_colour(colour: Rgba) -> Rgba {
    let [r, g, b, a] = colour.0;
    let lift = |c: u8| (f64::from(c) + (255.0 - f64::from(c)) * SELECTED_LIFT).round() as u8;
    Rgba([lift(r), lift(g), lift(b), a])
}

impl Scene {
    /// The Scene as a view draws it with `show` and the objects `selected`: the meshes not
    /// drawn left out, the rest in the colours they are drawn in.
    pub fn styled(&self, show: &Show, selected: &BTreeSet<Uuid>) -> Scene {
        let meshes = self.meshes.iter().filter_map(|m| {
            let selected = m.object.is_some_and(|o| selected.contains(&o));
            let materials = show.materials(m, selected)?;
            Some(SceneMesh {
                materials,
                ..m.clone()
            })
        });
        Scene {
            document: self.document,
            meshes: meshes.collect(),
            missing: self.missing.clone(),
            shapes: self.shapes.clone(),
            pending: self.pending,
        }
    }
}
