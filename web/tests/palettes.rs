//! The page's palettes are the Qt app's, which no build checks: the two keep a table each.

use std::path::Path;

use subcheck_web::msg::Palette;

/// Each palette's colours in the order of the Qt table's columns.
const NAMES: [&str; 8] = [
    "old",
    "added",
    "old-tint",
    "added-tint",
    "pending",
    "mixed",
    "typo-badge",
    "timing-badge",
];

const ALL: usize = Palette::ALL.len() * 2 * NAMES.len();

/// What the words taken out are in on a Rich row's tile, which is dark on a light page too. The Qt app
/// has no column for it, since it is its dark `old`.
const IN_TILE: &str = "old-in-tile";

/// A colour of the page: its palette's key, whether it is for a dark page, its name and value.
type Colour = (String, bool, String, String);

fn read(path: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The Qt table's colours: palette by palette, light before dark.
fn qt() -> Vec<String> {
    let words = read("../gui/qt/src/words.cpp");
    let (_, table) = words
        .split_once("constexpr Row table[")
        .expect("words.cpp has the table");
    let (table, _) = table.split_once("\n};").expect("the table ends");
    let quoted = table.split('"').skip(1).step_by(2);
    quoted.map(String::from).collect()
}

/// What stands between `before` and `after` in `line`, if both do.
fn between<'a>(line: &'a str, before: &str, after: &str) -> Option<&'a str> {
    Some(line.split_once(before)?.1.split_once(after)?.0)
}

/// The page's colours, each by the selector and the media query it stands under.
fn web() -> Vec<Colour> {
    let (mut palette, mut dark) = (String::new(), false);
    let mut colours = Vec::new();
    for line in read("style/_palettes.scss").lines() {
        let line = line.trim();
        if let Some(key) = between(line, "[data-palette=\"", "\"] {") {
            (palette, dark) = (key.into(), false);
        } else if line == "@media (prefers-color-scheme: dark) {" {
            dark = true;
        } else if let Some(name) = between(line, "--", ":") {
            let value = between(line, ": ", ";").expect("a value, on the line of its name");
            colours.push((palette.clone(), dark, name.into(), value.into()));
        }
    }
    colours
}

#[test]
fn the_palettes_are_the_qt_apps() {
    let (qt, mut web) = (qt(), web());
    web.retain(|(_, _, name, _)| name != IN_TILE);
    assert_eq!(qt.len(), ALL, "in words.cpp");
    assert_eq!(web.len(), ALL, "in _palettes.scss");
    let mut qt = qt.into_iter();
    for palette in Palette::ALL {
        for dark in [false, true] {
            for name in NAMES {
                let colour = (
                    palette.key().to_string(),
                    dark,
                    name.to_string(),
                    qt.next().expect("counted above"),
                );
                assert!(web.contains(&colour), "_palettes.scss has no {colour:?}");
            }
        }
    }
}

#[test]
fn a_tile_has_its_palettes_dark_colour_for_what_is_taken_out() {
    let web = web();
    let named = |name| web.iter().filter(move |(_, _, of, _)| of == name);
    assert_eq!(named(IN_TILE).count(), Palette::ALL.len());
    for palette in Palette::ALL {
        let of = |name, is_dark| {
            let mut all =
                named(name).filter(|(of, dark, ..)| of == palette.key() && *dark == is_dark);
            let (.., value) = all
                .next()
                .unwrap_or_else(|| panic!("{palette:?} has no {name}"));
            value
        };
        assert_eq!(of(IN_TILE, false), of("old", true), "{palette:?}");
    }
}
