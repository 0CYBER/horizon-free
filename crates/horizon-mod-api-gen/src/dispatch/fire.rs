use super::*;

impl NativeTarget {
    // Reuse the exact host and drawing conversions for generated game-side calls.
    pub(super) fn emit_fire(
        self,
        plan: &HookPlan<'_>,
        surface_calls: &std::collections::HashMap<&str, String>,
        sources: &mut HookSources,
    ) -> Result<(), String> {
        let Self {
            method,
            native,
            call,
            fill,
            ..
        } = self;
        let sig = &method.sig;
        let hook = plan.hook;
        let name = hook.name.as_str();
        let target = hook.target.as_str();
        let hook_id = plan.hook_id();
        let host = &plan.host;
        let receiver_mut = plan.inputs.receiver_mut;
        let args = &plan.args;
        let output = &plan.output;
        let carried = &plan.inputs.carried;
        // A scoped read hook can run against either the game or a borrowed
        // tick view. Its native receiver carries the selected host.
        let scoped_read_host = target.contains("::NativeHookHost<");
        if scoped_read_host && (hook.host != Some(HostAccess::Read) || receiver_mut != Some(false))
        {
            return Err(format!(
                "{name}: NativeHookHost requires a read-only host and receiver"
            ));
        }
        let passed_host = host.as_ref().map(|(_, param)| {
            if scoped_read_host {
                "self.host"
            } else if param.call == "&*self" && receiver_mut == Some(false) {
                "self"
            } else {
                param.call
            }
        });
        let mut signature = sig.clone();
        signature.ident = syn::Ident::new(&format!("fire_{name}"), signature.ident.span());
        let target_path: syn::Path = syn::parse_str(target)
            .map_err(|error| format!("invalid target for {name}: {error}"))?;
        let receiver = &target_path.segments[target_path.segments.len() - 2].ident;
        let guarded_carrier = plan.inputs.carrier.as_deref().filter(|_| {
            hook.stack_count.is_some()
                || carried.iter().any(|(_, ty)| {
                    ty.to_token_stream()
                        .to_string()
                        .split(|c: char| !c.is_alphanumeric())
                        .any(|word| matches!(word, "BlockState" | "LandingWrite" | "InsideWrite"))
                })
        });
        if let Some(carrier) = guarded_carrier {
            emit_engine_carrier(
                carrier,
                carried,
                &method.vis,
                &mut signature,
                &mut sources.fire,
            );
        }
        let crossing = if plan.inputs.carrier.is_none() || guarded_carrier.is_some() {
            stack_crossing_routed(
                args,
                output.as_ref(),
                hook.contract == Contract::Collect,
                hook_id,
                plan.scoped.is_some(),
                hook.scope.as_ref().and_then(|scope| match scope.kind {
                    PartKind::Block => Some(scope.key.as_str()),
                    _ => None,
                }),
                surface_calls,
                match hook.stack_count {
                    Some(crate::catalog::StackCount::Trim) => hook.out.as_deref(),
                    None => None,
                },
            )
        } else {
            None
        };
        let body = if let Some(crossing) = crossing {
            if let Some(carrier) = guarded_carrier {
                let names = carried
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                let fields = args
                    .iter()
                    .chain(output.as_ref())
                    .zip(&crossing.arguments)
                    .map(|((name, _), value)| format!("{name}: {value}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let host = host
                    .as_ref()
                    .map(|(_, param)| format!("{}, ", param.call))
                    .unwrap_or_default();
                format!(
                    "let {carrier} {{ {names} }} = call; {} mod_api::{call}({host}mod_api::__private::{carrier} {{ {fields} }}{}); {}",
                    crossing.before,
                    crossing
                        .validators
                        .iter()
                        .map(|value| format!(", {value}"))
                        .collect::<String>(),
                    crossing.after
                )
            } else {
                let passed = passed_host
                    .into_iter()
                    .chain(crossing.arguments.iter().map(|argument| {
                        surface_calls
                            .get(argument.as_str())
                            .map_or(argument.as_str(), String::as_str)
                    }))
                    .chain(crossing.validators.iter().map(String::as_str))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "{} mod_api::{call}({passed}); {}",
                    crossing.before, crossing.after
                )
            }
        } else {
            let passed = if plan.inputs.carrier.is_none() {
                passed_host
                    .into_iter()
                    .chain(args.iter().chain(output.as_ref()).map(|(name, _)| {
                        surface_calls
                            .get(name.as_str())
                            .map_or(name.as_str(), String::as_str)
                    }))
                    .collect::<Vec<_>>()
                    .join(", ")
            } else {
                passed_host.map_or_else(|| "call".to_owned(), |host| format!("{host}, call"))
            };
            format!("mod_api::{call}({passed});")
        };
        sources.fire.push_str(&format!(
            "impl {receiver}<'_> {{ #[inline] pub(super) {signature} {{ {body} }} }}\n",
            signature = signature.to_token_stream()
        ));
        if fill {
            let passed = sig
                .inputs
                .iter()
                .filter_map(|arg| match arg {
                    FnArg::Typed(arg) => Some(arg.pat.to_token_stream().to_string()),
                    FnArg::Receiver(_) => None,
                })
                .collect::<Vec<_>>()
                .join(", ");
            sources.fills.push(Fill {
                native,
                call: format!("self.fire_{name}({passed});"),
            });
        }
        Ok(())
    }
}

/// The game's carrier uses engine types; the crossing constructs its API counterpart.
fn emit_engine_carrier(
    carrier: &str,
    carried: &[(String, Type)],
    visibility: &syn::Visibility,
    signature: &mut syn::Signature,
    fire: &mut String,
) {
    let engine: Vec<_> = carried
        .iter()
        .map(|(name, ty)| {
            let mut ty = ty.clone();
            struct EngineTypes;
            impl syn::visit_mut::VisitMut for EngineTypes {
                fn visit_type_mut(&mut self, ty: &mut Type) {
                    match ty.to_token_stream().to_string().as_str() {
                        "BlockState" => {
                            *ty = syn::parse_quote!(horizon_world::registry::BlockStateId)
                        }
                        "LandingWrite" => {
                            *ty = syn::parse_quote!(horizon_world::level::LandingWrite)
                        }
                        "InsideWrite" => *ty = syn::parse_quote!(horizon_world::level::InsideWrite),
                        _ => syn::visit_mut::visit_type_mut(self, ty),
                    }
                }
            }
            syn::visit_mut::VisitMut::visit_type_mut(&mut EngineTypes, &mut ty);
            (name.clone(), ty)
        })
        .collect();
    let (fields, generics) = carrier_fields(&engine);
    let visibility = visibility.to_token_stream();
    fire.push_str(&format!(
        "{visibility} struct {carrier}{generics} {{ {fields} }}\n"
    ));
    for arg in &mut signature.inputs {
        if let FnArg::Typed(arg) = arg
            && arg.pat.to_token_stream().to_string() == "call"
        {
            *arg.ty = syn::parse_str(&format!(
                "{carrier}{}",
                if generics.is_empty() { "" } else { "<'_>" }
            ))
            .unwrap();
        }
    }
}
