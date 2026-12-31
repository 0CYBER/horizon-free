use proc_macro2::Span;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};
use syn::{Visibility, spanned::Spanned};

pub(super) struct Source {
    pub(super) path: PathBuf,
    pub(super) text: String,
    pub(super) lines: Vec<usize>,
    /// Shared, so a pass can walk the items while it edits the source.
    pub(super) parsed: Rc<syn::File>,
    pub(super) edits: BTreeMap<usize, (usize, &'static str)>,
    pub(super) annotations: BTreeMap<usize, (usize, String)>,
}

impl Source {
    pub(super) fn rendered(mut self) -> String {
        let mut edits = Vec::new();
        for (start, (end, _)) in self.edits {
            edits.push((
                start,
                1,
                end,
                if start == end { "pub " } else { "pub" }.to_owned(),
            ));
        }
        for (start, (end, text)) in self.annotations {
            edits.push((start, 0, end, text));
        }
        edits.sort_by_key(|(start, order, _, _)| (*start, *order));
        for (start, _, end, text) in edits.into_iter().rev() {
            self.text.replace_range(start..end, &text);
        }
        self.text
    }

    fn offset(&self, position: proc_macro2::LineColumn) -> usize {
        crate::source::offset(&self.text, &self.lines, position)
    }

    pub(super) fn annotate(
        &mut self,
        attrs: &[syn::Attribute],
        start: Span,
        kind: &str,
        path: &str,
    ) {
        let note = format!("horizon-internal:{kind}:{path}");
        let attr = format!("#[deprecated(note = {note:?})]\n");
        // Replace an existing deprecation rather than creating a duplicate attribute.
        let existing = attrs.iter().find(|attr| attr.path().is_ident("deprecated"));
        let (start, end) = existing.map_or_else(
            || {
                let offset = self.offset(start.start());
                (offset, offset)
            },
            |attr| {
                (
                    self.offset(attr.span().start()),
                    self.offset(attr.span().end()),
                )
            },
        );
        self.annotations.insert(start, (end, attr));
    }

    pub(super) fn public(&mut self, vis: &Visibility, start: Span, kind: &'static str) {
        if matches!(vis, Visibility::Public(_)) {
            return;
        }
        let (start, end) = match vis {
            Visibility::Inherited => (self.offset(start.start()), self.offset(start.start())),
            _ => (
                self.offset(vis.span().start()),
                self.offset(vis.span().end()),
            ),
        };
        self.edits.insert(start, (end, kind));
    }
}

/// `items` in one run per reader.
pub(super) fn runs<T>(items: &[T]) -> Vec<&[T]> {
    let length = items.len().div_ceil(crate::source::reader_count()).max(1);
    items.chunks(length).collect()
}

/// The file at `path`, parsed with the game's generated module lists expanded.
pub(super) fn read_source(path: &Path) -> Result<syn::File, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    crate::game_modules::parse(path, &text)
}

/// [`read_source`] without function bodies, for a reader of declarations.
pub(super) fn read_outline(path: &Path) -> Result<syn::File, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    crate::game_modules::parse_outline(path, &text)
}
