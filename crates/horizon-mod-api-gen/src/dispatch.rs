use super::*;

mod event;
mod fire;
mod listeners;
mod signature;

pub(super) struct HookSources {
    pub traits: String,
    pub dispatch: String,
    pub render_dispatch: String,
    pub part_traits: BTreeMap<&'static str, String>,
    pub fills: Vec<Fill>,
    pub fire: String,
    pub hook_ids: String,
    pub hook_constants: String,
    /// A `()` constant named after each hook a mod may cancel, which `#[listener(receive_cancelled)]`
    /// names so that the option on any other hook fails to compile.
    pub cancel_hooks: String,
    /// `(HookId::X, "x"),` for each client-side hook: what a `side = "server"` mod may not hear.
    pub client_hooks: String,
    pub hook_count: usize,
    /// Each hook's native function path, in `HookId` order.
    pub hook_targets: String,
}

/// The most parameters a `native_*` target takes, receiver included (clippy's limit): a hook
/// with more declares its parameters in `hooks/*.rs` and its target takes one `<Name>Call`.
const MAX_TARGET_PARAMETERS: usize = 7;

/// Refuses a flat target that takes more than [`MAX_TARGET_PARAMETERS`].
fn target_parameters(name: &str, native: &str, count: usize, carrier: &str) -> Result<(), String> {
    if count > MAX_TARGET_PARAMETERS {
        return Err(format!(
            "{name}: {native} takes {count} parameters, more than {MAX_TARGET_PARAMETERS}: declare them on the hook in hooks/*.rs so it takes one {carrier}"
        ));
    }
    Ok(())
}

/// Whether an isolated dispatch can roll a listener's writes through a mutable-reference field
/// back to the requested value: the pointee must be a `Copy` primitive or a fixed array of them.
fn rollback_pointee_is_copy(field_ty: &Type) -> bool {
    match field_ty {
        Type::Reference(reference) => rollback_pointee_is_copy(&reference.elem),
        Type::Array(array) => is_primitive_scalar(&array.elem),
        other => is_primitive_scalar(other),
    }
}

pub(super) fn is_render(hook: &Hook) -> bool {
    hook.target.starts_with("mod_render::render::")
}

/// Render emission reads only the catalog and its native raw target signatures.
pub(super) fn render(root: &Path, catalog: &Catalog) -> Result<HookSources, String> {
    emit(
        root,
        catalog.hooks.iter().filter(|hook| is_render(hook)),
        &[],
        &catalog.draw_contexts,
    )
}

struct NativeTarget {
    method: syn::ItemFn,
    native: String,
    call: String,
    in_game: bool,
    fill: bool,
}

/// The API types in native call order, before separating a listener's output.
struct HookInputs {
    carried: Vec<(String, Type)>,
    carrier: Option<String>,
    receiver_mut: Option<bool>,
    host: Option<host_param::HostParam>,
}

/// Local identifiers reserved in order against the entire argument list, including the output.
struct Bindings {
    mod_item: String,
    part_list: String,
    part_item: String,
    part_table: String,
    replacement: String,
    receives: String,
    mod_entry: String,
    entered: String,
    batch: String,
    event: String,
    item_key: Option<String>,
}

/// The checked signature shared by the trait, the game-side caller and the dispatcher.
struct HookPlan<'a> {
    hook: &'a Hook,
    inputs: &'a HookInputs,
    args: Vec<(String, &'a Type)>,
    output: Option<(String, &'a Type)>,
    host: Option<(String, &'a host_param::HostParam)>,
    scoped: Option<(&'static str, String)>,
    result: String,
    collect_cancel: bool,
    event_type: String,
    names: Bindings,
}

/// Source fragments for reverting a Part that declined to act.
#[derive(Default)]
struct Declined {
    keep: String,
    restore: String,
}

struct EventSource<'a> {
    declaration: String,
    surface_calls: std::collections::HashMap<&'a str, String>,
    trait_params: Vec<String>,
    dispatch_params: String,
    invoke: String,
    build: String,
    write_back: String,
    rollback: Vec<(String, bool)>,
    undo: Declined,
    stack_after: String,
}

pub(super) fn emit<'a>(
    root: &Path,
    hooks: impl Iterator<Item = &'a Hook>,
    methods: &[syn::ItemFn],
    contexts: &[DrawContext],
) -> Result<HookSources, String> {
    let mut sources = HookSources {
        traits: String::new(),
        dispatch: String::new(),
        render_dispatch: String::new(),
        part_traits: BTreeMap::new(),
        fills: Vec::new(),
        fire: String::new(),
        hook_ids: String::new(),
        hook_constants: String::new(),
        cancel_hooks: String::new(),
        client_hooks: String::new(),
        hook_count: 0,
        hook_targets: String::new(),
    };
    let mut calls = String::new();
    for hook in hooks {
        let target = NativeTarget::resolve(root, hook, methods)?;
        let inputs = target.inputs(hook)?;
        let plan = HookPlan::new(hook, &inputs)?;
        let Some(event) = plan.event(contexts, &mut calls, &mut sources.render_dispatch)? else {
            continue;
        };
        plan.register(&mut sources);
        if target.in_game {
            target.emit_fire(&plan, &event.surface_calls, &mut sources)?;
        }
        plan.emit_method(&event.trait_params, &mut sources);
        sources.dispatch.push_str(&event.declaration);
        plan.emit_dispatch(&event, &mut sources.dispatch);
    }
    if !calls.is_empty() {
        sources.dispatch.push_str(&format!(
            "#[doc(hidden)]\n#[allow(missing_docs)]\npub mod calls {{\nuse super::*;\n{calls}}}\n"
        ));
    }
    Ok(sources)
}

impl HookPlan<'_> {
    fn hook_id(&self) -> &str {
        self.event_type.strip_suffix("Event").unwrap()
    }

    // A mod listener may still be told of a cancelled event, and see and clear its cancel; a
    // part never is.
    fn mod_cancel(&self) -> bool {
        (self.hook.contract == Contract::Cancel || self.collect_cancel) && self.scoped.is_none()
    }

    fn cancel_out(&self) -> Option<&str> {
        if self.collect_cancel {
            Some("cancel")
        } else {
            self.hook.out.as_deref()
        }
    }

    fn sticky_cancel(&self) -> bool {
        self.hook.name == "registered_player_command"
    }

    fn register(&self, sources: &mut HookSources) {
        let hook = self.hook;
        let name = &hook.name;
        let hook_id = self.hook_id();
        sources.hook_ids.push_str(&format!("{hook_id},\n"));
        sources.hook_constants.push_str(&format!(
            "pub const {name}: Option<super::HookId> = Some(super::HookId::{hook_id});\n"
        ));
        sources.hook_count += 1;
        sources
            .hook_targets
            .push_str(&format!("{:?},\n", hook.target));
        if hook.side == Side::Client {
            sources
                .client_hooks
                .push_str(&format!("(HookId::{hook_id}, \"{name}\"),\n"));
        }
        if self.mod_cancel() {
            sources
                .cancel_hooks
                .push_str(&format!("pub const {name}: () = ();\n"));
        }
    }

    fn emit_method(&self, trait_params: &[String], sources: &mut HookSources) {
        let hook = self.hook;
        let name = hook.name.as_str();
        let contract = hook.contract;
        let answered = hook.answered_by_mod;
        let out = hook.out.as_deref();
        let mod_cancel = self.mod_cancel();
        let event = &self.names.event;
        let result = &self.result;
        let unused = trait_params[1..]
            .iter()
            .map(|param| format!("let _ = {};", param.split(':').next().unwrap()))
            .collect::<String>();
        let default = match contract {
            _ if self.collect_cancel => "Flow::Continue",
            Contract::Cancel => "Flow::Continue",
            Contract::Replace => "None",
            _ => "",
        };
        let trait_params = trait_params.join(", ");
        let mut method_source = String::new();
        for line in hook.doc.trim().lines() {
            method_source.push_str(&format!(
                "///{}{line}\n",
                if line.is_empty() { "" } else { " " }
            ));
        }
        let side = match hook.side {
            Side::Server => "server",
            Side::Client => "client",
            Side::Both => "both",
        };
        method_source.push_str(&format!("/// Side: {side}.\n"));
        let shared_docs = method_source.len();
        // A scoped hook is its part's method alone: a global moment beside it is its own hook.
        let callee = if self.scoped.is_some() { "part" } else { "mod" };
        match (contract, out) {
            (Contract::Cancel, Some(out)) if mod_cancel => method_source.push_str(&format!(
                "///\n/// Return `Flow::Cancel` to take it: this sets `{out}`, and later mods are skipped unless they\n/// listen with `#[listener(receive_cancelled)]`; those see `{event}.cancelled` and may set it back to\n/// `false`.\n"
            )),
            (Contract::Cancel, Some(out)) => method_source.push_str(&format!(
                "///\n/// Return `Flow::Cancel` to take it: this sets `{out}`, and later {callee}s are skipped.\n"
            )),
            (Contract::Replace, Some(out)) => method_source.push_str(&format!(
                "///\n/// Return `Some` to set `{out}`; the first {callee} returning `Some` wins.\n"
            )),
            (Contract::Collect, Some(out)) if matches!(name, "blocks" | "items") => method_source.push_str(&format!(
                "///\n/// Each mod receives its own empty `{event}.{out}` batch. A bare name, in an identifier or\n/// in `block_item`, `pick_item`, `wall_block`, `base_block`, `crafting_remainder` or `Item::block`,\n/// is that mod's own; declared identifiers must belong to\n/// that mod's manifest-owned namespaces, and unowned identifiers refuse registration.\n"
            )),
            (Contract::Collect, Some(out)) if answered => method_source.push_str(&format!(
                "///\n/// Each mod receives its own empty `{event}.{out}` batch; every entry it adds is recorded\n/// as that mod's.\n"
            )),
            (Contract::Collect, Some(out)) => method_source.push_str(&format!(
                "///\n/// Every {callee} gets `{event}.{out}` in order and may add, change or remove {out}.\n"
            )),
            _ => {}
        }
        let method = format!("fn {name}({trait_params}){result} {{ {unused} {default} }}\n");
        method_source.push_str(&method);
        match &self.scoped {
            Some((part_trait, _)) => sources
                .part_traits
                .entry(*part_trait)
                .or_default()
                .push_str(&method_source),
            None => {
                sources.traits.push_str(&method_source);
                if hook.part == Some(PartKind::Item) {
                    let part_method_source = sources.part_traits.entry("ItemPart").or_default();
                    part_method_source.push_str(&method_source[..shared_docs]);
                    if let Some(out) = out {
                        part_method_source.push_str(&format!(
                            "///\n/// Return `Flow::Cancel` to take it: this sets `{out}`, and later parts are skipped.\n"
                        ));
                    }
                    part_method_source.push_str(&method);
                }
            }
        }
    }
}

/// A carrier's fields, each type with its elided lifetimes named `'a`, and its generics.
struct StackCrossing {
    before: String,
    arguments: Vec<String>,
    validators: Vec<String>,
    after: String,
}

/// Declared owned-value arguments select this guarded conversion seam. Event records
/// are built explicitly at their game call sites, not inferred from game bodies.
#[cfg(test)]
fn stack_crossing(
    args: &[(String, &Type)],
    output: Option<&(String, &Type)>,
    hook_id: &str,
    scoped: bool,
    surfaces: &std::collections::HashMap<&str, String>,
) -> Option<StackCrossing> {
    stack_crossing_routed(args, output, false, hook_id, scoped, None, surfaces, None)
}

fn stack_crossing_routed(
    args: &[(String, &Type)],
    output: Option<&(String, &Type)>,
    listener_output: bool,
    hook_id: &str,
    scoped: bool,
    block_scope: Option<&str>,
    surfaces: &std::collections::HashMap<&str, String>,
    trim_count_output: Option<&str>,
) -> Option<StackCrossing> {
    const STACK_VALUES: &[&str] = &[
        "ItemStack",
        "ItemCost",
        "MerchantOffer",
        "Suggestion",
        "GameRuleValue",
        "PlacementContext",
        "LootStack",
        "LootContext",
        "ParticleOptions",
    ];
    const BLOCK_VALUES: &[&str] = &["BlockState", "LandingWrite", "InsideWrite"];
    const INFALLIBLE_VALUES: &[&str] = &["GuiDraw", "Text"];
    let parameters = args.iter().chain(output).collect::<Vec<_>>();
    if !parameters.iter().any(|(_, ty)| {
        contains_boundary(ty, STACK_VALUES)
            || contains_boundary(ty, INFALLIBLE_VALUES)
            || contains_boundary(ty, BLOCK_VALUES)
    }) {
        return None;
    }
    let guard = if scoped { "has_part_hook" } else { "listened" };
    let mut before =
        format!("if !mod_api::__private::{guard}(mod_api::HookId::{hook_id}) {{ return; }} ");
    if let Some(key) = block_scope {
        before.push_str(&format!("if !crate::game::api_values::block_state::block_listens(mod_api::HookId::{hook_id}, {key}) {{ return; }} "));
    }
    before.push_str("use crate::game::api_values::TryIntoApi; ");
    if parameters.iter().any(|(name, ty)| {
        trim_count_output != Some(name.as_str())
            && (contains_boundary(ty, STACK_VALUES)
                || contains_boundary(ty, INFALLIBLE_VALUES)
                || contains_boundary(ty, BLOCK_VALUES))
            && matches!(ty, Type::Reference(r) if r.mutability.is_some())
    }) {
        before.push_str("use crate::game::api_values::TryIntoEngine; ");
    }
    if trim_count_output.is_some() {
        before.push_str("use crate::game::api_values::TryIntoEnginePreservingCount; ");
    }
    if parameters.iter().any(|(name, ty)| {
        contains_boundary(ty, STACK_VALUES)
            && !contains_boundary(ty, &["LootStack", "ParticleOptions"])
            && (!stack_list_output(ty)
                || (!listener_output && output.is_some_and(|(output, _)| output == name)))
            && matches!(ty, Type::Reference(r) if r.mutability.is_some())
    }) {
        before.push_str("use crate::game::api_values::ItemBoundary; ");
    }
    if args
        .iter()
        .chain(output.filter(|_| listener_output))
        .any(|(_, ty)| {
            stack_list_output(ty)
                && matches!(ty, Type::Reference(reference) if reference.mutability.is_some())
        })
    {
        before.push_str("let __boundary_items = self.stack_boundary_items(); ");
    }
    let mut arguments = Vec::new();
    let mut stack_validators = Vec::new();
    let mut validations = String::new();
    let mut writes = String::new();
    for (name, ty) in parameters {
        let block = contains_boundary(ty, BLOCK_VALUES);
        let stack = contains_boundary(ty, STACK_VALUES);
        let infallible = contains_boundary(ty, INFALLIBLE_VALUES);
        let mutable = matches!(ty, Type::Reference(r) if r.mutability.is_some());
        if surfaces.contains_key(name.as_str())
            || matches!(ty, Type::Reference(r) if matches!(&*r.elem, Type::TraitObject(_)))
            || (!stack && !block && !infallible && !mutable)
        {
            arguments.push(name.clone());
            continue;
        }
        let local = format!("__api_{name}");
        let value = if infallible || stack || block {
            format!("match {name}.try_into_api() {{ Ok(value) => value, Err(_) => return }}")
        } else {
            format!("(*{name}).to_owned()")
        };
        before.push_str(&format!(
            "let {mutability}{local} = {value}; ",
            mutability = if mutable { "mut " } else { "" }
        ));
        arguments.push(match ty {
            Type::Reference(_) => format!("&{}{local}", if mutable { "mut " } else { "" }),
            Type::Path(_)
                if generic_of(ty, "Option").is_some_and(|ty| matches!(ty, Type::Reference(_))) =>
            {
                format!("{local}.as_ref()")
            }
            _ => local.clone(),
        });
        if mutable {
            // Owned stack records have value equality. Other boundary records retain
            // their existing validation path until they provide comparable snapshots.
            let comparable = contains_boundary(ty, &["ItemStack"]);
            let per_listener = stack_list_output(ty)
                && (listener_output || !output.is_some_and(|(output, _)| output == name));
            if comparable {
                before.push_str(&format!("let __original_{name} = {local}.clone(); "));
            }
            if per_listener {
                // Conversion belongs to the listener, not to the final event.
                // Keep the converted candidate so committing does not convert twice.
                let Type::Reference(reference) = ty else {
                    unreachable!()
                };
                let api_type = reference
                    .elem
                    .to_token_stream()
                    .to_string()
                    .replace("ItemStack", "mod_api::ItemStack");
                let conversion = if trim_count_output == Some(name.as_str()) {
                    "value.try_into_engine_preserving_count(&**items)?"
                } else {
                    "value.try_into_engine(&**items)?"
                };
                before.push_str(&format!(
                    "let mut __accepted_{name} = None; let mut __validate_{name} = |value: &{api_type}| -> Result<(), mod_api::StackWriteError> {{ let items = __boundary_items.as_ref().ok_or(mod_api::StackWriteError::Unavailable)?; let candidate = {conversion}; __accepted_{name} = Some(candidate); Ok(()) }}; "
                ));
                stack_validators.push(format!("&mut __validate_{name}"));
                writes.push_str(&format!(
                    "if {local} != __original_{name} {{ if let Some(candidate) = __accepted_{name} {{ *{name} = candidate; }} }} "
                ));
                continue;
            }
            if comparable {
                validations.push_str(&format!(
                    "let __candidate_{name} = if {local} != __original_{name} {{ "
                ));
            }
            let converted = format!("__engine_{name}");
            let value = if infallible {
                format!(
                    "match {local}.try_into_engine(&()) {{ Ok(value) => value, Err(_) => return }}"
                )
            } else if block {
                format!(
                    "match {local}.try_into_engine(&*self) {{ Ok(value) => value, Err(error) => {{ log::warn!(\"mod block state write refused: {{error:?}}\"); return; }} }}"
                )
            } else if stack {
                let result = format!("__checked_{name}");
                if contains_boundary(ty, &["LootStack", "ParticleOptions"]) {
                    validations.push_str(&format!("let {result} = {local}.try_into_engine(&()); "));
                } else {
                    validations.push_str(&format!("let {result}: Result<_, mod_api::StackWriteError> = self.boundary_items().ok_or(mod_api::StackWriteError::Unavailable).and_then(|items| {local}.try_into_engine(items)); "));
                }
                format!(
                    "match {result} {{ Ok(value) => value, Err(error) => {{ log::warn!(\"mod {} write refused: {{error:?}}\"); return; }} }}",
                    hook_id.to_snake_case()
                )
            } else {
                local
            };
            if comparable {
                validations.push_str(&format!("Some({value}) }} else {{ None }}; "));
                writes.push_str(&format!(
                    "if let Some({converted}) = __candidate_{name} {{ *{name} = {converted}; }} "
                ));
            } else {
                validations.push_str(&format!("let {converted} = {value}; "));
                writes.push_str(&format!("*{name} = {converted}; "));
            }
        }
    }
    Some(StackCrossing {
        before,
        arguments,
        validators: stack_validators,
        after: format!("{validations}{writes}"),
    })
}

#[cfg(test)]
#[path = "writeback_tests.rs"]
mod writeback_tests;

#[cfg(test)]
mod stack_crossing_tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn level_block_read_refusal_runtime_and_mutants() {
        let mut implementations = String::new();
        for source in [
            include_str!("../../horizon-client/src/game/modding/mod_api_host.rs"),
            include_str!("../../horizon-client/src/game/modding/native_level_signals.rs"),
        ] {
            for item in syn::parse_file(source).unwrap().items {
                let syn::Item::Impl(item) = item else {
                    continue;
                };
                if !item
                    .trait_
                    .as_ref()
                    .is_some_and(|(_, path, _)| path.segments.last().unwrap().ident == "LevelHost")
                {
                    continue;
                }
                let target = item.self_ty.to_token_stream().to_string();
                let target = if target.contains("GameLevel") && !target.contains("LevelTicks") {
                    "GameLevel"
                } else if target.contains("HitLevel") {
                    "HitLevel"
                } else if target.contains("ReadLevel") {
                    "ReadLevel"
                } else if target.contains("LevelTicks") {
                    "LevelTicks<'_>"
                } else {
                    continue;
                };
                let method = item
                    .items
                    .iter()
                    .find_map(|item| match item {
                        syn::ImplItem::Fn(method) if method.sig.ident == "block_state" => {
                            Some(method.to_token_stream().to_string())
                        }
                        _ => None,
                    })
                    .unwrap()
                    .replace("use super :: api_values :: TryIntoApi ;", "");
                implementations.push_str(&format!(
                    "impl crate::LevelHost for {target} {{ {method} }}\n"
                ));
            }
        }
        assert_eq!(implementations.matches("impl crate::LevelHost").count(), 4);
        let root = r#"
struct BlockPos([i32;3]); impl BlockPos { fn new(x:i32,y:i32,z:i32)->Self {Self([x,y,z])} }
trait LevelHost { fn block_state(&self,pos:[i32;3])->Option<BlockState>; }
mod level { pub trait LevelAccess { fn block_state(&self,pos:crate::BlockPos)->crate::registry::BlockStateId; } }
"#;
        let directory =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/level-read-proof");
        std::fs::create_dir_all(&directory).unwrap();
        let index = directory.join("index.rs");
        std::fs::write(
            &index,
            include_str!("../../horizon-gameplay/src/api_values/block_state.rs"),
        )
        .unwrap();
        for (name, methods, success) in [
            ("baseline", implementations.clone(), true),
            (
                "fabricated_air",
                implementations.replace(
                    ". ok ()",
                    ". ok () . or (Some(crate::BlockState(crate::BlockKey(0),0)))",
                ),
                false,
            ),
            (
                "panic_on_refusal",
                implementations
                    .replace(". ok ()", ". ok () . or_else(|| panic!(\"missing index\"))"),
                false,
            ),
        ] {
            if !success {
                assert_ne!(methods, implementations);
            }
            let proof = include_str!("../tests/fixtures/level_read.rs")
                .replace("/* READ_IMPLS */", &methods);
            let fixture = include_str!("../tests/fixtures/hook_index.rs")
                .replace("INDEX_PATH", &index.to_str().unwrap().replace('\\', "/"))
                .replace(
                    "pub fn run() {",
                    &format!("{proof}\npub fn original_index_proof() {{"),
                )
                + root;
            let source = directory.join(format!("{name}.rs"));
            let binary = directory.join(name);
            std::fs::write(&source, fixture).unwrap();
            let compiler = std::process::Command::new("rustc")
                .args(["--edition=2024", "-O"])
                .arg(source)
                .arg("-o")
                .arg(&binary)
                .output()
                .unwrap();
            assert!(
                compiler.status.success(),
                "{name}: {}",
                String::from_utf8_lossy(&compiler.stderr)
            );
            let result = std::process::Command::new(binary).output().unwrap();
            std::fs::write(
                directory.join(format!("{name}.log")),
                format!(
                    "exit: {}\nstdout:\n{}\nstderr:\n{}",
                    result.status,
                    String::from_utf8_lossy(&result.stdout),
                    String::from_utf8_lossy(&result.stderr)
                ),
            )
            .unwrap();
            assert_eq!(
                result.status.success(),
                success,
                "{name}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            println!(
                "{name}: {}{}",
                String::from_utf8_lossy(&result.stdout),
                if success { "passed" } else { "mutant killed" }
            );
        }
    }

    #[test]
    #[ignore = "daily"]
    fn block_numeric_index_runtime_and_mutants() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let directory = root.join("target/hook-index-proof");
        std::fs::create_dir_all(&directory).unwrap();
        let production = std::fs::read_to_string(
            root.join("crates/horizon-gameplay/src/api_values/block_state.rs"),
        )
        .unwrap();
        let fixture = include_str!("../tests/fixtures/hook_index.rs");
        for (name, code, success) in [
            ("baseline", production.clone(), true),
            (
                "stale_mapping",
                production.replace("    clear();", ""),
                false,
            ),
            (
                "global_ordinal",
                production.replace(".get(state.0 as usize)", ".get(0)"),
                false,
            ),
        ] {
            let index = directory.join(format!("{name}_index.rs"));
            std::fs::write(&index, code).unwrap();
            let source = directory.join(format!("{name}.rs"));
            std::fs::write(
                &source,
                fixture.replace("INDEX_PATH", &index.to_str().unwrap().replace('\\', "/")),
            )
            .unwrap();
            let binary = directory.join(name);
            let compiler = std::process::Command::new("rustc")
                .args(["--edition=2024", "-O"])
                .arg(&source)
                .arg("-o")
                .arg(&binary)
                .output()
                .unwrap();
            assert!(
                compiler.status.success(),
                "{}",
                String::from_utf8_lossy(&compiler.stderr)
            );
            let result = std::process::Command::new(binary).output().unwrap();
            assert_eq!(
                result.status.success(),
                success,
                "{name}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            println!(
                "{name}: {}{}",
                String::from_utf8_lossy(&result.stdout),
                if success { "passed" } else { "mutant killed" }
            );
        }
    }
    #[test]
    #[ignore = "daily"]
    fn per_block_routing_runtime_and_mutants() {
        let state: Type = syn::parse_quote!(BlockState);
        let writes: Type = syn::parse_quote!(&mut Vec<LandingWrite>);
        let crossing = stack_crossing_routed(
            &[
                ("state".into(), &state),
                ("secondary".into(), &state),
                ("writes".into(), &writes),
            ],
            None,
            false,
            "Proof",
            true,
            Some("state"),
            &Default::default(),
            None,
        )
        .unwrap();
        let global = stack_crossing_routed(
            &[
                ("state".into(), &state),
                ("secondary".into(), &state),
                ("writes".into(), &writes),
            ],
            None,
            false,
            "Proof",
            false,
            None,
            &Default::default(),
            None,
        )
        .unwrap();
        let global = format!(
            "{} callback(__api_state, __api_secondary, &mut __api_writes); {}",
            global.before, global.after
        );
        let guard = "if !crate::game::api_values::block_state::block_listens(mod_api::HookId::Proof, state) { return; }";
        let body = format!(
            "{} callback(__api_state, __api_secondary, &mut __api_writes); {}",
            crossing.before, crossing.after
        );
        let unguarded = body.replace(guard, "");
        let late = unguarded.replace("callback(", &format!("{guard} callback("));
        let after_scalar = unguarded.replace(
            "let __api_secondary",
            &format!("{guard} let __api_secondary"),
        );
        assert_ne!(body, unguarded);
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/block-routing-proof");
        std::fs::create_dir_all(&directory).unwrap();
        let index = directory.join("index.rs");
        std::fs::write(
            &index,
            // Count actual scalar crossings as well as collection conversions. The
            // routing helper itself must not trigger this conversion observer.
            include_str!("../../horizon-gameplay/src/api_values/block_state.rs").replace(
                "pub fn to_api(&self, state: BlockStateId) -> Result<BlockState, BlockStateError> {",
                "pub fn to_api(&self, state: BlockStateId) -> Result<BlockState, BlockStateError> { crate::CONVERSIONS.fetch_add(1, crate::Ordering::Relaxed);",
            ),
        )
        .unwrap();
        for (name, body, success) in [
            ("baseline", body, true),
            ("no_guard", unguarded, false),
            ("late_guard", late, false),
            ("after_scalar_guard", after_scalar, false),
            ("global_listener", global, true),
        ] {
            let source = directory.join(format!("{name}.rs"));
            let binary = directory.join(name);
            let mut fixture = include_str!("../tests/fixtures/block_routing.rs")
                .replace("INDEX_PATH", &index.to_str().unwrap().replace('\\', "/"))
                .replace("FIRE_BODY", &body);
            if name == "global_listener" {
                fixture = fixture.replace("fn main()", "fn routing_main()");
                fixture.push_str(
                    r#"
fn main() {
    let b = BlockState(BlockKey(8), 0);
    game::api_values::bind(&registry::BlockRegistry(vec![Ok(b)]));
    let mut writes = vec![42];
    Game.fire(registry::BlockStateId(0), registry::BlockStateId(0), &mut writes);
    assert_eq!(CALLS.load(Ordering::Relaxed), 1);
    assert_eq!(writes, vec![42,99]);
    println!("ordinary global listener sees unrelated block B");
}
"#,
                );
            }
            std::fs::write(&source, fixture).unwrap();
            let compiled = std::process::Command::new("rustc")
                .args(["--edition=2024", "-O"])
                .arg(source)
                .arg("-o")
                .arg(&binary)
                .output()
                .unwrap();
            assert!(
                compiled.status.success(),
                "{}",
                String::from_utf8_lossy(&compiled.stderr)
            );
            let result = std::process::Command::new(binary).output().unwrap();
            assert_eq!(
                result.status.success(),
                success,
                "{name}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            println!(
                "{name}: {} {}",
                String::from_utf8_lossy(&result.stdout),
                if success { "passed" } else { "mutant killed" }
            );
        }
    }

    #[test]
    #[ignore = "daily"]
    fn block_crossing_runtime_and_mutants() {
        let state: Type = syn::parse_quote!(&mut BlockState);
        let sibling: Type = syn::parse_quote!(&mut u32);
        // Sibling first catches early commits even when the checked field follows it.
        let crossing = stack_crossing(
            &[("sibling".into(), &sibling), ("state".into(), &state)],
            None,
            "BlockProof",
            true,
            &Default::default(),
        )
        .unwrap();
        let body = format!(
            "{} callback(&mut __api_state, &mut __api_sibling); {}",
            crossing.before, crossing.after
        );
        let early = body.replace(
            "let __engine_sibling = __api_sibling;",
            "let __engine_sibling = __api_sibling; *sibling = __engine_sibling;",
        );
        let guard =
            "if !mod_api::__private::has_part_hook(mod_api::HookId::BlockProof) { return; }";
        let unguarded = body.replace(guard, "");
        assert_ne!(early, body);
        assert_ne!(unguarded, body);
        let silent = body.replace(
            "log::warn!(\"mod block state write refused: {error:?}\");",
            "",
        );
        assert_ne!(silent, body);
        let fixture = include_str!("../tests/fixtures/hook_crossing.rs");
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/hook-crossing-proof");
        std::fs::create_dir_all(&directory).unwrap();
        for (name, body, success) in [
            ("baseline", body, true),
            ("early_commit", early, false),
            ("no_guard", unguarded, false),
            ("silent_refusal", silent, false),
        ] {
            let source = directory.join(format!("{name}.rs"));
            let binary = directory.join(name);
            std::fs::write(&source, fixture.replace("FIRE_BODY", &body)).unwrap();
            let compiler = std::process::Command::new("rustc")
                .args(["--edition=2024", "-O"])
                .arg(&source)
                .arg("-o")
                .arg(&binary)
                .output()
                .unwrap();
            assert!(
                compiler.status.success(),
                "{}",
                String::from_utf8_lossy(&compiler.stderr)
            );
            let result = std::process::Command::new(binary).output().unwrap();
            assert_eq!(
                result.status.success(),
                success,
                "{name}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            println!(
                "{name}: {}{}",
                String::from_utf8_lossy(&result.stdout),
                if success { "passed" } else { "mutant killed" }
            );
        }
    }

    #[test]
    fn boundary_draw_context_is_borrowed_not_snapshotted() {
        let state: Type = syn::parse_quote!(BlockState);
        let draw: Type = syn::parse_quote!(&mut dyn CameraDrawContext);
        let replace: Type = syn::parse_quote!(&mut bool);
        let crossing = stack_crossing(
            &[
                ("state".into(), &state),
                ("draw".into(), &draw),
                ("replace".into(), &replace),
            ],
            None,
            "BlockScreenEffectDraw",
            false,
            &Default::default(),
        )
        .unwrap();
        assert_eq!(
            crossing.arguments,
            ["__api_state", "draw", "&mut __api_replace"]
        );
        assert!(!crossing.before.contains("__api_draw"));
        assert!(!crossing.after.contains("*draw"));
    }

    #[test]
    fn landing_writes_are_checked_and_staged_with_siblings() {
        let writes: Type = syn::parse_quote!(&mut Vec<LandingWrite>);
        let sibling: Type = syn::parse_quote!(&mut bool);
        let crossing = stack_crossing(
            &[("sibling".into(), &sibling), ("writes".into(), &writes)],
            None,
            "BlockLanding",
            false,
            &Default::default(),
        )
        .unwrap();
        assert!(crossing.before.contains("writes.try_into_api()"));
        assert!(!crossing.before.contains("ItemBoundary"));
        assert!(
            crossing.after.find("try_into_engine(&*self)").unwrap()
                < crossing.after.find("*sibling =").unwrap()
        );
    }

    #[test]
    fn gui_snapshot_and_writeback_are_guarded_and_context_free() {
        let draws: Type = syn::parse_quote!(&mut Option<Vec<GuiDraw>>);
        let crossing = stack_crossing(
            &[("draws".into(), &draws)],
            None,
            "HealthHud",
            false,
            &Default::default(),
        )
        .unwrap();
        assert!(
            crossing
                .before
                .starts_with("if !mod_api::__private::listened")
        );
        assert!(
            crossing
                .before
                .contains("match draws.try_into_api() { Ok(value) => value, Err(_) => return }")
        );
        assert!(crossing.after.contains(
            "match __api_draws.try_into_engine(&()) { Ok(value) => value, Err(_) => return }"
        ));
        assert!(crossing.after.ends_with("*draws = __engine_draws; "));
        assert!(!crossing.before.contains("ItemBoundary"));
        assert!(!crossing.after.contains("StackWriteError"));
    }
    #[test]
    fn completion_hook_converts_only_after_subscription_check() {
        let ty: Type = syn::parse_quote!(&mut Vec<Suggestion>);
        let crossing = stack_crossing(
            &[("suggestions".to_owned(), &ty)],
            None,
            "TabComplete",
            false,
            &Default::default(),
        )
        .unwrap();
        assert!(
            crossing
                .before
                .starts_with("if !mod_api::__private::listened")
        );
        assert!(crossing.before.contains("suggestions.try_into_api()"));
        assert_eq!(crossing.arguments, ["&mut __api_suggestions"]);
        let body = format!(
            "{{ {} dispatch(&mut __api_suggestions); {} }}",
            crossing.before, crossing.after
        );
        syn::parse_str::<syn::Block>(&body).unwrap();
    }
    #[test]
    #[ignore = "daily"]
    fn unsubscribed_owned_values_never_convert_or_allocate() {
        for record in ["ItemStack", "ParticleOptions"] {
            let stack: Type = syn::parse_str(&format!("&{record}")).unwrap();
            let claimed: Type = syn::parse_quote!(&mut bool);
            let args = [
                ("stack".to_owned(), &stack),
                ("claimed".to_owned(), &claimed),
            ];
            let crossing = stack_crossing(
                &args,
                None,
                "UseItem",
                record == "ItemStack",
                &Default::default(),
            )
            .unwrap();
            let body = format!(
                "{} mod_api::dispatch_use_item(self, {}); {}",
                crossing.before,
                crossing.arguments.join(", "),
                crossing.after
            );
            let source = r#"
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
struct Counter;
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
unsafe impl std::alloc::GlobalAlloc for Counter {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { std::alloc::System.alloc(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: std::alloc::Layout) {
        unsafe { std::alloc::System.dealloc(pointer, layout); }
    }
}
#[global_allocator] static ALLOCATOR: Counter = Counter;
static SUBSCRIBED: AtomicBool = AtomicBool::new(false);
static CONVERSIONS: AtomicUsize = AtomicUsize::new(0);
static DISPATCHES: AtomicUsize = AtomicUsize::new(0);
pub struct ItemStack;
pub struct ApiStack;
pub struct Game;
mod game { pub mod api_values {
    pub trait TryIntoApi { fn try_into_api(&self) -> Result<crate::ApiStack, ()>; }
    impl TryIntoApi for crate::ItemStack {
        fn try_into_api(&self) -> Result<crate::ApiStack, ()> {
            crate::CONVERSIONS.fetch_add(1, crate::Ordering::Relaxed);
            Ok(crate::ApiStack)
        }
    }
} }
mod mod_api {
    pub enum HookId { UseItem }
    pub mod __private {
        pub fn has_part_hook(_: super::HookId) -> bool {
            crate::SUBSCRIBED.load(crate::Ordering::Relaxed)
        }
    }
    pub fn dispatch_use_item(_: &mut crate::Game, _: &crate::ApiStack, claimed: &mut bool) {
        crate::DISPATCHES.fetch_add(1, crate::Ordering::Relaxed);
        *claimed = true;
    }
}
impl Game {
    fn fire_use_item(&mut self, stack: &ItemStack, claimed: &mut bool) { FIRE_BODY }
}
fn main() {
    let mut game = Game;
    let mut claimed = false;
    let allocations = ALLOCATIONS.load(Ordering::Relaxed);
    for _ in 0..1_000 { game.fire_use_item(&ItemStack, &mut claimed); }
    assert_eq!(ALLOCATIONS.load(Ordering::Relaxed), allocations);
    assert_eq!(CONVERSIONS.load(Ordering::Relaxed), 0);
    assert_eq!(DISPATCHES.load(Ordering::Relaxed), 0);
    assert!(!claimed);
    SUBSCRIBED.store(true, Ordering::Relaxed);
    game.fire_use_item(&ItemStack, &mut claimed);
    assert_eq!(CONVERSIONS.load(Ordering::Relaxed), 1);
    assert_eq!(DISPATCHES.load(Ordering::Relaxed), 1);
    assert!(claimed);
}
"#
            .replace("FIRE_BODY", &body)
            .replace("ItemStack", record)
            .replace(
                "has_part_hook",
                if record == "ItemStack" {
                    "has_part_hook"
                } else {
                    "listened"
                },
            );
            let target = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
            let unique = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let directory = target.join(format!("item-fire-{}-{unique}", std::process::id()));
            std::fs::create_dir_all(&directory).unwrap();
            let input = directory.join("fire.rs");
            let output = directory.join(format!("fire{}", std::env::consts::EXE_SUFFIX));
            std::fs::write(&input, source).unwrap();
            let compiler = std::process::Command::new("rustc")
                .args(["--edition=2024", "--crate-name=item_fire_counter"])
                .arg(&input)
                .arg("-o")
                .arg(&output)
                .output()
                .unwrap();
            assert!(
                compiler.status.success(),
                "{}",
                String::from_utf8_lossy(&compiler.stderr)
            );
            assert!(
                std::process::Command::new(output)
                    .status()
                    .unwrap()
                    .success()
            );
            std::fs::remove_dir_all(directory).unwrap();
        }
    }

    #[test]
    fn qualified_names_do_not_select_a_root_record_crossing() {
        for ty in [
            syn::parse_quote!(&foreign::ItemStack),
            syn::parse_quote!(&mod_api::ItemStack),
            syn::parse_quote!(&mut Vec<foreign::MerchantOffer>),
        ] {
            assert!(
                stack_crossing(
                    &[("value".to_owned(), &ty)],
                    None,
                    "AnyName",
                    false,
                    &Default::default()
                )
                .is_none()
            );
        }
        let ty = syn::parse_quote!(&mut Option<ItemStack>);
        assert!(
            stack_crossing(
                &[("value".to_owned(), &ty)],
                None,
                "AnyName",
                false,
                &Default::default()
            )
            .is_some()
        );
    }
    #[test]
    fn rule_hook_gates_before_copying_value() {
        let ty: Type = syn::parse_quote!(GameRuleValue);
        let crossing = stack_crossing(
            &[("value".to_owned(), &ty)],
            None,
            "GameRuleChanged",
            false,
            &Default::default(),
        )
        .unwrap();
        assert!(
            crossing
                .before
                .starts_with("if !mod_api::__private::listened")
        );
        assert!(crossing.before.contains("value.try_into_api()"));
        assert_eq!(crossing.arguments, ["__api_value"]);
        assert!(crossing.after.is_empty());
    }

    #[test]
    fn placement_hook_gates_before_snapshot_and_stages_the_answer() {
        let context: Type = syn::parse_quote!(&PlacementContext);
        let answer: Type = syn::parse_quote!(&mut Option<Option<BlockStateId>>);
        let crossing = stack_crossing(
            &[
                ("context".to_owned(), &context),
                ("answer".to_owned(), &answer),
            ],
            None,
            "StateForPlacement",
            true,
            &Default::default(),
        )
        .unwrap();
        assert!(
            crossing
                .before
                .starts_with("if !mod_api::__private::has_part_hook")
        );
        assert!(crossing.before.contains("context.try_into_api()"));
        assert_eq!(crossing.arguments, ["&__api_context", "&mut __api_answer"]);
        assert!(crossing.after.contains("*answer = __engine_answer"));
    }

    #[test]
    fn plain_hook_has_no_stack_seam() {
        let scalar: Type = syn::parse_quote!(&mut u32);
        assert!(
            stack_crossing(
                &[("power".to_owned(), &scalar)],
                None,
                "Plain",
                false,
                &Default::default()
            )
            .is_none()
        );
    }
}

fn carrier_fields(args: &[(String, Type)]) -> (String, &'static str) {
    let mut lifetimes = CarrierLifetimes::default();
    let fields = args
        .iter()
        .map(|(arg, ty)| {
            let mut ty = ty.clone();
            lifetimes.visit_type_mut(&mut ty);
            format!("pub {arg}: {},\n", ty.to_token_stream())
        })
        .collect();
    (fields, if lifetimes.used { "<'a>" } else { "" })
}

/// Names every reference and elided lifetime of a carrier's field types `'a`.
#[derive(Default)]
struct CarrierLifetimes {
    used: bool,
}

impl VisitMut for CarrierLifetimes {
    fn visit_type_reference_mut(&mut self, reference: &mut syn::TypeReference) {
        self.used = true;
        reference.lifetime = Some(syn::parse_quote!('a));
        self.visit_type_mut(&mut reference.elem);
    }
    fn visit_lifetime_mut(&mut self, lifetime: &mut syn::Lifetime) {
        if lifetime.ident == "_" {
            self.used = true;
            *lifetime = syn::parse_quote!('a);
        }
    }
}

/// `T` of an `Option<Answered<T>>` output, if that is its type.
fn answered_type(ty: &Type) -> Option<&Type> {
    generic_of(generic_of(ty, "Option")?, "Answered")
}

/// `T` of a `Vec<Answered<T>>` output, if that is its type.
fn answered_batch(ty: &Type) -> Option<&Type> {
    generic_of(generic_of(ty, "Vec")?, "Answered")
}

/// `T` of a `name<T>` type.
fn generic_of<'a>(ty: &'a Type, name: &str) -> Option<&'a Type> {
    let Type::Path(path) = ty else { return None };
    let segment = path.path.segments.last().filter(|s| s.ident == name)?;
    let syn::PathArguments::AngleBracketed(args) = &segment.arguments else {
        return None;
    };
    match args.args.first()? {
        syn::GenericArgument::Type(ty) => Some(ty),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile_probe(dir: &Path, name: &str, program: &str) -> std::path::PathBuf {
        let source = dir.join(format!("{name}.rs"));
        let binary = dir.join(name);
        std::fs::write(&source, program).unwrap();
        let output = std::process::Command::new("rustc")
            .arg("--edition=2024")
            .arg(&source)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        binary
    }

    #[test]
    #[ignore = "daily"]
    fn setting_changes_notify_only_the_owner() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let sources = super::super::sources(&root, super::super::FillMode::Require).unwrap();
        let file = syn::parse_file(&sources.hooks).unwrap();
        let function = file
            .items
            .into_iter()
            .find_map(|item| match item {
                syn::Item::Fn(f) if f.sig.ident == "dispatch_setting_changed" => Some(f),
                _ => None,
            })
            .unwrap();
        let function = function.to_token_stream().to_string();
        let dir = root.join("target/setting-owner-test");
        std::fs::create_dir_all(&dir).unwrap();
        for (name, function, succeeds) in [
            ("owner", function.clone(), true),
            (
                "broadcast",
                function.replace("if owner . id != event . mod_id { continue ; }", ""),
                false,
            ),
        ] {
            let program = format!(
                r#"
#![allow(dead_code, unused_variables)]
use std::sync::atomic::{{AtomicUsize, Ordering}};
static A: AtomicUsize = AtomicUsize::new(0);
static B: AtomicUsize = AtomicUsize::new(0);
struct Owner {{ id: &'static str }}
static OWNERS: [Owner; 2] = [Owner {{ id: "a" }}, Owner {{ id: "b" }}];
fn listened(_: generated::HookId) -> bool {{ true }}
fn listening(_: generated::HookId) -> impl Iterator<Item=(bool, &'static Owner)> {{ OWNERS.iter().map(|m| (false, m)) }}
mod runtime {{
    pub struct ListenerScope;
    impl ListenerScope {{
        pub fn new() -> Self {{ Self }}
        pub fn enter<'a>(&mut self, owner: &'a super::Owner, _: &str) -> &'a super::Owner {{ owner }}
    }}
}}
impl Owner {{ fn setting_changed(&self, _: &mut dyn generated::ClientHost, _: &mut generated::SettingChangedEvent<'_>) {{ if self.id == "a" {{ A.fetch_add(1, Ordering::Relaxed); }} else {{ B.fetch_add(1, Ordering::Relaxed); }} }} }}
mod generated {{
pub trait ClientHost {{}}
impl ClientHost for () {{}}
pub enum HookId {{ SettingChanged }}
pub struct SettingChangedEvent<'a> {{ pub mod_id: &'a str, pub key: &'a str }}
{function}
}}
fn main() {{ generated::dispatch_setting_changed(&mut (), "a", "toggle"); assert_eq!(A.load(Ordering::Relaxed), 1); assert_eq!(B.load(Ordering::Relaxed), 0); }}
"#
            );
            let binary = compile_probe(&dir, name, &program);
            assert_eq!(
                std::process::Command::new(binary)
                    .status()
                    .unwrap()
                    .success(),
                succeeds,
                "{name}"
            );
        }
    }

    #[test]
    #[ignore = "daily"]
    fn settings_boundary_owns_and_caches_values() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let source = std::fs::read_to_string(
            root.join("crates/horizon-client/src/game/native_hooks/base.rs"),
        )
        .unwrap();
        let source = source
            + &std::fs::read_to_string(
                root.join("crates/horizon-client/src/game/native_hooks/shared.rs"),
            )
            .unwrap();
        let file = syn::parse_file(&source).unwrap();
        let methods: String = file
            .items
            .into_iter()
            .filter_map(|item| match item {
                syn::Item::Impl(i) => Some(
                    i.items
                        .into_iter()
                        .filter_map(|item| match item {
                            syn::ImplItem::Fn(f)
                                if [
                                    "setting",
                                    "stored_setting",
                                    "set_setting",
                                    "store_setting",
                                    "another_mods",
                                    "native_setting_event",
                                ]
                                .contains(&f.sig.ident.to_string().as_str()) =>
                            {
                                Some(f.to_token_stream().to_string())
                            }
                            _ => None,
                        })
                        .collect::<String>(),
                ),
                _ => None,
            })
            .collect();
        let settings_source = std::fs::read_to_string(
            root.join("crates/horizon-client/src/game/native_hooks/mod_settings.rs"),
        )
        .unwrap();
        let settings_file = syn::parse_file(&settings_source).unwrap();
        let settings: String = settings_file
            .items
            .into_iter()
            .filter_map(|item| match item {
                syn::Item::Fn(f) => Some(f.to_token_stream().to_string()),
                syn::Item::Static(s) => Some(s.to_token_stream().to_string()),
                _ => None,
            })
            .collect();
        let dir = root.join("target/settings-boundary-test");
        std::fs::create_dir_all(&dir).unwrap();
        let program = format!(
            r#"
#![allow(dead_code)]
mod mod_api {{
    #[derive(Clone, Copy, Debug, PartialEq)] pub enum SettingValue {{ Toggle(bool), Choice(usize), Range(f64), Color(u32) }}
    pub enum SettingKind {{ Toggle, TextLine {{}}, TextList {{}} }}
    pub struct Spec {{ pub kind: SettingKind }}
    impl Spec {{ pub fn store(&self, value: SettingValue) -> Option<String> {{ match value {{ SettingValue::Toggle(v) => Some(v.to_string()), _ => None }} }} pub fn read(&self, raw: Option<&str>) -> SettingValue {{ SettingValue::Toggle(raw == Some("true")) }} pub fn read_text(&self, _: Option<&str>) -> Option<String> {{ None }} pub fn read_text_list(&self, _: Option<&str>) -> Option<Vec<String>> {{ None }} pub fn store_texts(&self, _: &[String]) -> Option<String> {{ None }} }}
    pub mod content {{ pub mod crash {{ pub fn current_native_mod() -> Option<&'static str> {{ Some("a") }} }} }}
    pub mod __private {{ pub fn setting(owner: &str, key: &str) -> Option<super::Spec> {{ (owner == "a" && key == "toggle").then_some(super::Spec {{ kind: super::SettingKind::Toggle }}) }} }}
}}
mod horizon_world {{ pub mod native_load_context {{ pub fn read_setting(dir: &std::path::Path, key: &str) -> Option<String> {{ std::fs::read_to_string(dir.join(key)).ok() }} }} }}
mod game {{
use crate::mod_api;
mod mod_settings {{
use crate::{{mod_api, horizon_world}};
use std::{{fs, path::{{Path, PathBuf}}, collections::HashMap, sync::{{LazyLock, Mutex}}}};
{settings}
pub(super) fn typed(dir: &Path, key: &str) -> Option<mod_api::SettingValue> {{ read_typed(dir, "a", key) }}
}}
use std::{{fs, path::PathBuf, cell::RefCell, collections::BTreeMap}};
struct Context;
impl Context {{ fn setting(&self, _: &str, _: &str) -> Option<String> {{ Some("loaded".into()) }} }}
enum NativeSettingValue {{ Toggle(bool), Choice {{ index: usize }}, Range {{ value: f64 }}, Color(u32), Text {{ value: String }}, TextList {{ values: Vec<String> }} }}
struct Setting {{ key: String, value: NativeSettingValue }}
struct Page {{ settings: Vec<Setting> }}
struct Row {{ id: String, native: Option<Page> }}
struct Mods {{ installed: Vec<Row> }}
struct Settings {{ mods: Mods }}
struct Game {{ settings: Settings, notifications: usize, loop_context: Context, setting_overrides: RefCell<BTreeMap<(String, String), String>>, root: PathBuf }}
impl Game {{
    fn native_setting_changed(&mut self, _: &str, _: &str) {{ self.notifications += 1; }}
    fn native_settings_refresh(&mut self, _: usize) {{}}
    fn native_data_dir(&self, id: &str) -> PathBuf {{ self.root.join(id) }}
    {methods}
}}
pub fn run(root: PathBuf) {{
    let mut game = Game {{ settings: Settings {{ mods: Mods {{ installed: vec![Row {{ id: "a".into(), native: Some(Page {{ settings: vec![Setting {{ key: "toggle".into(), value: NativeSettingValue::Toggle(true) }}] }}) }}] }} }}, notifications: 0, loop_context: Context, setting_overrides: RefCell::new(BTreeMap::new()), root }};
    assert_eq!(game.setting("a", "toggle"), None);
    assert_eq!(game.setting("b", "toggle"), None);
    game.set_setting("b", "toggle", "stolen");
    assert!(!game.native_data_dir("b").exists());
    game.set_setting("a", "toggle", "edited");
    assert_eq!(game.setting("a", "toggle").as_deref(), Some("edited"));
    game.native_setting_event(0, 0);
    assert_eq!(game.notifications, 1);
    game.set_setting("a", "toggle", "true");
    assert_eq!(mod_settings::typed(&game.native_data_dir("a"), "toggle"), Some(mod_api::SettingValue::Toggle(true)));
    fs::write(game.native_data_dir("a").join("toggle"), "false").unwrap();
    assert_eq!(mod_settings::typed(&game.native_data_dir("a"), "toggle"), Some(mod_api::SettingValue::Toggle(true)));
    assert_eq!(mod_settings::typed(&game.root.join("other"), "toggle"), Some(mod_api::SettingValue::Toggle(false)));
    game.set_setting("a", "toggle", "false");
    assert_eq!(mod_settings::typed(&game.native_data_dir("a"), "toggle"), Some(mod_api::SettingValue::Toggle(false)));
    fs::remove_file(game.native_data_dir("a").join("toggle")).unwrap();
    fs::create_dir(game.native_data_dir("a").join("toggle")).unwrap();
    assert!(!game.store_setting("a", "toggle", "true"));
    game.native_setting_event(0, 0);
    assert_eq!(game.notifications, 1, "failed persistence must not notify");
    fs::create_dir_all(game.root.join("b")).unwrap();
    fs::write(game.root.join("b/secret"), "secret").unwrap();
    game.set_setting("a", "../b/secret", "bad");
    assert_eq!(fs::read_to_string(game.root.join("b/secret")).unwrap(), "secret");
    assert_eq!(game.setting("a", "../b/secret"), None);
}}
}}
fn main() {{ game::run(std::env::args_os().nth(1).unwrap().into()); }}
"#
        );
        let binary = compile_probe(&dir, "boundary", &program);
        let data = dir.join("data");
        if data.exists() {
            std::fs::remove_dir_all(&data).unwrap();
        }
        assert!(
            std::process::Command::new(binary)
                .arg(data)
                .status()
                .unwrap()
                .success()
        );
    }

    #[test]
    #[ignore = "daily"]
    fn an_answered_collect_names_the_mod_of_each_entry() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let hook = Hook {
            name: "gather".into(),
            contract: Contract::Collect,
            out: Some("entries".into()),
            answered_by_mod: true,
            ..Hook::sample(
                "horizon_client::game::native_hooks::gather::Game<'_>::native_gather",
                Side::Server,
            )
        };
        let method: syn::ItemFn = syn::parse_quote! {
            fn native_gather(&mut self, entries: &mut Vec<Answered<u32>>) {
                let _ = (entries,);
            }
        };
        let sources = emit(&root, std::iter::once(&hook), &[method], &[]).unwrap();
        let (traits, dispatch) = (sources.traits, sources.dispatch);
        let program = format!(
            r#"
#![allow(dead_code, unused_variables)]
struct Gatherer {{ pushes: &'static [u32] }}
static MODS: [(&str, Gatherer); 3] = [("a", Gatherer {{ pushes: &[1, 2] }}), ("quiet", Gatherer {{ pushes: &[] }}), ("b", Gatherer {{ pushes: &[3] }})];
fn listened(_: generated::HookId) -> bool {{ true }}
fn contain_listener_refusal(f: impl FnOnce() -> bool) -> bool {{ f() }}
fn entered_with_id(_: generated::HookId, _: &str) -> impl Iterator<Item = (&'static str, &'static Gatherer)> {{ MODS.iter().map(|(id, m)| (*id, m)) }}
impl Gatherer {{ fn gather(&self, _: &mut dyn generated::ServerHost, event: &mut generated::GatherEvent<'_>) {{ assert!(event.entries.is_empty()); event.entries.extend(self.pushes); }} }}
mod generated {{
pub trait ServerHost {{}}
impl ServerHost for () {{}}
pub enum HookId {{ Gather }}
#[derive(Debug, PartialEq)]
pub struct Answered<T> {{ pub answer: T, pub mod_id: &'static str }}
pub trait Hooks {{ {traits} }}
{dispatch}
}}
use generated::Answered;
fn main() {{
    let mut entries = vec![Answered {{ answer: 0, mod_id: "game" }}];
    generated::dispatch_gather(&mut (), &mut entries);
    let entry = |answer, mod_id| Answered {{ answer, mod_id }};
    assert_eq!(entries, [entry(0, "game"), entry(1, "a"), entry(2, "a"), entry(3, "b")]);
}}
"#
        );
        let dir = root.join("target/answered-collect-test");
        std::fs::create_dir_all(&dir).unwrap();
        let binary = compile_probe(&dir, "main", &program);
        let run = std::process::Command::new(binary).output().unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
    }

    #[test]
    #[ignore = "daily"]
    fn an_answered_replace_with_an_owner_calls_only_that_mod() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let hook = Hook {
            name: "ask".into(),
            contract: Contract::Replace,
            out: Some("answer".into()),
            answered_by_mod: true,
            owner: Some("provider".into()),
            ..Hook::sample(
                "horizon_client::game::native_hooks::ask::Game<'_>::native_ask",
                Side::Server,
            )
        };
        let method: syn::ItemFn = syn::parse_quote! {
            fn native_ask(&mut self, provider: &str, secret: u128, answer: &mut Option<Answered<u32>>) {
                let _ = (provider, secret, answer);
            }
        };
        let sources = emit(&root, std::iter::once(&hook), &[method], &[]).unwrap();
        let (traits, dispatch) = (sources.traits, sources.dispatch);
        // "first" answers everything it is asked, so only the filter keeps it from ending the
        // query before the provider; every mod counts the times it was called.
        let program = format!(
            r#"
#![allow(dead_code, unused_variables)]
use std::sync::atomic::{{AtomicU32, Ordering}};
struct Mod {{ id: &'static str, answer: u32, calls: AtomicU32 }}
static MODS: [Mod; 3] = [
    Mod {{ id: "first", answer: 1, calls: AtomicU32::new(0) }},
    Mod {{ id: "provider", answer: 2, calls: AtomicU32::new(0) }},
    Mod {{ id: "last", answer: 3, calls: AtomicU32::new(0) }},
];
fn listened(_: generated::HookId) -> bool {{ true }}
fn contain_listener_refusal(f: impl FnOnce() -> bool) -> bool {{ f() }}
fn entered_owned_with_id(_: generated::HookId, _: &str, owner: &str) -> impl Iterator<Item = (&'static str, &'static Mod)> {{
    let owner = owner.to_owned();
    MODS.iter().filter(move |m| m.id == owner).map(|m| (m.id, m))
}}
impl Mod {{ fn ask(&self, _: &mut dyn generated::ServerHost, _: &mut generated::AskEvent<'_>) -> Option<u32> {{ self.calls.fetch_add(1, Ordering::Relaxed); Some(self.answer) }} }}
mod generated {{
pub trait ServerHost {{}}
impl ServerHost for () {{}}
pub enum HookId {{ Ask }}
#[derive(Debug, PartialEq)]
pub struct Answered<T> {{ pub answer: T, pub mod_id: &'static str }}
pub trait Hooks {{ {traits} }}
{dispatch}
}}
use generated::Answered;
fn main() {{
    let mut answer = None;
    generated::dispatch_ask(&mut (), "provider", 7, &mut answer);
    assert_eq!(answer, Some(Answered {{ answer: 2, mod_id: "provider" }}));
    let calls: Vec<u32> = MODS.iter().map(|m| m.calls.load(Ordering::Relaxed)).collect();
    assert_eq!(calls, [0, 1, 0], "only the owner is called");
    let mut none = None;
    generated::dispatch_ask(&mut (), "absent", 7, &mut none);
    assert_eq!(none, None);
}}
"#
        );
        let dir = root.join("target/answered-owner-test");
        std::fs::create_dir_all(&dir).unwrap();
        let binary = compile_probe(&dir, "main", &program);
        let run = std::process::Command::new(binary).output().unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
    }

    #[test]
    fn an_answered_collect_needs_answered_entries() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let hook = Hook {
            name: "gather".into(),
            contract: Contract::Collect,
            out: Some("entries".into()),
            answered_by_mod: true,
            ..Hook::sample(
                "horizon_client::game::native_hooks::gather::Game<'_>::native_gather",
                Side::Server,
            )
        };
        let method: syn::ItemFn = syn::parse_quote! {
            fn native_gather(&mut self, entries: &mut Vec<u32>) {
                let _ = (entries,);
            }
        };
        let refused = emit(&root, std::iter::once(&hook), &[method], &[]).err();
        assert_eq!(
            refused.as_deref(),
            Some("gather: output must be Vec<Answered<T>>")
        );
    }

    #[test]
    fn a_new_hook_over_the_limit_needs_the_carrier() {
        assert!(target_parameters("new_hook", "native_new_hook", 7, "NewHookCall").is_ok());
        let refused = target_parameters("new_hook", "native_new_hook", 8, "NewHookCall");
        assert!(refused.unwrap_err().contains("one NewHookCall"));
    }

    #[test]
    #[ignore = "daily"]
    fn scoped_native_hook_uses_selected_host_and_game_hooks_keep_their_receiver() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let fire = super::super::sources(&root, super::super::FillMode::Require)
            .unwrap()
            .fire;
        let compact: String = fire.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(compact.contains("mod_api::dispatch_living_change_target(self.host,call)"));
        assert!(
            compact.contains("mod_api::dispatch_living_visibility(self,entity,looking,visibility)")
        );
    }

    #[test]
    #[ignore = "daily"]
    fn a_worldgen_part_method_takes_the_worldgen_context_and_reads_the_published_table() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let hooks = super::super::sources(&root, super::super::FillMode::Require)
            .unwrap()
            .hooks;
        let compact: String = hooks.chars().filter(|c| !c.is_whitespace()).collect();
        fn dispatch<'a>(compact: &'a str, name: &str) -> &'a str {
            let start = compact
                .find(&format!("fndispatch_{name}("))
                .unwrap_or_else(|| panic!("no dispatch for {name}"));
            let body = &compact[start..];
            &body[..body.find("#[doc(hidden)]").unwrap_or(body.len())]
        }
        let method = &compact[compact.find("fnon_tree_grow(").unwrap()..];
        assert!(method.starts_with("fnon_tree_grow(&self,context:&dynWorldgenHost,"));
        let worldgen = dispatch(&compact, "on_tree_grow");
        assert!(worldgen.contains("=super::worldgen_parts();"));
        assert!(!worldgen.contains("super::parts("));
        // Every other scoped hook keeps this thread's table, `is_ladder`'s loop context included.
        assert!(
            dispatch(&compact, "is_ladder")
                .contains("=super::parts(HookId::IsLadder,\"is_ladder\");")
        );
    }

    #[test]
    fn part_cancel_hook_emits_global_and_part_dispatch_under_one_hook_id() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let hook = Hook {
            name: "stacked".into(),
            contract: Contract::Cancel,
            out: Some("canceled".into()),
            part: Some(PartKind::Item),
            ..Hook::sample(
                "horizon_client::game::native_hooks::stacked::Game<'_>::native_stacked",
                Side::Both,
            )
        };
        let method: syn::ItemFn = syn::parse_quote! {
            fn native_stacked(&mut self, canceled: &mut bool) {
                let _ = (canceled,);
            }
        };
        let generated = emit(&root, std::iter::once(&hook), &[method], &[]).unwrap();
        assert!(generated.traits.contains("fn stacked("));
        assert!(
            generated
                .part_traits
                .get("ItemPart")
                .is_some_and(|s| s.contains("fn stacked("))
        );
        assert!(generated.dispatch.contains("pub fn dispatch_stacked("));
        assert!(
            generated
                .dispatch
                .contains("pub fn dispatch_stacked_part(item: &str,")
        );
        assert!(
            generated
                .dispatch
                .contains("has_part_hook(HookId::Stacked)")
        );
        assert!(generated.dispatch.contains("table.item(|| Some(item))"));
        assert_eq!(generated.hook_ids.matches("Stacked,").count(), 1);
    }
}
fn contains_boundary(ty: &Type, names: &[&str]) -> bool {
    use syn::visit::Visit;
    struct Boundary<'a> {
        found: bool,
        names: &'a [&'a str],
    }
    impl<'ast> Visit<'ast> for Boundary<'_> {
        fn visit_type_path(&mut self, path: &'ast syn::TypePath) {
            // Only bare names have the emitted API module's provenance.
            self.found |= path.path.segments.len() == 1
                && path
                    .path
                    .segments
                    .last()
                    .is_some_and(|s| self.names.contains(&s.ident.to_string().as_str()));
            syn::visit::visit_type_path(self, path);
        }
    }
    let mut boundary = Boundary {
        found: false,
        names,
    };
    boundary.visit_type(ty);
    boundary.found
}

fn stack_list_output(ty: &Type) -> bool {
    contains_boundary(ty, &["ItemStack"]) && contains_boundary(ty, &["Vec"])
}

#[cfg(test)]
#[path = "dispatch/stack_count_tests.rs"]
mod stack_count_tests;
