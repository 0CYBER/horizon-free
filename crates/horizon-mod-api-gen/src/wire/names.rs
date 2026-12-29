//! How a call is known on both sides of the boundary: by its name, never its position, so a
//! method added anywhere in the API leaves every other call as it was (#18253).
//!
//! - An import is its own wasm import, `<owner>::<name>#<signature>` (`held-` first for a
//!   method of a handler another mod gave the game). The signature hash covers the receiver,
//!   the argument and answer types and, for a type that borrows, the shape the generator
//!   writes for it. A missing or changed import fails linking, naming the method.
//! - An export's id is a hash of its name, the same in every build.
//! - [`layouts`] is the table both sides compute at run time: each call's signature hash and
//!   the load-phase access the game checks before serving it ([`access_checks`]), mixed with
//!   the `Wire` layout of every owned type it reaches, which the generator can't see. The game
//!   compares the mod's table with its own when the mod loads.
use super::codecs::Codecs;
use super::older_events::Grown;
use super::ty::{BorrowedShape, Ty, Types};
use super::{Method, exports};
use std::fmt::Write as _;

pub(super) fn fnv(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

impl Method {
    /// Its name on the wire: its Rust one, but for a hook a published SDK had under another.
    pub(super) fn wire_name(&self) -> &str {
        self.wire.as_deref().unwrap_or(&self.name)
    }
}

/// `ty` written by what crosses, never by the generator's numbering of types, which an added
/// type shifts. A type that borrows is written out with its generated shape.
fn canon(types: &Types<'_>, ty: &Ty, out: &mut String, seen: &mut Vec<usize>) {
    let each = |out: &mut String, items: &[&Ty], seen: &mut Vec<usize>| {
        for item in items {
            canon(types, item, out, seen);
            out.push(',');
        }
    };
    match ty {
        Ty::Unit => out.push_str("()"),
        Ty::Prim(name) | Ty::Wide(name) => out.push_str(name),
        Ty::Duration => out.push_str("Duration"),
        Ty::Str(kind) => write!(out, "str:{kind:?}").unwrap(),
        Ty::List(item, kind) => {
            write!(out, "list:{kind:?}<").unwrap();
            each(out, &[item], seen);
            out.push('>');
        }
        Ty::Option(item) => {
            out.push_str("option<");
            each(out, &[item], seen);
            out.push('>');
        }
        Ty::Result(ok, error) => {
            out.push_str("result<");
            each(out, &[ok, error], seen);
            out.push('>');
        }
        Ty::Tuple(items) => {
            out.push('(');
            each(out, &items.iter().collect::<Vec<_>>(), seen);
            out.push(')');
        }
        Ty::Array(item, len) => {
            out.push('[');
            each(out, &[item], seen);
            write!(out, ";{len}]").unwrap();
        }
        Ty::Ref(item, mutable) => {
            out.push_str(if *mutable { "&mut " } else { "&" });
            each(out, &[item], seen);
        }
        Ty::Boxed(item) => {
            out.push_str("box<");
            each(out, &[item], seen);
            out.push('>');
        }
        Ty::Shared(item) => {
            out.push_str("arc<");
            each(out, &[item], seen);
            out.push('>');
        }
        Ty::Dyn(name, mutable) => write!(out, "dyn:{name}:{mutable}").unwrap(),
        Ty::StrPairVisitor => out.push_str("visitor:str,str"),
        Ty::Handler(name, boxed) => write!(out, "handler:{name}:{boxed}").unwrap(),
        Ty::Named(def) => {
            let def_ty = &types.defs[*def];
            out.push_str(&def_ty.rust);
            if def_ty.lifetimes == 0 || seen.contains(def) {
                return;
            }
            seen.push(*def);
            let fields = |out: &mut String, fields: &[super::ty::Field], seen: &mut Vec<usize>| {
                for field in fields {
                    write!(out, "{}:", field.rust).unwrap();
                    canon(types, &field.ty, out, seen);
                    out.push(',');
                }
            };
            write!(out, "{{lifetimes:{};", def_ty.lifetimes).unwrap();
            match &def_ty.borrowed {
                BorrowedShape::Record(list) => {
                    out.push_str("record:");
                    fields(out, list, seen);
                }
                BorrowedShape::TupleRecord(list) => {
                    out.push_str("tuple:");
                    fields(out, list, seen);
                }
                BorrowedShape::Variant(cases) => {
                    out.push_str("variant:");
                    for case in cases {
                        write!(out, "{}(", case.rust).unwrap();
                        each(out, &case.payload.iter().collect::<Vec<_>>(), seen);
                        out.push_str("),");
                    }
                }
                BorrowedShape::None => out.push_str("owned"),
            }
            if let Some(append) = &def_ty.append {
                write!(out, ";append:{}:{}:", append.field, append.equal).unwrap();
                fields(out, &append.fields, seen);
                canon(types, &append.element, out, seen);
            }
            if let Some(projection) = &def_ty.projection {
                out.push_str(";projection:");
                fields(out, projection, seen);
            }
            if let Some(view) = &def_ty.view {
                write!(out, ";view:{}:{}:", view.field, view.mutable).unwrap();
                canon(types, &view.pointee, out, seen);
                out.push(':');
                canon(types, &view.snapshot, out, seen);
            }
            out.push('}');
            seen.pop();
        }
    }
}

/// The hash of what `m` carries as the generator sees it: its receiver, its arguments by name
/// and type in order (two swapped arguments of one type mean another call), its answer type,
/// and the generated shape of each borrowing type among them.
pub(super) fn signature(types: &Types<'_>, m: &Method) -> u64 {
    fnv(&carried(types, m))
}

/// What [`signature`] hashes.
pub(super) fn carried(types: &Types<'_>, m: &Method) -> String {
    let mut text = format!("receiver:{:?};", m.receiver);
    let mut seen = Vec::new();
    for (name, ty) in &m.params {
        write!(text, "{name}:").unwrap();
        canon(types, ty, &mut text, &mut seen);
        text.push(',');
    }
    text.push_str("->");
    canon(types, &m.ret, &mut text, &mut seen);
    if let Some(wire) = &m.wire {
        // Its event goes by the published name as well.
        text = text.replace(&crate::event_type(&m.name), &crate::event_type(wire));
    }
    text
}

/// The accessor that hands `m`'s trait over (`REACHED`): the generated host checks its access
/// before `m`'s own.
pub(super) fn frame_accessor_of<'a>(m: &Method, dropped: &'a [Method]) -> Option<&'a Method> {
    super::REACHED
        .iter()
        .find(|(owner, _, _)| *owner == m.owner)
        .filter(|_| m.owner != "ConfigFiles")
        .and_then(|_| {
            dropped.iter().find(|candidate| {
                super::frame_accessor(candidate)
                    && matches!(&candidate.ret, Ty::Dyn(name, _) if name == m.owner)
            })
        })
}

/// The access the generated host checks before serving file root `source::accessor`.
pub(super) fn root_access<'a>(
    source: &str,
    accessor: &str,
    methods: &'a [Method],
    dropped: &'a [Method],
) -> &'a str {
    dropped
        .iter()
        .chain(methods)
        .find(|method| method.owner == source && method.name == accessor)
        .and_then(|method| method.access.as_deref())
        .unwrap_or("WorldOnly")
}

/// The access levels that allow no phase `level` doesn't (`mod_vocab`'s `access_allowed`; a test
/// compares the two). A mod built when a call had one of them can make it wherever it could before.
pub fn no_wider_than(level: &str) -> &'static [&'static str] {
    match level {
        "ClientSetup" => &["WorldOnly"],
        "Metadata" => &["WorldOnly", "ClientSetup", "PublishedResources"],
        "PublishedResources" => &["WorldOnly", "ClientSetup", "Metadata"],
        _ => &[],
    }
}

/// Every load-phase access check the generated host makes before serving `m`, in order: each
/// file root's for `ConfigFiles`, the accessor's that hands its trait over, then its own. A
/// mod built before one was narrowed would call into a phase that now refuses it.
pub(super) fn access_checks(m: &Method, methods: &[Method], dropped: &[Method]) -> String {
    checks_with(m, methods, dropped, |checked| checked.access.as_deref())
}

/// [`access_checks`] with the accessor's and `m`'s own level as `level` gives it.
fn checks_with<'a>(
    m: &'a Method,
    methods: &[Method],
    dropped: &'a [Method],
    level: impl Fn(&'a Method) -> Option<&'a str>,
) -> String {
    let mut text = String::new();
    if m.owner == "ConfigFiles" {
        for (root, source, accessor) in super::FILE_ROOTS {
            let level = root_access(source, accessor, methods, dropped);
            write!(text, "root {root}:{level};").unwrap();
        }
    }
    for checked in frame_accessor_of(m, dropped).into_iter().chain([m]) {
        write!(text, "{}:{:?};", checked.wire_name(), level(checked)).unwrap();
    }
    text
}

/// `m`'s [`signature`] with its [`access_checks`]: its hash in [`layouts`] before the layouts of
/// the types it reaches.
fn checked_signature(types: &Types<'_>, m: &Method, methods: &[Method], dropped: &[Method]) -> u64 {
    signature_with(types, m, &access_checks(m, methods, dropped))
}

fn signature_with(types: &Types<'_>, m: &Method, checks: &str) -> u64 {
    fnv(&format!("{:016x}:{checks}", signature(types, m)))
}

/// [`checked_signature`] as it was while `m`, or the accessor that hands its trait over, had a
/// narrower access: a mod built then loads.
fn narrower_signatures(
    types: &Types<'_>,
    m: &Method,
    methods: &[Method],
    dropped: &[Method],
) -> Vec<u64> {
    let checked = frame_accessor_of(m, dropped).into_iter().chain([m]);
    let mut found: Vec<u64> = checked
        .flat_map(|wide| {
            let level = wide.access.as_deref().unwrap_or_default();
            no_wider_than(level).iter().map(move |was| (wide, *was))
        })
        .map(|(wide, was)| {
            let checks = checks_with(m, methods, dropped, |checked| {
                if std::ptr::eq(checked, wide) {
                    Some(was)
                } else {
                    checked.access.as_deref()
                }
            });
            signature_with(types, m, &checks)
        })
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

/// The call's key in [`layouts`] and in its import name: `owner::name`, with `held-` before a
/// method the mod calls on a handler another mod gave the game.
pub(super) fn key(m: &Method, held: bool) -> String {
    let held = if held { "held-" } else { "" };
    format!("{held}{}::{}", m.owner, m.wire_name())
}

/// The wasm import (module `horizon`) a guest calls `m` through.
pub(super) fn import_name(types: &Types<'_>, m: &Method, held: bool) -> String {
    format!("{}#{:016x}", key(m, held), signature(types, m))
}

/// An export's id: its name's hash, below the point listeners' range (`0x8000_0000..`) and the
/// reserved transport ids (`0xFFFF_FFxx`), so the same export has the same id in every build.
pub(super) fn export_id(owner: &str, name: &str) -> u32 {
    (fnv(&format!("{owner}::{name}")) as u32) & 0x3FFF_FFFF
}

/// Refuses a surface where two exports share an id, or two imports a name: rename one of them.
pub(super) fn check_names(methods: &[Method]) -> Result<(), String> {
    let mut seen = std::collections::HashMap::new();
    for m in methods.iter().filter(|m| exports().contains(&m.owner)) {
        let id = export_id(m.owner, m.wire_name());
        if let Some(other) = seen.insert(id, key(m, false))
            && other != key(m, false)
        {
            return Err(format!(
                "exports {other} and {} share the wire id {id:#x}: rename one",
                key(m, false)
            ));
        }
    }
    // The game links an import by its key: two calls under one key couldn't both be linked.
    let mut keys = std::collections::HashSet::new();
    let imports = super::calls::imports(methods)
        .into_iter()
        .map(|m| key(m, false));
    let held = super::calls::held_methods(methods)
        .into_iter()
        .map(|m| key(m, true));
    for key in imports.chain(held) {
        if !keys.insert(key.clone()) {
            return Err(format!("two imports are both {key}: rename one"));
        }
    }
    Ok(())
}

/// The owned types a call reaches, whose `Wire::layout` the generator can't see: through its
/// arguments and answer, and through the fields of each borrowing type among them.
fn reached(types: &Types<'_>, ty: &Ty, found: &mut Vec<usize>, seen: &mut Vec<usize>) {
    match ty {
        Ty::List(item, _)
        | Ty::Option(item)
        | Ty::Array(item, _)
        | Ty::Ref(item, _)
        | Ty::Boxed(item)
        | Ty::Shared(item) => reached(types, item, found, seen),
        Ty::Result(ok, error) => {
            reached(types, ok, found, seen);
            reached(types, error, found, seen);
        }
        Ty::Tuple(items) => items.iter().for_each(|t| reached(types, t, found, seen)),
        Ty::Named(def) if types.defs[*def].lifetimes == 0 => {
            if !found.contains(def) {
                found.push(*def);
            }
        }
        Ty::Named(def) => {
            if seen.contains(def) {
                return;
            }
            seen.push(*def);
            let def_ty = &types.defs[*def];
            let mut tys: Vec<&Ty> = Vec::new();
            match &def_ty.borrowed {
                BorrowedShape::Record(list) | BorrowedShape::TupleRecord(list) => {
                    tys.extend(list.iter().map(|f| &f.ty))
                }
                BorrowedShape::Variant(cases) => tys.extend(cases.iter().flat_map(|c| &c.payload)),
                BorrowedShape::None => {}
            }
            if let Some(append) = &def_ty.append {
                tys.extend(append.fields.iter().map(|f| &f.ty));
                tys.push(&append.element);
            }
            if let Some(projection) = &def_ty.projection {
                tys.extend(projection.iter().map(|f| &f.ty));
            }
            if let Some(view) = &def_ty.view {
                tys.push(&view.pointee);
                tys.push(&view.snapshot);
            }
            for ty in tys {
                reached(types, ty, found, seen);
            }
        }
        _ => {}
    }
}

/// An export's hash: its signature's and its id's, so an id that changes for the same name
/// (another mask or hash) refuses mods built before.
fn export_hash(signature: u64, id: u32) -> u64 {
    fnv(&format!("{signature:016x}:{id:08x}"))
}

/// What a subscription export's answer crosses as, where the generated code converts its Rust
/// return (`HookId`s, whose layout grows with every hook) to names (`calls::dispatch`).
fn answer_crossing(m: &Method) -> Option<&'static str> {
    if !super::SUBSCRIBED
        .iter()
        .any(|(owner, name)| *owner == m.owner && *name == m.name)
    {
        return None;
    }
    Some(if m.owner == "Hooks" {
        "crate::wire::SubscribedAnswer"
    } else {
        "crate::wire::SubscriptionAnswer"
    })
}

/// What [`signature`] hashed for `m` before its event got its fields.
fn carried_before(types: &Types<'_>, m: &Method, grown: &Grown) -> String {
    let written = |ty: &Ty| {
        let mut text = String::new();
        canon(types, ty, &mut text, &mut Vec::new());
        text
    };
    let (event, added) = grown.event(types, m);
    let now = written(&Ty::Named(event));
    let mut before = now.clone();
    if grown.owned.is_some() {
        before.clone_from(&types.defs[event].rust);
    } else {
        for field in added {
            let field = format!("{}:{},", field.rust, written(&field.ty));
            assert_eq!(before.matches(&field).count(), 1, "{field}");
            before = before.replace(&field, "");
        }
    }
    if grown.older_position() {
        let xyz = written(&Ty::Array(Box::new(Ty::Prim("i32")), 3));
        before = before.replace("pos:mod_api::BlockPos,", &format!("pos:{xyz},"));
    }
    let text = carried(types, m).replace(&now, &before);
    match grown.host {
        Some((now, was)) => text.replace(&format!("dyn:{now}:"), &format!("dyn:{was}:")),
        None => text,
    }
}

/// The owned types, by name, that `m` reached before its event got its fields.
fn owned_before(types: &Types<'_>, m: &Method, grown: &Grown) -> Vec<String> {
    let (event, _) = grown.event(types, m);
    let mut found = Vec::new();
    let mut seen = vec![event];
    let fields = types.defs[event].borrowed.fields().unwrap_or_default();
    let kept = fields
        .iter()
        .filter(|f| !(grown.adds(&f.rust) || grown.older_position() && f.rust == "pos"));
    let others = m.params.iter().map(|(_, ty)| ty).chain([&m.ret]);
    for ty in kept.map(|f| &f.ty).chain(others) {
        reached(types, ty, &mut found, &mut seen);
    }
    let mut names: Vec<_> = (found.iter())
        .map(|def| types.defs[*def].rust.replace("mod_api::", "crate::"))
        .collect();
    if let Some((_, was)) = grown.reshaped {
        let now = names
            .iter_mut()
            .find(|name| name.rsplit("::").next() == Some(was));
        *now.expect("the reshaped field's type") = format!("crate::wire::published::{was}");
    }
    names.extend(grown.owned.map(str::to_owned));
    // By the name each has for a mod, as the calls of today.
    names.sort_by(|a, b| a.rsplit("::").next().cmp(&b.rsplit("::").next()));
    names
}

/// A call both sides know.
pub(super) struct Call {
    pub key: String,
    pub signature: u64,
    /// Its signatures while its access was narrower ([`narrower_signatures`]).
    pub narrower: Vec<u64>,
    /// The owned types it reaches, by name.
    pub owned: Vec<usize>,
    /// The hash of the hand-written codecs it reaches ([`Codecs::reached`]), 0 for none.
    pub codecs: u64,
    pub export: bool,
    /// The revision that has all of its event ([`Grown`]), and its signature and owned types
    /// before.
    pub before: Vec<(u32, u64, Vec<String>)>,
}

/// A hook's earlier signatures and the types it carried, newest first. A
/// compiled SDK has exactly one such form at any given wire revision.
fn earlier_events(
    types: &Types<'_>,
    m: &Method,
    owned: &[usize],
) -> Vec<(u32, String, Vec<String>)> {
    if let Some(grown) = Grown::of(types, m) {
        return vec![(
            grown.since,
            carried_before(types, m, grown),
            owned_before(types, m, grown),
        )];
    }
    let paths = || {
        owned
            .iter()
            .map(|&def| types.defs[def].rust.replace("mod_api::", "crate::"))
            .collect::<Vec<_>>()
    };
    if let Some(append) = m.params.iter().find_map(|(_, ty)| match ty {
        Ty::Ref(inner, _) => match **inner {
            Ty::Named(def) => types.defs[def].append.as_ref(),
            _ => None,
        },
        _ => None,
    }) {
        let now = carried(types, m);
        return append
            .older
            .iter()
            .rev()
            .map(|(since, was)| (*since, now.replace(&append.equal, was), paths()))
            .collect();
    }
    match (m.owner, m.name.as_str()) {
        ("BlockEntityPart", "block_entity_on_load") => vec![(
            3,
            carried(types, m),
            vec!["crate::published_events::BlockEntityOnLoadEvent".into()],
        )],
        // The client-only item hook was called `use_animation` until the
        // two-sided one took its name. Its old guest still gets a ClientHost.
        ("ItemPart", "use_animation_v2") => vec![(
            3,
            carried(types, m).replace("dyn:Host:false", "dyn:ClientHost:false"),
            paths(),
        )],
        ("Hooks", "living_breathe") => {
            let now = carried(types, m);
            let older = |air: &str| {
                now.replace("host:dyn:ServerHost:true", "context:dyn:LoopContext:false")
                    .replace("mod_api::LivingBreatheEvent,", &format!(
                        "mod_api::LivingBreatheEvent{{lifetimes:1;record:entity:u32,kind:str:Borrowed,{air}can_breathe:bool,consume:i32,refill:i32,}},"
                    ))
            };
            vec![(3, older("air:[i32,;2],"), vec![]), (2, older(""), vec![])]
        }
        _ => Vec::new(),
    }
}

/// Every call both sides know: the imports, the methods of held handlers and the exports.
pub(super) fn calls(
    types: &Types<'_>,
    methods: &[Method],
    dropped: &[Method],
    codecs: &Codecs,
) -> Vec<Call> {
    let imports = super::calls::imports(methods)
        .into_iter()
        .map(|m| (m, false, false));
    let held = super::calls::held_methods(methods)
        .into_iter()
        .map(|m| (m, true, false));
    let own = methods
        .iter()
        .filter(|m| exports().contains(&m.owner))
        .map(|m| (m, false, true));
    imports
        .chain(held)
        .chain(own)
        .map(|(m, held, export)| {
            let mut found = Vec::new();
            let ret = answer_crossing(m).is_none().then_some(&m.ret);
            for ty in m.params.iter().map(|(_, ty)| ty).chain(ret) {
                reached(types, ty, &mut found, &mut Vec::new());
            }
            found.sort_by(|a, b| types.defs[*a].rust.cmp(&types.defs[*b].rust));
            let signature = checked_signature(types, m, methods, dropped);
            let id = export_id(m.owner, m.wire_name());
            let signature = if export {
                export_hash(signature, id)
            } else {
                signature
            };
            let before = if export {
                let checks = access_checks(m, methods, dropped);
                earlier_events(types, m, &found)
                    .into_iter()
                    .map(|(since, carried, owned)| {
                        let was = fnv(&carried);
                        let was = export_hash(fnv(&format!("{was:016x}:{checks}")), id);
                        (since, was, owned)
                    })
                    .collect()
            } else {
                Vec::new()
            };
            Call {
                key: key(m, held),
                signature,
                // No export has an access.
                narrower: narrower_signatures(types, m, methods, dropped),
                owned: found,
                codecs: codecs.reached(&carried(types, m)),
                export,
                before,
            }
        })
        .collect()
}

/// `call_layouts()`, for the crate that defines `Wire`: each call's key and its whole hash, the
/// signature hash mixed with the run-time layout of each owned type it reaches in name order.
/// Each type's layout is computed once. `call_layouts` also mixes in the codecs it reaches, which
/// the mods of the SDKs before them don't: the game compares those with `call_layouts_before_codecs`.
pub(super) fn layouts(
    types: &Types<'_>,
    methods: &[Method],
    dropped: &[Method],
    codecs: &Codecs,
) -> String {
    let calls = calls(types, methods, dropped, codecs);
    let mut used: Vec<usize> = calls
        .iter()
        .flat_map(|call| call.owned.iter().copied())
        .collect();
    used.sort_unstable();
    used.dedup();
    let slot = |def: usize| used.binary_search(&def).unwrap();
    let mut code = String::from(
        "/// Every call of this build by its name, with its signature, the wire layout of each owned\n/// type and the hand-written codecs it reaches, and whether it is an export: what the game\n/// compares with a mod's own when it loads.\n#[doc(hidden)]\npub fn call_layouts() -> ::std::vec::Vec<(&'static str, u64, bool)> {\nlet mut calls = call_layouts_before_codecs();\nfor (call, codecs) in calls.iter_mut().zip([",
    );
    for call in &calls {
        write!(code, "{:#x},", call.codecs).unwrap();
    }
    code.push_str(
        "]) {\nif codecs != 0 { call.1 = crate::wire::layout_mix(call.1, codecs); }\n}\ncalls\n}\n",
    );
    write!(
        code,
        "/// The run-time layout of each owned type a call reaches.\nfn owned_layouts() -> [u64; {}] {{\n[",
        used.len()
    )
    .unwrap();
    for def in &used {
        if types.defs[*def].rust == "mod_api::TicketController" {
            code.push_str("crate::wire::published::ticket_controller_layout(),");
        } else {
            let ty = types.defs[*def].rust.replace("mod_api::", "crate::");
            write!(code, "<{ty} as crate::wire::Wire>::layout(&mut vec![]),").unwrap();
        }
    }
    code.push_str("]\n}\n/// [`call_layouts`] without the codecs, as the SDKs before them answer.\n#[doc(hidden)]\npub fn call_layouts_before_codecs() -> ::std::vec::Vec<(&'static str, u64, bool)> {\nlet d = owned_layouts();\nlet m = crate::wire::layout_mix;\nvec![\n");
    let mut narrower = String::new();
    let crossing: std::collections::HashMap<String, &str> = methods
        .iter()
        .filter_map(|m| Some((key(m, false), answer_crossing(m)?)))
        .collect();
    for Call {
        key,
        signature,
        owned,
        export,
        narrower: before,
        codecs,
        before: grown,
    } in &calls
    {
        let reached: String = owned
            .iter()
            .map(|def| format!("d[{}],", slot(*def)))
            .collect();
        let answer = match crossing.get(key).filter(|_| *export) {
            Some(ty) => format!("<{ty} as crate::wire::Wire>::layout(&mut vec![]),"),
            None => String::new(),
        };
        let mut hash = format!("[{reached}{answer}].into_iter().fold({signature:#x},m)");
        for (since, signature, owned) in grown {
            let reached: String = owned
                .iter()
                .map(|ty| format!("<{ty} as crate::wire::Wire>::layout(&mut vec![]),"))
                .collect();
            hash = format!(
                "if crate::wire::layout_knows({since}) {{ {hash} }} else {{ [{reached}].into_iter().fold({signature:#x},m) }}"
            );
        }
        writeln!(code, "({key:?},{hash},{export}),").unwrap();
        for signature in before {
            writeln!(
                narrower,
                "({key:?},[{reached}].into_iter().fold({signature:#x},m),{codecs:#x}),"
            )
            .unwrap();
        }
    }
    writeln!(
        code,
        "]\n}}\n/// The hashes calls had while their access was narrower, one a line: the call's key, its hash\n/// without the codecs it reaches, and those codecs' (0 for none).\n#[doc(hidden)]\npub fn call_layouts_of_narrower_access() -> ::std::vec::Vec<(&'static str, u64, u64)> {{\nlet d = owned_layouts();\nlet m = crate::wire::layout_mix;\nvec![\n{narrower}]\n}}"
    )
    .unwrap();
    code
}

#[cfg(test)]
mod tests {
    use super::super::Method;
    use super::super::ty::{Ty, Types};
    use super::*;

    fn method(owner: &'static str, name: &str, param: Ty) -> Method {
        Method {
            owner,
            via: None,
            name: name.to_owned(),
            wire: None,
            access: None,
            receiver: Some(false),
            params: vec![("value".to_owned(), param)],
            ret: Ty::Prim("i64"),
        }
    }

    fn i32() -> Ty {
        Ty::Prim("i32")
    }

    /// Positions shift when a method is added mid-trait; names don't. A mod built before the
    /// addition still finds every import and export it knows under the same name and id.
    #[test]
    fn a_method_added_mid_trait_moves_no_other_call() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let types = Types::new(crate::index::Index::new(&root, &[])).unwrap();
        let build = |added: bool| {
            let mut methods = vec![
                method("Backend", "first", i32()),
                method("Backend", "last", i32()),
                method("Hooks", "first_hook", i32()),
                method("Hooks", "last_hook", i32()),
            ];
            if added {
                methods.insert(1, method("Backend", "middle", i32()));
                methods.insert(3, method("Hooks", "middle_hook", i32()));
            }
            methods
        };
        let (before, after) = (build(false), build(true));
        let imports = |methods: &[Method]| -> Vec<String> {
            methods
                .iter()
                .filter(|m| !exports().contains(&m.owner))
                .map(|m| import_name(&types, m, false))
                .collect()
        };
        let exported = |methods: &[Method]| -> Vec<(String, u32)> {
            methods
                .iter()
                .filter(|m| exports().contains(&m.owner))
                .map(|m| (key(m, false), export_id(m.owner, m.wire_name())))
                .collect()
        };
        let position = |methods: &[Method], name: &str| methods.iter().position(|m| m.name == name);
        assert_ne!(position(&before, "last"), position(&after, "last"));
        for name in imports(&before) {
            assert!(imports(&after).contains(&name), "{name} moved");
        }
        for export in exported(&before) {
            assert!(exported(&after).contains(&export), "{export:?} moved");
        }
        check_names(&after).unwrap();

        // A changed signature changes that call's import name and no other.
        let mut changed = build(false);
        changed[1].params[0].1 = Ty::Prim("i64");
        let (old, new) = (imports(&before), imports(&changed));
        assert_eq!(old[0], new[0]);
        assert_ne!(old[1], new[1]);
        assert_eq!(key(&before[1], false), key(&changed[1], false));
    }

    /// `entity_start_riding(entity, vehicle)` with its two arguments swapped is another call:
    /// a mod built against one order must not link against the other.
    /// An export's hash covers its id: an id changed for the same name and signature (another
    /// mask) refuses mods built before.
    #[test]
    fn an_exports_hash_covers_its_id() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let types = Types::new(crate::index::Index::new(&root, &[])).unwrap();
        let started = method("Hooks", "server_started", i32());
        let codecs = Codecs::read(&root, &types.index).unwrap();
        let call = calls(&types, std::slice::from_ref(&started), &[], &codecs)
            .into_iter()
            .find(|call| call.key == "Hooks::server_started")
            .unwrap();
        let id = export_id("Hooks", "server_started");
        assert!(call.export);
        let signature = checked_signature(&types, &started, &[], &[]);
        assert_eq!(call.signature, export_hash(signature, id));
        assert_ne!(call.signature, export_hash(signature, id ^ 1));
    }

    /// A subscription export is hashed by the names it sends, not by `HookId`'s layout, which
    /// a hook added to the game changes.
    #[test]
    fn subscriptions_hash_what_they_send() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let types = Types::new(crate::index::Index::new(&root, &[])).unwrap();
        let codecs = Codecs::read(&root, &types.index).unwrap();
        let code = layouts(
            &types,
            &[method("Hooks", "subscribed", i32())],
            &[],
            &codecs,
        );
        assert!(code.contains("crate::wire::SubscribedAnswer as crate::wire::Wire"));
    }

    /// The access the game checks before serving a call is part of that call's hash, and of no
    /// other's: a mod importing a call whose access changed is refused, and the rest load. Its
    /// import name stays the same, so the refusal names the call. An accessor that hands a
    /// trait over counts for every method of that trait.
    #[test]
    fn a_calls_access_is_part_of_its_hash() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let types = Types::new(crate::index::Index::new(&root, &[])).unwrap();
        let codecs = Codecs::read(&root, &types.index).unwrap();
        let build = |own: &str, accessor: &str| {
            let mut value = method("Host", "data_map_value", i32());
            value.access = Some(own.to_owned());
            let mut levels = method("ServerHost", "levels", i32());
            levels.params.clear();
            levels.ret = Ty::Dyn("Levels".to_owned(), false);
            levels.access = Some(accessor.to_owned());
            let methods = vec![
                value,
                method("Host", "other", i32()),
                method("Levels", "level_time", i32()),
            ];
            (methods, vec![levels])
        };
        let hashes = |(methods, dropped): (Vec<Method>, Vec<Method>)| {
            let table: std::collections::HashMap<String, u64> =
                calls(&types, &methods, &dropped, &codecs)
                    .into_iter()
                    .map(|call| (call.key, call.signature))
                    .collect();
            let names: Vec<String> = methods
                .iter()
                .map(|m| import_name(&types, m, false))
                .collect();
            (
                ["Host::data_map_value", "Host::other", "Levels::level_time"].map(|key| table[key]),
                names,
            )
        };
        let (before, names) = hashes(build("PublishedResources", "WorldOnly"));
        let (own, own_names) = hashes(build("WorldOnly", "WorldOnly"));
        assert_ne!(before[0], own[0]);
        assert_eq!(before[1..], own[1..]);
        assert_eq!(names, own_names);
        // A mod built while the access was narrower loads; one built while it was wider doesn't.
        let narrower = |(methods, dropped): (Vec<Method>, Vec<Method>), key: &str| {
            calls(&types, &methods, &dropped, &codecs)
                .into_iter()
                .find(|call| call.key == key)
                .unwrap()
                .narrower
        };
        let widened = narrower(
            build("PublishedResources", "WorldOnly"),
            "Host::data_map_value",
        );
        assert!(widened.contains(&own[0]) && !widened.contains(&before[0]));
        let narrowed = narrower(build("WorldOnly", "WorldOnly"), "Host::data_map_value");
        assert!(narrowed.is_empty());
        let (reached, _) = hashes(build("PublishedResources", "PublishedResources"));
        let through = narrower(
            build("PublishedResources", "PublishedResources"),
            "Levels::level_time",
        );
        assert!(through.contains(&before[2]) && !through.contains(&reached[2]));
        assert_eq!(before[..2], reached[..2]);
        assert_ne!(before[2], reached[2]);
    }

    #[test]
    fn swapped_arguments_of_one_type_change_the_call() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let types = Types::new(crate::index::Index::new(&root, &[])).unwrap();
        let mut riding = method("BackendMut", "entity_start_riding", i32());
        riding.params = vec![("entity".to_owned(), i32()), ("vehicle".to_owned(), i32())];
        let before = import_name(&types, &riding, false);
        riding.params.reverse();
        assert_ne!(before, import_name(&types, &riding, false));
    }
}
