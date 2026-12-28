//! Admission to a trial build only. The pinned mixin tool still checks the exact
//! sites, local bindings and contexts. Rust checks the resulting copies together.
use horizon_mod_api_gen::functions::{Function, FunctionIndex, key};
use horizon_mod_package::manifest::{
    Native,
    mixin::{Kind, Mixin},
};
use quote::ToTokens;
use sha2::{Digest, Sha256};
use std::path::{Component, PathBuf};
use syn::{Expr, ItemFn, visit::Visit, visit_mut::VisitMut};

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    Missing(String),
    Signature(String),
    Body(String),
    Site(String),
    Module(String),
    Unverified(String),
    Unsupported,
}

/// Both indexes must belong to verified builds of the manifest's game version.
/// Read pristine source only for a changed target whose hashes cannot decide it.
pub fn check(
    native: &Native,
    old: &FunctionIndex,
    new: &FunctionIndex,
    source: impl FnMut(bool) -> Option<PathBuf>,
) -> Result<(), Refusal> {
    check_with_fallback(native, old, new, source, |_| None)
}

/// As [`check`], with a last resort for an unavailable historical source file.
/// Only the old index selects the file. Verify the function span even when the
/// caller has already checked the complete file against the module index.
pub fn check_with_fallback(
    native: &Native,
    old: &FunctionIndex,
    new: &FunctionIndex,
    mut source: impl FnMut(bool) -> Option<PathBuf>,
    mut historical: impl FnMut(&Function) -> Option<Vec<u8>>,
) -> Result<(), Refusal> {
    if !native.state.is_empty() || !native.r#loop.is_empty() {
        return Err(Refusal::Unsupported);
    }
    for module in &native.module {
        let parent = |index: &FunctionIndex| {
            let modules = &index.crates.get("horizon_client")?.modules;
            let mut owners = modules
                .iter()
                .filter(|(_, files)| files.iter().any(|f| f.path == module.file));
            let (path, _) = owners.next()?;
            (owners.next().is_none() && !modules.contains_key(&format!("{path}::{}", module.name)))
                .then(|| path.clone())
        };
        let Some(path) = parent(new).filter(|path| parent(old).as_ref() == Some(path)) else {
            return Err(Refusal::Module(module.file.clone()));
        };
        // Inline modules have no file of their own in the index. The mirror also
        // merges include! files into the parent. Check every signed file it sees.
        let missing = || Refusal::Unverified(module.file.clone());
        let root = source(true).ok_or_else(missing)?;
        for file in &new.crates["horizon_client"].modules[&path] {
            let bytes = read(&root, &file.path).ok_or_else(missing)?;
            if format!("{:x}", Sha256::digest(&bytes)) != file.sha256 {
                return Err(missing());
            }
            let items = syn::parse_file(std::str::from_utf8(&bytes).map_err(|_| missing())?)
                .map_err(|_| missing())?
                .items;
            if items.iter().any(|item| {
                matches!(item, syn::Item::Mod(m)
                if syn::ext::IdentExt::unraw(&m.ident) == module.name)
            }) {
                return Err(Refusal::Module(module.file.clone()));
            }
        }
    }
    let pair = |target: &str| {
        let name = key(target);
        old.functions
            .get(&name)
            .zip(new.functions.get(&name))
            .filter(|(a, b)| {
                [a, b].iter().all(|f| {
                    f.sha256.len() == 64 && f.sha256.bytes().all(|b| b.is_ascii_hexdigit())
                })
            })
            .ok_or(Refusal::Missing(name))
    };
    for bridge in &native.bridge {
        let field = |k: &str| bridge.fields.get(k).and_then(|v| v.as_str());
        if field("kind") != Some("INVOKE") {
            return Err(Refusal::Unsupported);
        }
        let target = field("target").ok_or(Refusal::Unsupported)?;
        let (a, b) = pair(target)?;
        if a.sha256 != b.sha256 {
            return Err(Refusal::Body(key(target)));
        }
    }
    for row in &native.mixin {
        let (a, b) = pair(&row.target)?;
        let name = key(&row.target);
        if row.kind == Kind::Overwrite {
            if a.sha256 != b.sha256 || row.fingerprint.as_ref() != Some(&b.sha256) {
                return Err(Refusal::Body(name));
            }
            continue;
        }
        if a.sha256 == b.sha256 {
            continue;
        }
        let cancelling = row.kind == Kind::Head
            && row
                .options
                .get("cancellable")
                .is_some_and(|v| v.as_bool() != Some(false));
        if !cancelling
            && matches!(row.kind, Kind::Head | Kind::Return)
            && a.signature_hash.len() == 16
            && a.signature_hash == b.signature_hash
        {
            continue;
        }
        let Some(mut after) = source(true).and_then(|root| function(root, b)) else {
            return Err(Refusal::Unverified(name));
        };
        let Some(mut before) = source(false)
            .and_then(|root| function(root, a))
            .or_else(|| parse_function(&historical(a)?, a))
        else {
            return Err(Refusal::Unverified(name));
        };
        if signatures_differ(&mut before, &mut after) {
            return Err(Refusal::Signature(name));
        }
        if cancelling {
            Normalize.visit_block_mut(&mut before.block);
            Normalize.visit_block_mut(&mut after.block);
            if tokens(&before.block) != tokens(&after.block) || attrs(&before) != attrs(&after) {
                return Err(Refusal::Body(name));
            }
        } else if !matches!(row.kind, Kind::Head | Kind::Return) && !same_site(row, &before, &after)
        {
            return Err(Refusal::Site(name));
        }
    }
    Ok(())
}

/// Explain a strict refusal without relaxing the exact fingerprint requirement.
pub fn signature_changed(
    old: (&std::path::Path, &Function),
    new: (&std::path::Path, &Function),
) -> Option<bool> {
    let mut before = function(old.0.to_owned(), old.1)?;
    let mut after = function(new.0.to_owned(), new.1)?;
    Some(signatures_differ(&mut before, &mut after))
}

fn signatures_differ(before: &mut ItemFn, after: &mut ItemFn) -> bool {
    Normalize.visit_signature_mut(&mut before.sig);
    Normalize.visit_signature_mut(&mut after.sig);
    tokens(&before.sig) != tokens(&after.sig)
}

fn read(root: &std::path::Path, file: &str) -> Option<Vec<u8>> {
    let path = std::path::Path::new(file);
    if !path.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    std::fs::read(root.join(path)).ok()
}

fn function(root: PathBuf, f: &Function) -> Option<ItemFn> {
    parse_function(&read(&root, &f.file)?, f)
}

fn parse_function(bytes: &[u8], f: &Function) -> Option<ItemFn> {
    let span = bytes.get(f.span[0]..f.span[1])?;
    if format!("{:x}", Sha256::digest(span)) != f.sha256 {
        return None;
    }
    syn::parse_str(std::str::from_utf8(span).ok()?).ok()
}

fn attrs(f: &ItemFn) -> Vec<String> {
    f.attrs
        .iter()
        .filter(|a| !a.path().is_ident("doc"))
        .map(tokens)
        .collect()
}
fn tokens(t: &impl ToTokens) -> String {
    t.to_token_stream().to_string()
}

// Only remove optional punctuation, never the comma that makes a tuple or
// anything in a macro's input. Skip doc comments but retain cfg and other attrs.
struct Normalize;
impl VisitMut for Normalize {
    fn visit_signature_mut(&mut self, s: &mut syn::Signature) {
        if s.variadic.is_none() {
            s.inputs.pop_punct();
        }
    }
    fn visit_expr_call_mut(&mut self, e: &mut syn::ExprCall) {
        e.args.pop_punct();
        syn::visit_mut::visit_expr_call_mut(self, e);
    }
    fn visit_expr_method_call_mut(&mut self, e: &mut syn::ExprMethodCall) {
        e.args.pop_punct();
        syn::visit_mut::visit_expr_method_call_mut(self, e);
    }
}

fn same_site(row: &Mixin, before: &ItemFn, after: &ItemFn) -> bool {
    // A sliced selector or a captured binding needs the tool's full scope model.
    // Unknown forms stay strict. The compiler checks inferred types.
    if row.options.contains_key("slice") {
        return false;
    }
    let number = |k: &str| {
        row.options
            .get(k)?
            .as_integer()
            .and_then(|v| usize::try_from(v).ok())
    };
    let Some((required, ordinal)) = number("require").zip(number("ordinal")) else {
        return false;
    };
    if ordinal >= required {
        return false;
    }
    let selector = if row.kind == Kind::ModifyVariable {
        let Some(v) = row.options.get("variable") else {
            return false;
        };
        if v.get("at").and_then(|x| x.as_str()) != Some("STORE")
            || v.get("ordinal").and_then(|x| x.as_integer()) != Some(0)
        {
            return false;
        }
        let Some(name) = v.get("name").and_then(|x| x.as_str()) else {
            return false;
        };
        name.to_owned()
    } else {
        let Some(s) = row.options.get("selector").and_then(|x| x.as_str()) else {
            return false;
        };
        let expr = match row.kind {
            Kind::ModifyExpressionValue | Kind::ModifyConstant => s.to_owned(),
            _ => format!("{s}()"),
        };
        let Ok(parsed) = syn::parse_str::<Expr>(&expr) else {
            return false;
        };
        tokens(&parsed)
    };
    [before, after].iter().all(|f| {
        let mut sites = Sites {
            kind: row.kind,
            selector: &selector,
            count: 0,
        };
        sites.visit_block(&f.block);
        sites.count == required
    })
}

struct Sites<'a> {
    kind: Kind,
    selector: &'a str,
    count: usize,
}
impl<'ast> Visit<'ast> for Sites<'_> {
    fn visit_local(&mut self, l: &'ast syn::Local) {
        if self.kind == Kind::ModifyVariable
            && l.init.is_some()
            && matches!(&l.pat,syn::Pat::Ident(p) if p.ident==self.selector)
        {
            self.count += 1;
        }
        syn::visit::visit_local(self, l);
    }
    fn visit_expr(&mut self, e: &'ast Expr) {
        let equal = match self.kind {
            Kind::ModifyVariable => false,
            Kind::ModifyExpressionValue | Kind::ModifyConstant => tokens(e) == self.selector,
            _ => match e {
                Expr::Call(c) => {
                    let mut c = c.clone();
                    c.args.clear();
                    tokens(&c) == self.selector
                }
                Expr::MethodCall(c) => {
                    let mut c = c.clone();
                    c.args.clear();
                    tokens(&c) == self.selector
                }
                _ => false,
            },
        };
        self.count += usize::from(equal);
        syn::visit::visit_expr(self, e);
    }
}
