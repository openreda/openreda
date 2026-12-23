//! A Net's routing memory as the routing Tools and `pcb.track.route` read it:
//! the width and drilled Via size stored on the Net
//! as `routing {width, via}`. It is clipped where it is used, to the limits in hand, and
//! the clip never changes what is stored. A Micro Via never takes it.

use reda_model::geom::Nm;
use reda_model::{PcbDocument, RememberedVia, Uuid, ViaDiameter, ViaType};
use serde_json::{Value, json};

use crate::rules::{via_ranges_in, via_starting_size_in};

/// The width `net` remembers, as stored (unclipped).
pub fn remembered_width(pcb: &PcbDocument, net: Option<Uuid>) -> Option<Nm> {
    pcb.net(net?)?.routing.width
}

/// The Via size `net` remembers, as stored (unclipped).
pub fn remembered_via_size(pcb: &PcbDocument, net: Option<Uuid>) -> Option<RememberedVia> {
    pcb.net(net?)?.routing.via
}

/// The size `net` remembers for a Via of `kind`, clipped to the limits for its drilling
/// method; `None` when nothing is remembered or `kind` is a Micro Via.
pub fn remembered_via(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    kind: &ViaType,
) -> Option<(ViaDiameter, Nm)> {
    remembered_via_in(pcb, net, kind, &[])
}

/// [`remembered_via`] for a Via whose centre is inside `areas`, highest rank first: clipped
/// to the areas' limits.
pub fn remembered_via_in(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    kind: &ViaType,
    areas: &[Uuid],
) -> Option<(ViaDiameter, Nm)> {
    if kind.micro {
        return None;
    }
    let size = remembered_via_size(pcb, net)?;
    let (diameters, holes) = via_ranges_in(pcb, net, kind, areas);
    Some((
        ViaDiameter::from(diameters.clip(size.diameter)),
        holes.clip(size.hole),
    ))
}

/// The size a new Via of `kind` on `net` starts at: the remembered size when `remember`
/// (and the Via is drilled), else its starting size.
pub fn via_start(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    kind: &ViaType,
    remember: bool,
) -> (ViaDiameter, Nm) {
    via_start_in(pcb, net, kind, remember, &[])
}

/// [`via_start`] for a Via whose centre is inside `areas`, highest rank first: its
/// starting size takes the areas' `via_size`.
pub fn via_start_in(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    kind: &ViaType,
    remember: bool,
    areas: &[Uuid],
) -> (ViaDiameter, Nm) {
    remember
        .then(|| remembered_via_in(pcb, net, kind, areas))
        .flatten()
        .unwrap_or_else(|| via_starting_size_in(pcb, net, kind, areas))
}

/// What the `user` width mode gives on `net`: with `remember` on, the Net's remembered
/// width (so `user` exists only on a Net that has one); off, the board's last chosen
/// width `board`, as in v0.1.
pub fn user_width(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    remember: bool,
    board: Option<Nm>,
) -> Option<Nm> {
    if remember {
        remembered_width(pcb, net)
    } else {
        board
    }
}

/// The `pcb.net.set_routing` step that remembers `width` and `via` on `net`, for a
/// route's batch; `None` when there is nothing to remember.
pub fn remember_step(
    net: Option<Uuid>,
    width: Option<Nm>,
    via: Option<RememberedVia>,
) -> Option<Value> {
    let net = net?;
    if width.is_none() && via.is_none() {
        return None;
    }
    let mut params = json!({ "nets": [net] });
    if let Some(width) = width {
        params["width"] = json!(width.0);
    }
    if let Some(via) = via {
        params["via"] = json!({ "diameter": via.diameter.0, "hole": via.hole.0 });
    }
    Some(json!({ "id": "pcb.net.set_routing", "params": params }))
}
