use super::*;

#[derive(Default)]
struct EventFields {
    lifetimes: EventLifetimes,
    fields: String,
    inits: Vec<String>,
    write_back: String,
    // The fields an isolated dispatch rolls back to the requested values on a listener's
    // unwind (arismoko/horizon#2414 ruling), each with whether the event holds it behind a `&mut`.
    rollback: Vec<(String, bool)>,
    undo: Declined,
}

impl EventFields {
    fn push(&mut self, plan: &HookPlan<'_>, name: &str, ty: &Type) -> Result<(), String> {
        let hook = plan.hook;
        let contract = hook.contract;
        let answered = hook.answered_by_mod;
        let out = hook.out.as_deref();
        let event = &plan.names.event;
        let event_type = &plan.event_type;
        let batch = &plan.names.batch;
        let ty_str = ty.to_token_stream().to_string();
        let mutable_entity = ty_str == "& mut ModBlockEntity";
        let optional_mutable_entity = ty_str == "Option < & mut ModBlockEntity >";
        // An answered collect hook's mods each push plain entries into their own batch;
        // dispatch, not the mod, names the mod on each.
        let batch_entry = (answered && contract == Contract::Collect && Some(name) == out)
            .then(|| match ty {
                Type::Reference(reference) => answered_batch(&reference.elem),
                _ => None,
            })
            .flatten();
        let field_ty = if mutable_entity {
            syn::parse_quote!(ModBlockEntityView<'_>)
        } else if optional_mutable_entity {
            syn::parse_quote!(Option<ModBlockEntityView<'_>>)
        } else if let Some(entry) = batch_entry {
            syn::parse_quote!(&mut Vec<#entry>)
        } else {
            ty.clone()
        };
        let (field, scalar) = self.lifetimes.field(&field_ty);
        let reborrow =
            hook.undo_declined && matches!(ty, Type::Reference(r) if r.mutability.is_some());
        if reborrow {
            if scalar {
                return Err(format!(
                    "{}: undo_declined does not support the mutable scalar {name}",
                    hook.name
                ));
            }
            if mutable_entity {
                self.undo
                    .keep
                    .push_str(&format!("let __asked_{name} = {name}.snapshot(); "));
                self.undo
                    .restore
                    .push_str(&format!("{name}.apply_snapshot(__asked_{name}.clone()); "));
            } else {
                self.undo
                    .keep
                    .push_str(&format!("let __asked_{name} = {name}.clone(); "));
                self.undo
                    .restore
                    .push_str(&format!("{name}.clone_from(&__asked_{name}); "));
            }
        }
        if scalar {
            self.rollback.push((name.to_owned(), false));
        } else if matches!(&field_ty, Type::Reference(reference) if reference.mutability.is_some())
        {
            if hook.isolate && !rollback_pointee_is_copy(&field_ty) {
                return Err(format!(
                    "{}: isolate rolls a listener's writes back to the requested values; \
                     its mutable argument {name} must be a Copy primitive or a fixed array \
                     of them",
                    hook.name
                ));
            }
            self.rollback.push((name.to_owned(), true));
        }
        let visibility = if event_type == "ApplyEffectTickEvent" && name == "changes" {
            "pub(super)"
        } else {
            "pub"
        };
        self.fields.push_str(&format!(
            "{visibility} {name}: {},\n",
            field.to_token_stream()
        ));
        if scalar {
            self.inits.push(format!("{name}: *{name}"));
            self.write_back
                .push_str(&format!("*{name} = {event}.{name};"));
        } else if mutable_entity {
            self.inits.push(if hook.undo_declined {
                format!("{name}: ModBlockEntityView::new(&mut *{name})")
            } else {
                format!("{name}: ModBlockEntityView::new({name})")
            });
        } else if optional_mutable_entity {
            self.inits
                .push(format!("{name}: {name}.map(ModBlockEntityView::new)"));
        } else if batch_entry.is_some() {
            self.inits.push(format!("{name}: &mut {batch}"));
        } else if reborrow {
            self.inits.push(format!("{name}: &mut *{name}"));
        } else {
            self.inits.push(name.to_owned());
        }
        Ok(())
    }

    fn cancellation(&mut self, plan: &HookPlan<'_>) -> Result<(), String> {
        let name = &plan.hook.name;
        if plan.args.iter().any(|(arg, _)| arg == "cancelled") {
            return Err(format!(
                "{name}: a cancel hook's event has its own `cancelled` field"
            ));
        }
        self.fields.push_str("/// Whether the event is cancelled: by the game or an earlier listener, or by this one\n/// setting it. Only a listener that receives cancelled events (`#[listener(receive_cancelled)]`)\n");
        self.fields.push_str(if plan.sticky_cancel() {
            "/// sees `true`. Once handled, the command skips ordinary parsing even if a later listener clears this field.\n"
        } else {
            "/// sees `true`, and setting it back to `false` lets the game's behaviour run.\n"
        });
        self.fields.push_str("pub cancelled: bool,\n");
        self.inits
            .push(format!("cancelled: *{}", plan.cancel_out().unwrap()));
        Ok(())
    }
}

impl HookPlan<'_> {
    // A draw surface reaches mods as its context's trait object, which the native call
    // builds from `Game` and the surface.
    fn dispatch_type<'a>(
        &self,
        name: &'a str,
        ty: &Type,
        contexts: &[DrawContext],
        surface_calls: &mut std::collections::HashMap<&'a str, String>,
    ) -> Result<Type, String> {
        let drawn = DrawContext::of(contexts, ty);
        if let Some((context, mutable)) = drawn {
            if !mutable || self.inputs.receiver_mut != Some(false) {
                return Err(format!(
                    "{}: a drawing hook takes &self and its surface as &mut",
                    self.hook.name
                ));
            }
            surface_calls.insert(
                name,
                format!(
                    "&mut crate::game::host::draw::{}::new(self, {name})",
                    context.game_struct()
                ),
            );
        }
        let mut owned_ty = match drawn {
            Some((context, _)) => {
                syn::parse_str(&format!("&mut dyn {}", context.trait_name)).expect("a trait name")
            }
            None => ty.clone(),
        };
        struct OwnedLootContext;
        impl syn::visit_mut::VisitMut for OwnedLootContext {
            fn visit_type_path_mut(&mut self, path: &mut syn::TypePath) {
                if path.path.segments.len() == 1 && path.path.segments[0].ident == "LootContext" {
                    path.path.segments[0].arguments = syn::PathArguments::None;
                } else {
                    syn::visit_mut::visit_type_path_mut(self, path);
                }
            }
        }
        syn::visit_mut::VisitMut::visit_type_mut(&mut OwnedLootContext, &mut owned_ty);
        Ok(owned_ty)
    }

    /// Render hooks expose just the event declaration, not a listener or dispatch.
    pub(super) fn event<'a>(
        &'a self,
        contexts: &[DrawContext],
        calls: &mut String,
        render_dispatch: &mut String,
    ) -> Result<Option<EventSource<'a>>, String> {
        let hook = self.hook;
        let name = hook.name.as_str();
        let contract = hook.contract;
        let args = &self.args;
        let output = &self.output;
        let host = &self.host;
        let event_type = &self.event_type;
        let event = &self.names.event;
        let mut trait_params = vec!["&self".to_owned()];
        let mut dispatch_params = Vec::new();
        let mut call_args = Vec::new();
        if let Some((name, param)) = host {
            trait_params.push(format!("{name}: {}", param.ty));
            let by_side = param.ty == "HostSide" || param.ty == "LevelSide";
            dispatch_params.push(format!(
                "{}{name}: {}",
                if by_side { "mut " } else { "" },
                param.ty
            ));
            call_args.push(if by_side {
                format!("{name}.reborrow()")
            } else if param.ty.starts_with("&mut ") {
                format!("&mut *{name}")
            } else {
                name.clone()
            });
        }

        let mut fields = EventFields::default();
        let stack_outputs: Vec<_> = args
            .iter()
            .chain(output.as_ref().filter(|_| contract == Contract::Collect))
            .filter_map(|(name, ty)| match ty {
                Type::Reference(reference)
                    if reference.mutability.is_some() && stack_list_output(ty) =>
                {
                    Some((name, &reference.elem))
                }
                _ => None,
            })
            .collect();
        // Keep the last accepted API value, not a new clone for every untouched listener.
        let stack_snapshots = stack_outputs
            .iter()
            .map(|(name, _)| format!("let mut __previous_{name} = {name}.clone();"))
            .collect::<String>();
        let stack_after = stack_outputs.iter().map(|(output, _)| format!(
            "if *{event}.{output} != __previous_{output} {{ match __validate_{output}({event}.{output}) {{ Ok(()) => __previous_{output} = {event}.{output}.clone(), Err(error) => {{ *{event}.{output} = __previous_{output}.clone(); log::warn!(\"mod {{}} hook {name} output {output} refused: {{error:?}}\", super::content::crash::current_native_mod().unwrap_or(\"unknown\")); }} }} }}"
        )).collect::<String>();
        let collected = output.as_ref().filter(|_| contract == Contract::Collect);
        let mut surface_calls = std::collections::HashMap::new();
        for (name, ty) in args.iter().chain(collected) {
            let ty = self.dispatch_type(name, ty, contexts, &mut surface_calls)?;
            dispatch_params.push(format!("{name}: {}", ty.to_token_stream()));
            if self.collect_cancel && name == "cancel" {
                continue;
            }
            fields.push(self, name, &ty)?;
        }
        if self.mod_cancel() {
            fields.cancellation(self)?;
        }
        if let Some((name, ty)) = output.as_ref().filter(|_| contract != Contract::Collect) {
            dispatch_params.push(format!("{name}: {}", ty.to_token_stream()));
        }
        if let Some(carrier) = &self.inputs.carrier {
            dispatch_params.truncate(usize::from(host.is_some()));
            let (fields, generics) = carrier_fields(&self.inputs.carried);
            dispatch_params.push(format!(
                "call: calls::{carrier}{}",
                if generics.is_empty() { "" } else { "<'_>" }
            ));
            calls.push_str(&format!(
                "/// What the game passes `dispatch_{name}`: the hook's declared parameters.\n#[doc(hidden)]\n#[allow(missing_docs)]\n// no wire: internal call carrier, not an owned boundary value.\npub struct {carrier}{generics} {{\n{fields}}}\n"
            ));
        }
        for (name, ty) in &stack_outputs {
            dispatch_params.push(format!(
                "__validate_{name}: &mut dyn FnMut(&{ty}) -> Result<(), StackWriteError>",
                ty = ty.to_token_stream()
            ));
        }
        let EventFields {
            lifetimes,
            fields,
            inits,
            write_back,
            rollback,
            undo,
        } = fields;
        let (generics, elided) = match (lifetimes.a, lifetimes.b) {
            (_, true) => ("<'a, 'b>", "<'_, '_>"),
            (true, false) => ("<'a>", "<'_>"),
            (false, false) => ("", ""),
        };
        let wire_form = if generics.is_empty() {
            "#[derive(horizon_mod_api_macros::Wire)]"
        } else {
            "// no wire: borrowed event crosses as call arguments."
        };
        if is_render(hook) {
            render_dispatch.push_str(&format!(
                "#[allow(missing_docs)]\n{wire_form}\npub struct {event_type}{generics} {{\n{fields}}}\n"
            ));
            return Ok(None);
        }
        let trait_name = self.scoped.as_ref().map_or("Hooks", |(name, _)| *name);
        let declaration = format!(
            "/// What [`{trait_name}::{name}`] is told. Each field is that hook's argument of the same name, described in the hook's doc.\n#[allow(missing_docs)]\n{wire_form}\npub struct {event_type}{generics} {{\n{fields}}}\n"
        );
        // An owned event keeps the layout a published SDK had under its other name.
        let declaration = match &hook.wire {
            Some(wire) => {
                let name = crate::event_type(wire);
                let named = format!("::Wire)]\n#[wire(name = {name:?})]\n");
                declaration.replacen("::Wire)]\n", &named, 1)
            }
            None => declaration,
        };
        trait_params.push(format!("{event}: &mut {event_type}{elided}"));
        call_args.push(format!("&mut {event}"));
        let batch = &self.names.batch;
        let build = format!(
            "{stack_snapshots}{}let {}{event} = {event_type} {{ {} }};",
            if hook.answered_by_mod && contract == Contract::Collect {
                format!("let mut {batch} = Vec::new(); ")
            } else {
                String::new()
            },
            if matches!(name, "blocks" | "items") {
                ""
            } else {
                "mut "
            },
            inits.join(", "),
        );
        let build = if name == "block_entity_tick" {
            format!("{build} let mut tick_changed = false;")
        } else {
            build
        };
        let write_back = if name == "block_entity_tick" {
            format!(
                "*{event}.reply = if tick_changed {{ BlockEntityTickReply::Changed }} else {{ BlockEntityTickReply::Unchanged }}; {write_back}"
            )
        } else {
            write_back
        };
        Ok(Some(EventSource {
            declaration,
            surface_calls,
            trait_params,
            dispatch_params: dispatch_params.join(", "),
            invoke: call_args.join(", "),
            build,
            write_back,
            rollback,
            undo,
            stack_after,
        }))
    }
}
