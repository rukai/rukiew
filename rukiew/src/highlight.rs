//! Syntax highlighting of displayed lines.
//!
//! Lines are highlighted in display order, which follows the source order of
//! the new revision, so multi-line constructs such as block comments and raw
//! strings are mostly highlighted correctly.
//! Each line is parsed once and styled with both a light and a dark theme, and each pair of
//! foreground styles is given a CSS class, see [`Classes`]. The page picks between them by the
//! browser's `prefers-color-scheme`.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use syntect::highlighting::{
    FontStyle, HighlightIterator, HighlightState, Highlighter as ThemeHighlighter, Style, Theme,
};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};
use two_face::theme::EmbeddedThemeName;

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

fn theme(name: EmbeddedThemeName) -> Theme {
    two_face::theme::extra().get(name).clone()
}

static LIGHT: LazyLock<Theme> = LazyLock::new(|| theme(EmbeddedThemeName::Github));
static DARK: LazyLock<Theme> = LazyLock::new(|| theme(EmbeddedThemeName::OneHalfDark));

/// Load the syntax definitions and theme ahead of the first request, then warm up the most
/// common syntaxes in the background, see [`WARM_UP`].
pub fn init() {
    LazyLock::force(&SYNTAXES);
    LazyLock::force(&LIGHT);
    LazyLock::force(&DARK);
    std::thread::spawn(|| {
        let _span = tracing::info_span!("highlight: warm up").entered();
        let mut classes = Classes::default();
        for (path, text) in WARM_UP {
            let mut hl = Highlighter::new(syntax_for(path));
            for line in text.lines() {
                hl.line(line, &mut classes);
            }
        }
    });
}

/// Files highlighted at startup, as syntect only compiles a syntax's patterns once they are first
/// needed, which would otherwise slow down the first page showing each syntax by tens of
/// milliseconds. rukiew's own files are realistic examples of each.
const WARM_UP: &[(&str, &str)] = &[
    ("a.rs", include_str!("html.rs")),
    ("a.rs", include_str!("pages.rs")),
    ("a.md", include_str!("../../design.md")),
    ("a.js", include_str!("app.js")),
    ("a.css", include_str!("style.css")),
    ("a.toml", include_str!("../Cargo.toml")),
];

/// Pick the syntax for a file path, falling back to plain text.
pub fn syntax_for(path: &str) -> &'static SyntaxReference {
    let set = &*SYNTAXES;
    let name = path.rsplit('/').next().unwrap_or(path);
    let ext = name.rsplit_once('.').map(|(_, ext)| ext);
    ext.and_then(|ext| set.find_syntax_by_extension(ext))
        // file names such as `Makefile` or `.gitignore`
        .or_else(|| set.find_syntax_by_extension(name))
        .or_else(|| match ext {
            Some("lock") => set.find_syntax_by_name("TOML"),
            _ => None,
        })
        .unwrap_or_else(|| set.find_syntax_plain_text())
}

/// A style, as the color and font style that tell styles apart.
type StyleKey = (u8, u8, u8, u8);

fn key(style: Style) -> StyleKey {
    let c = style.foreground;
    (c.r, c.g, c.b, style.font_style.bits())
}

/// The CSS declarations of a style.
fn declarations(out: &mut String, (r, g, b, font): StyleKey) {
    use std::fmt::Write;
    write!(out, "color:#{r:02x}{g:02x}{b:02x}").unwrap();
    let font = FontStyle::from_bits_truncate(font);
    if font.contains(FontStyle::BOLD) {
        out.push_str(";font-weight:bold");
    }
    if font.contains(FontStyle::ITALIC) {
        out.push_str(";font-style:italic");
    }
}

/// The light and dark styles of a region.
type ClassKey = (StyleKey, StyleKey);

/// The CSS class given to each distinct style, numbered for the life of rukiew, so that files
/// highlighted side by side on different threads agree on them.
#[derive(Default)]
struct AllClasses {
    ids: HashMap<ClassKey, usize>,
    /// The CSS defining every class handed out, in the light theme.
    light: String,
    /// The CSS defining every class handed out, in the dark theme.
    dark: String,
}

static ALL_CLASSES: LazyLock<Mutex<AllClasses>> = LazyLock::new(Default::default);

/// The CSS defining every class handed out so far, so for every line highlighted before.
pub fn css() -> String {
    let all = ALL_CLASSES.lock().unwrap();
    format!(
        "{}@media (prefers-color-scheme: dark) {{\n{}}}\n",
        all.light, all.dark
    )
}

/// The CSS classes of styles, as handed out to the lines of one file.
/// Remembers the classes it was handed, so the shared numbering is only consulted for a style's
/// first appearance in the file.
#[derive(Default)]
pub struct Classes {
    known: HashMap<ClassKey, usize>,
}

impl Classes {
    fn class(&mut self, light: Style, dark: Style) -> usize {
        let key = (key(light), key(dark));
        *self.known.entry(key).or_insert_with(|| {
            let all = &mut *ALL_CLASSES.lock().unwrap();
            let next = all.ids.len();
            *all.ids.entry(key).or_insert_with(|| {
                for (css, style) in [(&mut all.light, key.0), (&mut all.dark, key.1)] {
                    css.push_str(&format!(".c{next}{{"));
                    declarations(css, style);
                    css.push_str("}\n");
                }
                next
            })
        })
    }
}

/// The highlighting state of one theme.
struct Themed {
    highlighter: ThemeHighlighter<'static>,
    state: HighlightState,
}

impl Themed {
    fn new(theme: &'static Theme) -> Self {
        let highlighter = ThemeHighlighter::new(theme);
        let state = HighlightState::new(&highlighter, ScopeStack::new());
        Themed { highlighter, state }
    }
}

/// Highlights the lines of one file.
pub struct Highlighter {
    syntax: &'static SyntaxReference,
    parse: ParseState,
    light: Themed,
    dark: Themed,
}

impl Highlighter {
    pub fn new(syntax: &'static SyntaxReference) -> Self {
        Highlighter {
            syntax,
            parse: ParseState::new(syntax),
            light: Themed::new(&LIGHT),
            dark: Themed::new(&DARK),
        }
    }

    /// Forget the parse state, such as at the start of an unrelated item.
    pub fn reset(&mut self) {
        *self = Highlighter::new(self.syntax);
    }

    /// Highlight one line, given without its newline.
    /// Returns the class and byte length of each region, covering the whole line.
    pub fn line(&mut self, text: &str, classes: &mut Classes) -> Vec<(usize, usize)> {
        let with_newline = format!("{text}\n");
        let ops = match self.parse.parse_line(&with_newline, &SYNTAXES) {
            Ok(ops) => ops,
            Err(_) => {
                // the parse state is broken, start over from this line
                self.reset();
                let class = classes.class(
                    self.light.highlighter.get_default(),
                    self.dark.highlighter.get_default(),
                );
                return vec![(class, text.len())];
            }
        };
        let light = &mut self.light;
        let dark = &mut self.dark;
        let light =
            HighlightIterator::new(&mut light.state, &ops, &with_newline, &light.highlighter);
        let dark = HighlightIterator::new(&mut dark.state, &ops, &with_newline, &dark.highlighter);
        // both follow the same scope changes, so split the line into the same regions
        let mut out = Vec::new();
        let mut pos = 0;
        for ((light, region), (dark, _)) in light.zip(dark) {
            let len = region.len().min(text.len() - pos);
            if len > 0 {
                out.push((classes.class(light, dark), len));
                pos += len;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each class has a color in both themes, the dark one only when the browser prefers dark.
    #[test]
    fn light_and_dark_colors() {
        let mut classes = Classes::default();
        let mut hl = Highlighter::new(syntax_for("a.rs"));
        let regions = hl.line("fn main() {} // comment", &mut classes);
        assert_eq!(regions.iter().map(|r| r.1).sum::<usize>(), 23);
        let css = css();
        let (light, dark) = css
            .split_once("@media (prefers-color-scheme: dark) {")
            .unwrap();
        for (class, _) in regions {
            assert!(light.contains(&format!(".c{class}{{color:#")));
            assert!(dark.contains(&format!(".c{class}{{color:#")));
        }
        assert_ne!(light, dark);
    }
}
