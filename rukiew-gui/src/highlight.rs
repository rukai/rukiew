//! Syntax highlighting of displayed lines.
//!
//! Lines are highlighted in display order, which follows the source order of
//! the new revision, so multi-line constructs such as block comments and raw
//! strings are mostly highlighted correctly.
//! Each foreground style is given a CSS class, see [`Classes`].

use std::collections::HashMap;
use std::sync::LazyLock;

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

/// Load the syntax definitions and theme ahead of the first request.
pub fn init() {
    LazyLock::force(&SYNTAXES);
    LazyLock::force(&THEME);
}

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

/// The CSS classes given to each distinct style, shared by the whole page.
#[derive(Default)]
pub struct Classes {
    ids: HashMap<(u8, u8, u8, u8), usize>,
    css: String,
}

impl Classes {
    fn class(&mut self, style: Style) -> usize {
        let c = style.foreground;
        let font = style.font_style;
        let key = (c.r, c.g, c.b, font.bits());
        let next = self.ids.len();
        *self.ids.entry(key).or_insert_with(|| {
            use std::fmt::Write;
            write!(
                self.css,
                ".c{next}{{color:#{:02x}{:02x}{:02x}",
                c.r, c.g, c.b
            )
            .unwrap();
            if font.contains(FontStyle::BOLD) {
                self.css.push_str(";font-weight:bold");
            }
            if font.contains(FontStyle::ITALIC) {
                self.css.push_str(";font-style:italic");
            }
            self.css.push_str("}\n");
            next
        })
    }

    /// The CSS defining every class handed out.
    pub fn css(&self) -> &str {
        &self.css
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
