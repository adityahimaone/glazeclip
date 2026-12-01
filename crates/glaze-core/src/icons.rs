//! Crisp 24×24 vector icons for GlazeClip chrome, settings, cards, and context menus.
//!
//! Zero emojis anywhere in the UI: every glyph is defined as pure SVG path data on
//! a 24×24 coordinate box and lowered via [`crate::svgpath::parse`] for Core Graphics
//! and Direct2D rendering.
//!
//! Conventions:
//! - Stroked parts (`fill: false`) use [`STROKE`] (2.0 units in 24×24 space) with round caps/joins.
//! - Filled parts (`fill: true`) use the non-zero winding rule.
//! - Every subpath begins with `M`, including immediately after `Z`.

/// Nominal icon viewbox size in vector units (`24 × 24`).
pub const VIEWBOX: f32 = 24.0;

/// Default stroke width in 24×24 vector units (round cap, round join).
pub const STROKE: f32 = 2.0;

/// A single stroked or filled SVG path fragment belonging to a [`GlazeIcon`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    pub d: &'static str,
    pub fill: bool,
}

const fn s(d: &'static str) -> Part {
    Part { d, fill: false }
}

const fn f(d: &'static str) -> Part {
    Part { d, fill: true }
}

const CIRCLE_9: &str = "M3 12a9 9 0 1 0 18 0a9 9 0 1 0-18 0";
const STAR_PATH: &str = "M12 3l2.6 5.6 6.1.7-4.5 4.2 1.2 6-5.4-3-5.4 3 1.2-6L3.3 9.3l6.1-.7Z";
const LOCK_BODY: &str =
    "M6.5 11h11A1.5 1.5 0 0 1 19 12.5v6a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 5 18.5v-6A1.5 1.5 0 0 1 6.5 11z";

macro_rules! p {
    ($($part:expr),* $(,)?) => {{
        const PARTS: &[Part] = &[$($part),*];
        PARTS
    }};
}

/// All vector icons used across GlazeClip v0.3 chrome, settings, cards, and menus.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GlazeIcon {
    // Chrome & Navigation
    Clock,
    Star,
    StarFill,
    MoreDots,
    Plus,
    Lock,
    Unlock,
    Search,
    ChevronDown,
    Pin,
    PinFill,
    MoveArrows,
    WindowFrame,
    Gear,

    // Settings Sidebar Tiles
    Eye,
    Dock,
    Folder,
    Shield,
    Sync,
    Info,
    Download,

    // Card Types & Context Menu
    Copy,
    Paste,
    PlainText,
    View,
    Edit,
    Transform,
    Link,
    Image,
    File,
    Code,
    Palette,
    Trash,
    Check,
    CheckCircle,
    Sparkles,
    Share,

    // Platform Origin Badges (ADR-042)
    PlatformMac,
    PlatformWindows,
}

impl GlazeIcon {
    /// Complete slice of every [`GlazeIcon`] variant.
    pub const fn all() -> &'static [Self] {
        &[
            Self::Clock,
            Self::Star,
            Self::StarFill,
            Self::MoreDots,
            Self::Plus,
            Self::Lock,
            Self::Unlock,
            Self::Search,
            Self::ChevronDown,
            Self::Pin,
            Self::PinFill,
            Self::MoveArrows,
            Self::WindowFrame,
            Self::Gear,
            Self::Eye,
            Self::Dock,
            Self::Folder,
            Self::Shield,
            Self::Sync,
            Self::Info,
            Self::Download,
            Self::Copy,
            Self::Paste,
            Self::PlainText,
            Self::View,
            Self::Edit,
            Self::Transform,
            Self::Link,
            Self::Image,
            Self::File,
            Self::Code,
            Self::Palette,
            Self::Trash,
            Self::Check,
            Self::CheckCircle,
            Self::Sparkles,
            Self::Share,
            Self::PlatformMac,
            Self::PlatformWindows,
        ]
    }

    /// Returns the 24×24 SVG path [`Part`] list for this icon.
    pub const fn parts(self) -> &'static [Part] {
        match self {
            // --- Chrome & Navigation ---
            Self::Clock => p![s(CIRCLE_9), s("M12 7.5V12l3 2")],
            Self::Star => p![s(STAR_PATH)],
            Self::StarFill => p![f(STAR_PATH)],
            Self::MoreDots => p![
                f("M3.9 12a1.6 1.6 0 1 0 3.2 0a1.6 1.6 0 1 0-3.2 0"),
                f("M10.4 12a1.6 1.6 0 1 0 3.2 0a1.6 1.6 0 1 0-3.2 0"),
                f("M16.9 12a1.6 1.6 0 1 0 3.2 0a1.6 1.6 0 1 0-3.2 0"),
            ],
            Self::Plus => p![s("M12 5v14"), s("M5 12h14")],
            Self::Lock => p![s(LOCK_BODY), s("M8 11V8a4 4 0 0 1 8 0v3")],
            Self::Unlock => p![s(LOCK_BODY), s("M8 11V8a4 4 0 0 1 7.6-1.7")],
            Self::Search => p![
                s("M4.5 10.5a6 6 0 1 0 12 0a6 6 0 1 0-12 0"),
                s("M15 15l4.5 4.5"),
            ],
            Self::ChevronDown => p![s("M6 9l6 6 6-6")],
            Self::Pin => p![s("M9 4h6l-1 5.5 3 3V14H7v-1.5l3-3z"), s("M12 14v6")],
            Self::PinFill => p![f("M9 4h6l-1 5.5 3 3V14H7v-1.5l3-3z"), s("M12 14v6")],
            Self::MoveArrows => p![
                s("M12 3.5v17"),
                s("M3.5 12h17"),
                s("M9.5 6L12 3.5 14.5 6"),
                s("M9.5 18L12 20.5 14.5 18"),
                s("M6 9.5L3.5 12 6 14.5"),
                s("M18 9.5L20.5 12 18 14.5"),
            ],
            Self::WindowFrame => p![
                s("M5 4.5h14a2 2 0 0 1 2 2v11a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-11a2 2 0 0 1 2-2z"),
                s("M3 9h18"),
                f("M5.6 6.75a.9.9 0 1 0 1.8 0a.9.9 0 1 0-1.8 0"),
                f("M8.6 6.75a.9.9 0 1 0 1.8 0a.9.9 0 1 0-1.8 0"),
            ],
            Self::Gear => p![
                s("M10.25 5.22L10.43 2.63A9.5 9.5 0 0 1 13.57 2.63L13.75 5.22A7 7 0 0 1 15.55 5.97L17.52 4.27A9.5 9.5 0 0 1 19.73 6.48L18.03 8.45A7 7 0 0 1 18.78 10.25L21.37 10.43A9.5 9.5 0 0 1 21.37 13.57L18.78 13.75A7 7 0 0 1 18.03 15.55L19.73 17.52A9.5 9.5 0 0 1 17.52 19.73L15.55 18.03A7 7 0 0 1 13.75 18.78L13.57 21.37A9.5 9.5 0 0 1 10.43 21.37L10.25 18.78A7 7 0 0 1 8.45 18.03L6.48 19.73A9.5 9.5 0 0 1 4.27 17.52L5.97 15.55A7 7 0 0 1 5.22 13.75L2.63 13.57A9.5 9.5 0 0 1 2.63 10.43L5.22 10.25A7 7 0 0 1 5.97 8.45L4.27 6.48A9.5 9.5 0 0 1 6.48 4.27L8.45 5.97A7 7 0 0 1 10.25 5.22Z"),
                s("M9 12a3 3 0 1 0 6 0a3 3 0 1 0-6 0"),
            ],

            // --- Settings Sidebar Tiles ---
            Self::Eye => p![
                s("M2.5 12s3.5-6.5 9.5-6.5 9.5 6.5 9.5 6.5-3.5 6.5-9.5 6.5S2.5 12 2.5 12z"),
                s("M9.2 12a2.8 2.8 0 1 0 5.6 0a2.8 2.8 0 1 0-5.6 0"),
            ],
            Self::Dock => p![
                s("M5 4.5h14a2 2 0 0 1 2 2v11a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-11a2 2 0 0 1 2-2z"),
                s("M3 15h18"),
                s("M9 17.25h6"),
            ],
            Self::Folder => p![s(
                "M3.5 7.5A1.5 1.5 0 0 1 5 6h4l2 2h8a1.5 1.5 0 0 1 1.5 1.5v8A1.5 1.5 0 0 1 19 19H5a1.5 1.5 0 0 1-1.5-1.5z"
            )],
            Self::Shield => p![s(
                "M12 3L4.5 6v5.5c0 4.6 3.1 8.5 7.5 9.5 4.4-1 7.5-4.9 7.5-9.5V6L12 3z"
            )],
            Self::Sync => p![
                s("M20 11a8 8 0 0 0-14.5-4.6L4 8"),
                s("M4 4v4h4"),
                s("M4 13a8 8 0 0 0 14.5 4.6L20 16"),
                s("M20 20v-4h-4"),
            ],
            Self::Info => p![
                s(CIRCLE_9),
                s("M12 11.5v5"),
                f("M10.9 8.2a1.1 1.1 0 1 0 2.2 0a1.1 1.1 0 1 0-2.2 0"),
            ],
            Self::Download => p![
                s("M12 4v10.5"),
                s("M7.5 10L12 14.5 16.5 10"),
                s("M4.5 16v2.5A1.5 1.5 0 0 0 6 20h12a1.5 1.5 0 0 0 1.5-1.5V16"),
            ],

            // --- Card Types & Context Menu ---
            Self::Copy => p![
                s("M9.5 8.5h9A1.5 1.5 0 0 1 20 10v9.5a1.5 1.5 0 0 1-1.5 1.5h-9A1.5 1.5 0 0 1 8 19.5V10a1.5 1.5 0 0 1 1.5-1.5z"),
                s("M16 8.5v-3A1.5 1.5 0 0 0 14.5 4h-9A1.5 1.5 0 0 0 4 5.5V15a1.5 1.5 0 0 0 1.5 1.5H8"),
            ],
            Self::Paste => p![
                s("M9 3.5h6a1 1 0 0 1 1 1V6a1 1 0 0 1-1 1H9a1 1 0 0 1-1-1V4.5a1 1 0 0 1 1-1z"),
                s("M16 5h1.5A1.5 1.5 0 0 1 19 6.5v13a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 5 19.5v-13A1.5 1.5 0 0 1 6.5 5H8"),
            ],
            Self::PlainText => p![s("M4.5 6.5h15"), s("M4.5 12h15"), s("M4.5 17.5h9.5")],
            Self::View => p![
                s("M4.5 9V5.5A1 1 0 0 1 5.5 4.5H9"),
                s("M15 4.5h3.5a1 1 0 0 1 1 1V9"),
                s("M19.5 15v3.5a1 1 0 0 1-1 1H15"),
                s("M9 19.5H5.5a1 1 0 0 1-1-1V15"),
                s("M9 12a3 3 0 1 0 6 0a3 3 0 1 0-6 0"),
            ],
            Self::Edit => p![
                s("M4 20h4l11.2-11.2a1.8 1.8 0 0 0 0-2.6L17.8 4.8a1.8 1.8 0 0 0-2.6 0L4 16v4z"),
                s("M13.5 6.5l4 4"),
            ],
            Self::Transform => p![
                s("M4 6h10"),
                s("M18 6h2"),
                s("M16 4v4"),
                s("M4 12h4"),
                s("M12 12h8"),
                s("M10 10v4"),
                s("M4 18h12"),
                s("M18 16v4"),
            ],
            Self::Link => p![
                s("M10 14a4 4 0 0 0 5.66 0l2.83-2.83a4 4 0 0 0-5.66-5.66L11.2 7.14"),
                s("M14 10a4 4 0 0 0-5.66 0L5.51 12.83a4 4 0 0 0 5.66 5.66l1.63-1.63"),
            ],
            Self::Image => p![
                s("M5 4.5h14a1.5 1.5 0 0 1 1.5 1.5v12a1.5 1.5 0 0 1-1.5 1.5H5A1.5 1.5 0 0 1 3.5 18V6A1.5 1.5 0 0 1 5 4.5z"),
                s("M3.5 16l4.8-4.8a1.2 1.2 0 0 1 1.7 0L14.5 15.7"),
                s("M12.8 14l2.2-2.2a1.2 1.2 0 0 1 1.7 0L20.5 15.6"),
                f("M7.3 8.8a1.3 1.3 0 1 0 2.6 0a1.3 1.3 0 1 0-2.6 0"),
            ],
            Self::File => p![
                s("M7.5 3H14l5 5v11.5a1.5 1.5 0 0 1-1.5 1.5h-10A1.5 1.5 0 0 1 6 19.5v-15A1.5 1.5 0 0 1 7.5 3z"),
                s("M14 3v5h5"),
            ],
            Self::Code => p![
                s("M8.5 7.5L3.5 12l5 4.5"),
                s("M15.5 7.5l5 4.5-5 4.5"),
                s("M13.5 5.5l-3 13"),
            ],
            Self::Palette => p![
                s("M12 3a9 9 0 1 0 0 18h1.5a2.5 2.5 0 0 0 2.5-2.5c0-.7-.3-1.3-.7-1.8-.4-.5-.7-1.1-.7-1.7a2 2 0 0 1 2-2h1.9A2.5 2.5 0 0 0 21 10.5C21 6.3 17 3 12 3z"),
                f("M6.5 11a1.2 1.2 0 1 0 2.4 0a1.2 1.2 0 1 0-2.4 0"),
                f("M8.5 7.5a1.2 1.2 0 1 0 2.4 0a1.2 1.2 0 1 0-2.4 0"),
                f("M13 7a1.2 1.2 0 1 0 2.4 0a1.2 1.2 0 1 0-2.4 0"),
                f("M16.2 9.8a1.2 1.2 0 1 0 2.4 0a1.2 1.2 0 1 0-2.4 0"),
            ],
            Self::Trash => p![
                s("M4 7h16"),
                s("M9.5 7V5a1 1 0 0 1 1-1h3a1 1 0 0 1 1 1v2"),
                s("M6.5 7l.9 12a1.5 1.5 0 0 0 1.5 1.4h6.2a1.5 1.5 0 0 0 1.5-1.4L17.5 7"),
            ],
            Self::Check => p![s("M5 12.5l4.5 4.5L19 7.5")],
            Self::CheckCircle => p![s(CIRCLE_9), s("M8 12.3l2.8 2.8L16.3 9.5")],
            Self::Sparkles => p![
                s("M10.5 5Q12.7 11.3 19 13.5Q12.7 15.7 10.5 22Q8.3 15.7 2 13.5Q8.3 11.3 10.5 5Z"),
                f("M19.25 1.25Q19.85 4.15 22.75 4.75Q19.85 5.35 19.25 8.25Q18.65 5.35 15.75 4.75Q18.65 4.15 19.25 1.25Z"),
            ],
            Self::Share => p![
                s("M12 3.5v11"),
                s("M8 7.5L12 3.5l4 4"),
                s("M5 12.5v6A1.5 1.5 0 0 0 6.5 20h11a1.5 1.5 0 0 0 1.5-1.5v-6"),
            ],

            // --- Platform Origin Badges (ADR-042) ---
            Self::PlatformMac => p![
                f("M14.2 3.2c.1 1.3-.4 2.5-1.2 3.3c-.8.8-2 1.3-3.1 1.2c-.1-1.2.5-2.5 1.2-3.3c.8-.8 2.1-1.3 3.1-1.2Z"),
                f("M16.7 13.4c0-2 1.6-3 1.7-3.1c-.9-1.4-2.4-1.6-2.9-1.6c-1.2-.1-2.4.7-3 .7c-.6 0-1.6-.7-2.6-.7c-1.3 0-2.6.8-3.3 2c-1.4 2.4-.4 6 1 8c.7 1 1.5 2 2.5 2c1 0 1.4-.6 2.6-.6c1.2 0 1.6.6 2.6.6c1.1 0 1.8-1 2.4-1.9c.8-1.1 1.1-2.2 1.1-2.3c0 0-2.1-.8-2.1-3.1Z"),
            ],
            Self::PlatformWindows => p![
                f("M3.5 3.5h7.7v7.7H3.5Z"),
                f("M12.8 3.5h7.7v7.7h-7.7Z"),
                f("M3.5 12.8h7.7v7.7H3.5Z"),
                f("M12.8 12.8h7.7v7.7h-7.7Z"),
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::svgpath::{parse, Cmd};

    #[test]
    fn every_glaze_icon_parses_cleanly_with_non_empty_commands() {
        assert_eq!(GlazeIcon::all().len(), 39);
        for &icon in GlazeIcon::all() {
            let parts = icon.parts();
            assert!(
                !parts.is_empty(),
                "{icon:?} must have at least one path part"
            );
            for (idx, part) in parts.iter().enumerate() {
                let cmds = parse(part.d)
                    .unwrap_or_else(|err| panic!("{icon:?} part[{idx}] failed to parse: {err}"));
                assert!(
                    !cmds.is_empty(),
                    "{icon:?} part[{idx}] parsed to zero commands"
                );
                assert!(
                    matches!(cmds[0], Cmd::Move(_, _)),
                    "{icon:?} part[{idx}] must start with Cmd::Move"
                );
                // Verify all endpoints stay cleanly within the 24×24 viewbox.
                for cmd in cmds {
                    let pts: &[(f32, f32)] = match cmd {
                        Cmd::Move(x, y) | Cmd::Line(x, y) => &[(x, y)],
                        Cmd::Cubic(_, _, _, _, x, y) => &[(x, y)],
                        Cmd::Close => &[],
                    };
                    for &(x, y) in pts {
                        assert!(
                            (0.0..=VIEWBOX).contains(&x) && (0.0..=VIEWBOX).contains(&y),
                            "{icon:?} part[{idx}] endpoint ({x}, {y}) outside 0..={VIEWBOX}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn every_subpath_after_close_starts_with_move() {
        for &icon in GlazeIcon::all() {
            for part in icon.parts() {
                for (at, _) in part.d.match_indices(['Z', 'z']) {
                    let next = part.d[at + 1..].trim_start().chars().next();
                    assert!(
                        matches!(next, None | Some('M' | 'm')),
                        "{icon:?}: subpath after byte {at} must start with M/m"
                    );
                }
            }
        }
    }
}
