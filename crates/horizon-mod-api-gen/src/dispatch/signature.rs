use super::*;

impl NativeTarget {
    pub(super) fn resolve(
        root: &Path,
        hook: &Hook,
        methods: &[syn::ItemFn],
    ) -> Result<Self, String> {
        let name = hook.name.as_str();
        let native = format!("native_{name}");
        let target = hook.target.as_str();
        let is_render = is_render(hook);
        let external = free_function_source(target);
        let in_game = external.is_none();
        let (method, call) = if let Some((krate, path)) = external {
            let Some((module, function)) = path.rsplit_once("::") else {
                return Err(format!("wrong target for {name}"));
            };
            if function != if is_render { name } else { &native } {
                return Err(format!("wrong target for {name}"));
            }
            let path = root
                .join("crates")
                .join(krate)
                .join("src")
                .join(format!("{}.rs", module.replace("::", "/")));
            let source =
                fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let file = syn::parse_file(&source).map_err(|e| e.to_string())?;
            let functions: Vec<_> = file
                .items
                .into_iter()
                .filter_map(|item| match item {
                    Item::Fn(function) => Some(function),
                    _ => None,
                })
                .collect();
            let method = one_function(functions.iter(), function)?;
            (
                method.clone(),
                // A hook in the mod API crate, or in a crate above it, calls its dispatch
                // directly; one below it calls the callback the game installs.
                if matches!(krate, "horizon-mod-api" | "horizon-client-render")
                    || crate::has_call(&method.block, &format!("dispatch_{name}"))
                {
                    format!("dispatch_{name}")
                } else {
                    name.to_owned()
                },
            )
        } else {
            if !target.starts_with("horizon_client::game::")
                || !target.ends_with(&format!("::{native}"))
            {
                return Err(format!("wrong target for {name}"));
            }
            (
                if target.starts_with("horizon_client::game::native_hooks::") {
                    one_function(methods.iter(), &native)?.clone()
                } else {
                    crate::named_hooks::resolve(root, target, name)?
                },
                format!("dispatch_{name}"),
            )
        };
        let fill = !is_render && needs_fill(&method, &call, in_game)?;
        Ok(Self {
            method,
            native,
            call,
            in_game,
            fill,
        })
    }

    pub(super) fn inputs(&self, hook: &Hook) -> Result<HookInputs, String> {
        let name = hook.name.as_str();
        let native = &self.native;
        let sig = &self.method.sig;
        let mut native_args = Vec::new();
        let mut receiver_mut = None;
        for arg in &sig.inputs {
            match arg {
                FnArg::Receiver(r) => {
                    receiver_mut = Some(r.mutability.is_some());
                }
                FnArg::Typed(arg) => {
                    let Pat::Ident(pat) = &*arg.pat else {
                        return Err(format!("unsupported argument in {name}"));
                    };
                    native_args.push((pat.ident.to_string(), &*arg.ty));
                }
            }
        }
        // A hook that declares its parameters is called with them as one `<Name>Call`.
        let carrier = format!("{}Call", hook_id(name));
        let declared = hook
            .call
            .iter()
            .map(|(arg, ty)| Ok((arg.clone(), syn::parse_str::<Type>(ty)?)))
            .collect::<Result<Vec<_>, syn::Error>>()
            .map_err(|e| format!("{name}: {e}"))?;
        let mut args: Vec<(String, &Type)> = if declared.is_empty() {
            target_parameters(name, native, sig.inputs.len(), &carrier)?;
            native_args
        } else {
            let taken_ticks = native_args.iter().position(|(arg, _)| arg == "ticks");
            let others: Vec<_> = native_args
                .iter()
                .filter(|(arg, _)| arg != "ticks")
                .collect();
            let [(call_arg, call_ty)] = others[..] else {
                return Err(format!(
                    "{name}: {native} takes its declared parameters as one `call: {carrier}`"
                ));
            };
            if call_arg != "call" || !call_ty.to_token_stream().to_string().contains(&carrier) {
                return Err(format!(
                    "{name}: {native} takes its declared parameters as one `call: {carrier}`"
                ));
            }
            taken_ticks
                .map(|index| native_args[index].clone())
                .into_iter()
                .chain(declared.iter().map(|(arg, ty)| (arg.clone(), ty)))
                .collect()
        };
        let is_level = host_param::is_level(hook);
        let ticks = is_level
            && args.iter().any(|(name, ty)| {
                name == "ticks" && ty.to_token_stream().to_string() == "& mut Ticks"
            });
        host_param::validate(hook, name, is_level, receiver_mut, ticks)?;
        let context = host_param::context_param(hook, &mut args)?;
        if ticks {
            args.retain(|(name, _)| name != "ticks");
        }
        let host = context.or_else(|| host_param::host_param(hook, receiver_mut, ticks));
        // Engine-inferred state types become owned API values at the checked crossing.
        // Explicit catalog declarations remain authoritative.
        let carried = args
            .into_iter()
            .map(|(name, ty)| {
                let mut ty = ty.clone();
                if declared.is_empty() {
                    use syn::visit_mut::VisitMut;
                    struct ApiState;
                    impl VisitMut for ApiState {
                        fn visit_type_path_mut(&mut self, ty: &mut syn::TypePath) {
                            if ty.path.segments.len() == 1 && ty.path.is_ident("BlockStateId") {
                                ty.path = syn::parse_quote!(BlockState);
                            }
                            syn::visit_mut::visit_type_path_mut(self, ty);
                        }
                    }
                    ApiState.visit_type_mut(&mut ty);
                }
                (name, ty)
            })
            .collect();
        Ok(HookInputs {
            carried,
            carrier: (!declared.is_empty()).then_some(carrier),
            receiver_mut,
            host,
        })
    }
}

impl<'a> HookPlan<'a> {
    pub(super) fn new(hook: &'a Hook, inputs: &'a HookInputs) -> Result<Self, String> {
        let name = hook.name.as_str();
        let mut args: Vec<_> = inputs
            .carried
            .iter()
            .map(|(arg, ty)| (arg.clone(), ty))
            .collect();
        let mut used: HashSet<_> = args.iter().map(|(name, _)| name.clone()).collect();
        let mod_item = fresh_name("mod_hook", &mut used);
        let part_list = fresh_name("parts", &mut used);
        let part_item = fresh_name("part", &mut used);
        let part_table = fresh_name("part_table", &mut used);
        let replacement = fresh_name("replacement", &mut used);
        let receives = fresh_name("receives_cancelled", &mut used);
        let mod_entry = fresh_name("mod_entry", &mut used);
        let entered = fresh_name("_entered", &mut used);
        let batch = fresh_name("batch", &mut used);
        let contract = hook.contract;
        let out = hook.out.as_deref();
        let output = if let Some(out) = out {
            let index = args
                .iter()
                .position(|(n, _)| n == out)
                .ok_or_else(|| format!("missing output {out} in {name}"))?;
            Some(args.remove(index))
        } else {
            None
        };
        if hook.stack_count.is_some() {
            crate::catalog::validate_stack_count_output(name, output.as_ref().map(|(_, ty)| *ty))
                .map_err(|error| error.to_string())?;
        }
        let collect_cancel = contract == Contract::Collect
            && hook.cancellable == Some(true)
            && args.iter().any(|(name, ty)| {
                name == "cancel" && ty.to_token_stream().to_string() == "& mut bool"
            });
        let result = listener_result(hook, output.as_ref(), collect_cancel)?;
        let host = inputs.host.as_ref().map(|param| {
            let base = if hook.context.is_some() {
                "context"
            } else if host_param::is_level(hook) {
                "level"
            } else {
                "host"
            };
            (fresh_name(base, &mut used), param)
        });
        let scoped = part_scope(hook, &args, host.as_ref().map(|(name, _)| name.as_str()))?;
        let event = fresh_name("event", &mut used);
        let item_key = (hook.part == Some(PartKind::Item)).then(|| fresh_name("item", &mut used));
        Ok(Self {
            hook,
            inputs,
            args,
            output,
            host,
            scoped,
            result,
            collect_cancel,
            event_type: crate::event_type(name),
            names: Bindings {
                mod_item,
                part_list,
                part_item,
                part_table,
                replacement,
                receives,
                mod_entry,
                entered,
                batch,
                event,
                item_key,
            },
        })
    }
}

fn listener_result(
    hook: &Hook,
    output: Option<&(String, &Type)>,
    collect_cancel: bool,
) -> Result<String, String> {
    let name = hook.name.as_str();
    let contract = hook.contract;
    let answered = hook.answered_by_mod;
    Ok(if collect_cancel {
        " -> Flow".to_owned()
    } else if let Some((_, ty)) = output {
        let Type::Reference(reference) = ty else {
            return Err(format!("output must be a mutable reference in {name}"));
        };
        if reference.mutability.is_none() {
            return Err(format!("output must be a mutable reference in {name}"));
        }
        match contract {
            Contract::Cancel if reference.elem.to_token_stream().to_string() == "bool" => {
                " -> Flow".to_owned()
            }
            Contract::Replace if answered => {
                let answer = answered_type(&reference.elem)
                    .ok_or_else(|| format!("{name}: output must be Option<Answered<T>>"))?;
                format!(" -> Option<{}>", answer.to_token_stream())
            }
            Contract::Replace => format!(" -> {}", reference.elem.to_token_stream()),
            Contract::Collect if answered && answered_batch(&reference.elem).is_none() => {
                return Err(format!("{name}: output must be Vec<Answered<T>>"));
            }
            Contract::Collect => String::new(),
            _ => return Err(format!("unexpected output type for {name}")),
        }
    } else {
        String::new()
    })
}

/// A scoped hook's trait and the lookup of parts attached to its key argument.
fn part_scope(
    hook: &Hook,
    args: &[(String, &Type)],
    host: Option<&str>,
) -> Result<Option<(&'static str, String)>, String> {
    let Some(scope) = &hook.scope else {
        return Ok(None);
    };
    let name = hook.name.as_str();
    let key = scope.key.as_str();
    let (part_trait, table) = match scope.kind {
        PartKind::Block => ("BlockPart", "block"),
        PartKind::BlockEntity => ("BlockEntityPart", "block_entity"),
        PartKind::Item => ("ItemPart", "item"),
        PartKind::Menu => ("MenuPart", "menu"),
        PartKind::Fluid => ("FluidPart", "fluid"),
        PartKind::Entity => ("EntityPart", "entity"),
    };
    if is_render(hook) {
        return Err(format!("render hook {name} cannot be scoped"));
    }
    let (_, ty) = args
        .iter()
        .find(|(arg, _)| arg == key)
        .ok_or_else(|| format!("key {key} is not an argument of {name}"))?;
    let key_type = ty.to_token_stream().to_string().replace("mod_api :: ", "");
    let lookup = match key_type.as_str() {
        "BlockState" if table == "block" => format!("block_value({key})"),
        "BlockState" => {
            format!("{table}(|| super::content::registry_keys::block_id({key}.block()))")
        }
        "& ItemStack" => {
            format!("{table}(|| super::content::registry_keys::item_id({key}.item()))")
        }
        "& PlacementContext" if table == "item" => {
            format!("item(|| {key}.item.and_then(super::content::registry_keys::item_id))")
        }
        "BlockEntityTypeKey" if table == "block_entity" => format!(
            "block_entity_kind(|| super::content::registry_keys::block_entity_type_name({key}))"
        ),
        "& str" => format!("{table}(|| Some({key}))"),
        "BlockEntityRef" if table == "block_entity" => {
            let host = host.ok_or("block entity handle needs a Host")?;
            format!(
                "block_entity_kind(|| {key}.kind({host}).and_then(super::content::registry_keys::block_entity_type_name))"
            )
        }
        // An entity's type id need not be its block's: its own table.
        "& ModBlockEntity" | "& mut ModBlockEntity" => {
            format!("block_entity_kind(|| Some({key}.id()))")
        }
        other => return Err(format!("key {key} of {name} has type {other}")),
    };
    Ok(Some((part_trait, lookup)))
}
