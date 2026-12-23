//! Material colours: the defaults the Preferences start from, and the colour names a
//! Stackup's mask and silkscreen fields are matched against.

use reda_model::{Material, NamedMaterial};
use reda_render::Rgba;

/// The material colours a Stackup doesn't name (3d-view.md#preferences). The 3D view
/// Preferences (`pcb.view3d.colour.*`) fill these in; [`Default`] is their defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Colours {
    /// Solder mask: green.
    pub mask: Rgba,
    /// Silkscreen: white.
    pub silk: Rgba,
    /// Surface finish on Pads: gold.
    pub finish: Rgba,
    /// Board core, at the edge and in holes: FR-4 tan.
    pub core: Rgba,
}

impl Default for Colours {
    fn default() -> Colours {
        Colours {
            mask: GREEN,
            silk: WHITE,
            finish: Rgba::rgb(0xd4, 0xaf, 0x37),
            core: Rgba::rgb(0xb5, 0xa6, 0x5a),
        }
    }
}

/// Bare copper, on the outer Layers away from the Pads.
pub const COPPER: Rgba = Rgba::rgb(0xc8, 0x75, 0x33);

/// How opaque the solder mask film is: a little of the copper and board under it shows
/// through, as on a real board.
pub const MASK_ALPHA: u8 = 0xd9;

/// A Stand-in Body: muted grey, translucent, so it reads as a stand-in (bodies.md).
pub const STAND_IN: Rgba = Rgba([0x9a, 0x9e, 0xa6, 0x8c]);

/// A Height Area's prism: the 2D canvas's Keepout yellow, see-through, so the Components
/// inside it show.
pub const HEIGHT_AREA: Rgba = Rgba([0xd4, 0xc0, 0x3c, 0x59]);

const GREEN: Rgba = Rgba::rgb(0x2e, 0x7d, 0x32);
const WHITE: Rgba = Rgba::rgb(0xf5, 0xf5, 0xf5);

/// The colours a mask or silkscreen colour field may name, as the fab houses' option
/// lists spell them (`reda-output`'s Fab Preset suggestions).
const KNOWN: [(&str, Rgba); 7] = [
    ("green", GREEN),
    ("red", Rgba::rgb(0xb7, 0x1c, 0x1c)),
    ("blue", Rgba::rgb(0x15, 0x65, 0xc0)),
    ("black", Rgba::rgb(0x21, 0x21, 0x21)),
    ("white", WHITE),
    ("yellow", Rgba::rgb(0xf9, 0xa8, 0x25)),
    ("purple", Rgba::rgb(0x6a, 0x1b, 0x9a)),
];

/// The colour a Stackup's colour field names, if it names a known one: a word of the
/// text, in any case, is a known colour's name ("Green", "Matte black", "matt-green").
/// The first such word counts. Anything else, `None` and blank are not known.
pub fn known_colour(text: Option<&str>) -> Option<Rgba> {
    let text = text?.to_lowercase();
    text.split(|c: char| !c.is_alphanumeric())
        .find_map(|word| KNOWN.iter().find(|(name, _)| *name == word))
        .map(|(_, colour)| *colour)
}

/// The colour an Extruded Body of `material` is drawn in (bodies.md#materials): each
/// named Material its own, glass see-through, a custom colour as given and opaque.
pub fn material_colour(material: Material) -> Rgba {
    match material {
        Material::Named(named) => match named {
            NamedMaterial::BlackPlastic => Rgba::rgb(0x26, 0x26, 0x28),
            NamedMaterial::GreyPlastic => Rgba::rgb(0x8a, 0x8c, 0x90),
            NamedMaterial::Tin => Rgba::rgb(0xc9, 0xcb, 0xcf),
            NamedMaterial::Gold => Rgba::rgb(0xd4, 0xaf, 0x37),
            NamedMaterial::Copper => COPPER,
            NamedMaterial::Ceramic => Rgba::rgb(0xec, 0xe6, 0xd4),
            NamedMaterial::Glass => Rgba([0xcf, 0xe6, 0xee, 0x66]),
        },
        Material::Custom(custom) => {
            let [r, g, b] = custom.colour.0;
            Rgba::rgb(r, g, b)
        }
    }
}
