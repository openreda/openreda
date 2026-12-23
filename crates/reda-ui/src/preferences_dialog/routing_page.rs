//! The Interactive Routing page, drawn by hand under headings:
//! every
//! `pcb.route.*` and `pcb.drag.*` Preference sits under the heading the spec gives it, in
//! the spec's order. A key the build has not added yet is left out, and so is a heading
//! with none of its keys; a key added without a place here fails the page's test.

/// The page's headings, in order, each with its keys in order. A key ending in `.` takes
/// every key under it.
pub const HEADINGS: &[(&str, &[&str])] = &[
    (
        "pref-routing-obstacles",
        &[
            "pcb.route.obstacle_mode",
            "pcb.route.obstacle_modes",
            "pcb.route.push_vias",
            "pcb.route.auto_shrink",
            "pcb.route.follow_previous",
            "pcb.route.clearance_display",
        ],
    ),
    (
        "pref-routing-smoothing",
        &[
            "pcb.route.smoothing",
            "pcb.route.smoothing_neighbours",
            "pcb.route.pad_entry_stability",
            "pcb.route.loop_removal",
            "pcb.route.remove_antennas",
            "pcb.route.remove_loops_through_vias",
        ],
    ),
    (
        "pref-routing-corners",
        &[
            "pcb.route.arc_radius",
            "pcb.route.hugging_style",
            "pcb.route.min_arc_ratio",
        ],
    ),
    (
        "pref-routing-width-and-vias",
        &[
            "pcb.route.width_mode",
            "pcb.route.remember_per_net",
            "pcb.route.pickup_width",
            "pcb.route.favourite_widths",
            "pcb.route.auto_terminate",
            "pcb.route.via_stagger",
        ],
    ),
    (
        "pref-routing-differential-pairs",
        &[
            "pcb.route.pair_width_mode",
            "pcb.route.pair_gap_mode",
            "pcb.route.pair_via_pattern",
            "pcb.route.pair_split",
        ],
    ),
    (
        "pref-routing-multi-track",
        &[
            "pcb.route.bundle_spacing",
            "pcb.route.bundle_spacing.",
            "pcb.route.bundle_via_pattern",
        ],
    ),
    ("pref-routing-gauge", &["pcb.route.show_gauge"]),
    (
        "pref-routing-dragging",
        &["pcb.drag.preserve_angle", "pcb.drag.keep_coupled"],
    ),
];

/// Where `key` goes on the page: its heading's index and its own place under it.
pub fn place(key: &str) -> Option<(usize, usize)> {
    HEADINGS.iter().enumerate().find_map(|(h, (_, keys))| {
        keys.iter()
            .position(|k| *k == key || (k.ends_with('.') && key.starts_with(k)))
            .map(|at| (h, at))
    })
}

/// The heading `key` sits under, in the window's language.
pub fn heading(key: &str) -> Option<String> {
    place(key).map(|(h, _)| crate::i18n::translate(HEADINGS[h].0, &[]))
}

/// The page's keys in the order the page shows them: by heading, then as the heading
/// lists them. Keys with no place go last.
pub fn arrange(keys: &mut [String]) {
    keys.sort_by_key(|k| place(k).unwrap_or((usize::MAX, 0)));
}
