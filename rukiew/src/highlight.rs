//! Syntax highlighting of displayed lines.
//!
//! Lines are highlighted in display order, which follows the source order of
//! the new revision, so multi-line constructs such as block comments and raw
//! strings are mostly highlighted correctly.
//! Each foreground style is given a CSS class, see [`Classes`].

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, Style, Theme};
use syntect::parsing::{SyntaxReference, SyntaxSet};
use two_face::theme::EmbeddedThemeName;

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);
static THEME: LazyLock<Theme> = LazyLock::new(|| {
    two_face::theme::extra()
        .get(EmbeddedThemeName::Github)
        .clone()
});

/// Load the syntax definitions and theme ahead of the first request, then warm up the most
/// common syntaxes in the background, see [`WARM_UP`].
pub fn init() {
    LazyLock::force(&SYNTAXES);
    LazyLock::force(&THEME);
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

/// The CSS class given to each distinct style, numbered for the life of rukiew, so that files
/// highlighted side by side on different threads agree on them.
#[derive(Default)]
struct AllClasses {
    ids: HashMap<StyleKey, usize>,
    /// The CSS defining every class handed out.
    css: String,
}

static ALL_CLASSES: LazyLock<Mutex<AllClasses>> = LazyLock::new(Default::default);

/// The CSS defining every class handed out so far, so for every line highlighted before.
pub fn css() -> String {
    ALL_CLASSES.lock().unwrap().css.clone()
}

/// The CSS classes of styles, as handed out to the lines of one file.
/// Remembers the classes it was handed, so the shared numbering is only consulted for a style's
/// first appearance in the file.
#[derive(Default)]
pub struct Classes {
    known: HashMap<StyleKey, usize>,
}

impl Classes {
    fn class(&mut self, style: Style) -> usize {
        let c = style.foreground;
        let font = style.font_style;
        let key = (c.r, c.g, c.b, font.bits());
        *self.known.entry(key).or_insert_with(|| {
            let all = &mut *ALL_CLASSES.lock().unwrap();
            let next = all.ids.len();
            *all.ids.entry(key).or_insert_with(|| {
                use std::fmt::Write;
                write!(
                    all.css,
                    ".c{next}{{color:#{:02x}{:02x}{:02x}",
                    c.r, c.g, c.b
                )
                .unwrap();
                if font.contains(FontStyle::BOLD) {
                    all.css.push_str(";font-weight:bold");
                }
                if font.contains(FontStyle::ITALIC) {
                    all.css.push_str(";font-style:italic");
                }
                all.css.push_str("}\n");
                next
            })
        })
    }
}

/// Highlights the lines of one file.
pub struct Highlighter {
    syntax: &'static SyntaxReference,
    lines: HighlightLines<'static>,
}

impl Highlighter {
    pub fn new(syntax: &'static SyntaxReference) -> Self {
        Highlighter {
            syntax,
            lines: HighlightLines::new(syntax, &THEME),
        }
    }

    /// Forget the parse state, such as at the start of an unrelated item.
    pub fn reset(&mut self) {
        self.lines = HighlightLines::new(self.syntax, &THEME);
    }

    /// Highlight one line, given without its newline.
    /// Returns the class and byte length of each region, covering the whole line.
    pub fn line(&mut self, text: &str, classes: &mut Classes) -> Vec<(usize, usize)> {
        let with_newline = format!("{text}\n");
        let regions = match self.lines.highlight_line(&with_newline, &SYNTAXES) {
            Ok(regions) => regions,
            Err(_) => {
                // the parse state is broken, start over from this line
                self.reset();
                return vec![(classes.class(Style::default()), text.len())];
            }
        };
        let mut out = Vec::new();
        let mut pos = 0;
        for (style, region) in regions {
            let len = region.len().min(text.len() - pos);
            if len > 0 {
                out.push((classes.class(style), len));
                pos += len;
            }
        }
        out
    }
}
