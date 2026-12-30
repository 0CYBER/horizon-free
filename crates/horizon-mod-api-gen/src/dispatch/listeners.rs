use super::*;

impl HookPlan<'_> {
    // One callee's call: a mod's, or a scoped hook's part's.
    fn call(&self, source: &EventSource<'_>, callee: &str, exit: &str) -> String {
        let hook = self.hook;
        let name = hook.name.as_str();
        let contract = hook.contract;
        let out = hook.out.as_deref();
        let answered = hook.answered_by_mod;
        let event = &self.names.event;
        let replacement = &self.names.replacement;
        let invoke = &source.invoke;
        let stack_after = &source.stack_after;
        // Early exits must validate while the listener still owns the scope.
        let exit = format!("{stack_after} {exit}");
        let invocation = match contract {
            _ if name == "block_entity_tick" => format!(
                "*{event}.reply = BlockEntityTickReply::Changed; {event}.entity.__begin_tick_listener(); {callee}.{name}({invoke}); let listener_reply = *{event}.reply; {event}.entity.__finish_tick_listener(listener_reply); tick_changed |= listener_reply == BlockEntityTickReply::Changed;"
            ),
            Contract::Cancel => format!(
                "if matches!({callee}.{name}({invoke}), Flow::Cancel) {{ *{o} = true; {exit}; }}",
                o = out.unwrap()
            ),
            Contract::Replace if answered => format!(
                "if let Some({replacement}) = {callee}.{name}({invoke}) {{ *{o} = Some(Answered {{ answer: {replacement}, mod_id }}); {exit}; }}",
                o = out.unwrap()
            ),
            Contract::Replace => format!(
                "if let Some({replacement}) = {callee}.{name}({invoke}) {{ *{o} = Some({replacement}); {exit}; }}",
                o = out.unwrap()
            ),
            // Each stepper gets an independent candidate, including the read-only
            // contact fields. Never expose a previous part's damage to a later one.
            Contract::Collect if name == "step_on" => format!(
                r#"
                    let mut velocity = *{event}.velocity;
                    let mut stuck = *{event}.stuck;
                    let mut candidate = StepOnEvent {{
                        velocity: &mut velocity, stuck: &mut stuck, damage: 0.0, ..{event}
                    }};
                    let answer = super::content::crash::catch_in_recovery_scope(|| {{
                        super::contain_listener_refusal(|| {{
                            {callee}.step_on(&mut candidate);
                            true
                        }})
                    }});
                    let total = {event}.damage + candidate.damage;
                    if matches!(answer, Ok(true)) && candidate.damage >= 0.0 && total.is_finite()
                        && candidate.velocity.iter().all(|v| v.is_finite())
                        && candidate.stuck.iter().all(|v| v.is_finite() && *v >= 0.0)
                    {{
                        *{event}.velocity = *candidate.velocity;
                        *{event}.stuck = *candidate.stuck;
                        {event}.damage = total;
                    }} else {{
                        log::warn!("refused step_on outputs from {{}}", super::content::crash::current_native_mod().unwrap_or("unknown"));
                    }}
                    "#
            ),
            Contract::Collect if answered => format!(
                "{callee}.{name}({invoke}); {o}.extend({event}.{o}.drain(..).map(|answer| Answered {{ answer, mod_id }}));",
                o = out.unwrap()
            ),
            Contract::Collect if hook.collect_validator.is_some() => {
                let validator = hook.collect_validator.as_ref().unwrap();
                let output = out.unwrap();
                format!(
                    "let previous = {event}.{output}.clone(); {callee}.{name}({invoke}); {validator}(mod_id, &previous, {event}.{output});"
                )
            }
            _ => format!("{callee}.{name}({invoke});"),
        };
        format!("{invocation} {stack_after}")
    }

    fn isolation(&self, rollback: &[(String, bool)]) -> (String, String) {
        let event = &self.names.event;
        // The arismoko/horizon#2414 ruling an isolated cancel hook carries: a listener that unwinds keeps the
        // **requested** outputs — not one an earlier listener had proposed — is skipped by this
        // hook for the session, and no later listener runs on this invocation.
        let snapshot = rollback
            .iter()
            .map(|(name, by_reference)| {
                format!(
                    "let __requested_{name} = {}{event}.{name}; ",
                    if *by_reference { "*" } else { "" }
                )
            })
            .chain(std::iter::once(format!(
                "let __requested_cancelled = {event}.cancelled; "
            )))
            .collect::<String>();
        let restore = rollback
            .iter()
            .map(|(name, by_reference)| {
                format!(
                    "{}{event}.{name} = __requested_{name}; ",
                    if *by_reference { "*" } else { "" }
                )
            })
            .chain(std::iter::once(format!(
                "{event}.cancelled = __requested_cancelled; "
            )))
            .collect::<String>();
        (snapshot, restore)
    }

    fn cancel_step(&self, source: &EventSource<'_>) -> String {
        let mod_item = &self.names.mod_item;
        let name = &self.hook.name;
        let event = &self.names.event;
        let invoke = &source.invoke;
        let stack_after = &source.stack_after;
        // A listener's stack-list commit follows the cancel statement, separated by `;` so the
        // generated `if` is never read as the start of an `else if`.
        let cancel = format!(
            "if matches!({mod_item}.{name}({invoke}), Flow::Cancel) {{ {event}.cancelled = true; }}"
        );
        // A pre-connect listener may have rebound the address or name on its event.
        let cancel = if name == "client_connect_pre" {
            format!("{event}.address = address; {event}.name = name; {cancel}")
        } else if self.sticky_cancel() {
            // The raw player-command hook can already have executed the command.
            format!(
                "let __was_cancelled = {event}.cancelled; {cancel} {event}.cancelled |= __was_cancelled;"
            )
        } else {
            cancel
        };
        if stack_after.is_empty() {
            cancel
        } else {
            format!("{cancel}; {stack_after}")
        }
    }

    fn listener_calls(&self, source: &EventSource<'_>) -> (String, String) {
        let hook = self.hook;
        let name = hook.name.as_str();
        let hook_id = self.hook_id();
        let answered = hook.answered_by_mod;
        let out = hook.out.as_deref();
        let mod_cancel = self.mod_cancel();
        let cancel_out = self.cancel_out();
        let invoke = &source.invoke;
        let event_type = &self.event_type;
        let Bindings {
            event,
            mod_item,
            part_list,
            part_item,
            part_table,
            receives,
            mod_entry,
            entered,
            ..
        } = &self.names;
        match &self.scoped {
            None if matches!(name, "blocks" | "items") => (
                String::new(),
                format!(
                    "for (mod_id, {mod_item}) in super::entered_with_id(HookId::{hook_id}, \"{name}\") {{ let mut local = Vec::new(); {{ let mut {event} = {event_type} {{ {name}: &mut local }}; {mod_item}.{name}(context, &mut {event}); }} for declaration in &mut local {{ if let Err(reason) = super::parts::own_declaration(mod_id, declaration) {{ context.refuse_declaration(reason); }} }} {event}.{name}.extend(local); }}"
                ),
            ),
            // The one mod the hook names (its `owner` argument) is the only one told.
            None if hook.contract == Contract::Listen && hook.owner.is_some() => (
                String::new(),
                format!(
                    "{{ let mut {entered} = super::runtime::ListenerScope::new(); for (_, owner) in super::listening(HookId::{hook_id}) {{ if owner.id != {event}.{field} {{ continue; }} let {mod_item} = {entered}.enter(owner, \"{name}\"); {} }} }}",
                    self.call(source, mod_item, "break"),
                    field = hook.owner.as_deref().unwrap(),
                ),
            ),
            None if name == "apply_effect_tick" => (
                String::new(),
                format!(
                    "{{ let __owner = super::effect_owner({event}.effect); let mut {entered} = super::runtime::ListenerScope::new(); for (_, owner) in super::listening(HookId::{hook_id}) {{ if let Some(expected) = __owner && owner.id != expected {{ continue; }} let {mod_item} = {entered}.enter(owner, \"{name}\"); {} }} }}",
                    self.call(source, mod_item, "break"),
                ),
            ),
            // A vanilla root a mod took over (`replace_vanilla_commands`) runs only in that mod:
            // the game names it around the dispatch, and every other listener is skipped.
            None if mod_cancel && name == "run_mod_command" => (
                String::new(),
                format!(
                    "{{ let __owner = super::command_owner(); let mut {entered} = super::runtime::ListenerScope::new(); for ({receives}, {mod_entry}) in super::listening(HookId::{hook_id}) {{ if __owner.is_some_and(|expected| {mod_entry}.id != expected) || ({event}.cancelled && !{receives}) {{ continue; }} let {mod_item} = {entered}.enter({mod_entry}, \"{name}\"); {cancel_step} }} }} *{o} = {event}.cancelled;",
                    cancel_step = self.cancel_step(source),
                    o = cancel_out.unwrap()
                ),
            ),
            None if mod_cancel && hook.isolate => {
                let (isolate_snapshot, isolate_restore) = self.isolation(&source.rollback);
                (
                    String::new(),
                    format!(
                        "{{ {isolate_snapshot} let mut {entered} = super::runtime::ListenerScope::new(); for ({receives}, {mod_entry}) in super::listening(HookId::{hook_id}) {{ if super::runtime::poisoned(HookId::{hook_id}, {mod_entry}.id) || ({event}.cancelled && !{receives}) {{ continue; }} let {mod_item} = {entered}.enter({mod_entry}, \"{name}\"); match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {mod_item}.{name}({invoke}))) {{ Ok(Flow::Cancel) => {{ {event}.cancelled = true; }} Ok(_) => {{}} Err(_unwound) => {{ {isolate_restore} super::runtime::poison(HookId::{hook_id}, {mod_entry}.id); *{o} = {event}.cancelled; return; }} }} }} }} *{o} = {event}.cancelled;",
                        o = out.unwrap()
                    ),
                )
            }
            None if mod_cancel && name == "serverbound_packet_body" => (
                String::new(),
                format!(
                    "{{ let mut {entered} = super::runtime::ListenerScope::new(); for ({receives}, {mod_entry}) in super::listening(HookId::{hook_id}) {{ if ({event}.cancelled && !{receives}) || !super::packet_filter_matches({mod_entry}, packet) {{ continue; }} let {mod_item} = {entered}.enter({mod_entry}, \"{name}\"); {cancel_step} }} }} *{o} = {event}.cancelled;",
                    cancel_step = self.cancel_step(source),
                    o = cancel_out.unwrap()
                ),
            ),
            None if mod_cancel => (
                String::new(),
                format!(
                    "{{ let mut {entered} = super::runtime::ListenerScope::new(); for ({receives}, {mod_entry}) in super::listening(HookId::{hook_id}) {{ if {event}.cancelled && !{receives} {{ continue; }} let {mod_item} = {entered}.enter({mod_entry}, \"{name}\"); {cancel_step} }} }} *{o} = {event}.cancelled;",
                    cancel_step = self.cancel_step(source),
                    o = cancel_out.unwrap()
                ),
            ),
            None => {
                // A trait mod's call is marked with the mod for a panic to name.
                let each = match &hook.owner {
                    // An answered replace hook asks only the mod the `owner` argument names: the other
                    // mods are not called, so they never see the event's arguments.
                    Some(owner) if answered => {
                        format!(
                            "super::entered_owned_with_id(HookId::{hook_id}, \"{name}\", {owner})"
                        )
                    }
                    _ if answered || hook.collect_validator.is_some() => {
                        format!("super::entered_with_id(HookId::{hook_id}, \"{name}\")")
                    }
                    _ if name == "client_packet_body" => {
                        "super::entered_client_packet_body(packet)".into()
                    }
                    _ => format!("super::entered(HookId::{hook_id}, \"{name}\")"),
                };
                let binding = if answered || hook.collect_validator.is_some() {
                    format!("(mod_id, {mod_item})")
                } else {
                    mod_item.clone()
                };
                (
                    String::new(),
                    format!(
                        "for {binding} in {each} {{ if super::contain_listener_refusal(|| {{ {} false }}) {{ break; }} }}",
                        self.call(source, mod_item, "return true")
                    ),
                )
            }
            Some((_, lookup)) => (
                // The parts are looked up first: the key may be moved into the event. A worldgen
                // Part method runs on the worker threads too: it reads the server's published table.
                format!(
                    "\nif !super::has_part_hook(HookId::{hook_id}) {{ return; }} let {part_table} = {}; let {part_list} = {part_table}.for_hook(HookId::{hook_id}).map_or(&[][..], |table| table.{lookup}); if {part_list}.is_empty() {{ return; }}",
                    if hook.context == Some(PhaseContext::Worldgen) {
                        "super::worldgen_parts()".to_owned()
                    } else {
                        format!("super::parts(HookId::{hook_id}, \"{name}\")")
                    }
                ),
                if hook.undo_declined {
                    // Each Part gets a transaction and an event of its own.
                    let build = &source.build;
                    let undo_restore = &source.undo.restore;
                    let (host, _) = self.host.as_ref().expect("a server hook has a host");
                    format!(
                        "for {part_item} in super::entered_parts({part_list}, \"{name}\") {{ if super::taken_alone(&mut *{host}, |{host}| {{ {build} {part_item}.{name}({invoke}) }}) {{ *{o} = true; break; }} {undo_restore} }}",
                        o = out.unwrap()
                    )
                } else {
                    format!(
                        "for {part_item} in super::entered_parts({part_list}, \"{name}\") {{ {} }}",
                        self.call(source, part_item, "break"),
                    )
                },
            ),
        }
    }

    pub(super) fn emit_dispatch(&self, source: &EventSource<'_>, dispatch: &mut String) {
        let hook = self.hook;
        let name = hook.name.as_str();
        let hook_id = self.hook_id();
        let contract = hook.contract;
        let out = hook.out.as_deref();
        let mod_cancel = self.mod_cancel();
        let cancel_out = self.cancel_out();
        let dispatch_params = &source.dispatch_params;
        let build = if hook.undo_declined {
            &source.undo.keep
        } else {
            &source.build
        };
        let write_back = &source.write_back;
        let (lookup, calls) = self.listener_calls(source);
        let body = match contract {
            _ if mod_cancel => format!(
                "if *{o} && !super::receives_cancelled(HookId::{hook_id}) {{ return; }} {build} {calls} {write_back}",
                o = cancel_out.unwrap()
            ),
            Contract::Cancel => format!(
                "if *{o} {{ return; }} {lookup} {build} {calls} {write_back}",
                o = out.unwrap()
            ),
            Contract::Replace => format!(
                "if {o}.is_some() {{ return; }} {lookup} {build} {calls} {write_back}",
                o = out.unwrap()
            ),
            _ => format!("{lookup} {build} {calls} {write_back}"),
        };
        let early_return = if self.scoped.is_some() {
            String::new()
        } else {
            format!("if !super::listened(HookId::{hook_id}) {{ return; }}")
        };
        let unpack = if let Some(carrier) = &self.inputs.carrier {
            let names: Vec<_> = self
                .inputs
                .carried
                .iter()
                .map(|(arg, _)| arg.as_str())
                .collect();
            format!("let calls::{carrier} {{ {} }} = call;\n", names.join(", "))
        } else {
            String::new()
        };
        dispatch.push_str(&format!(
            "#[doc(hidden)] pub fn dispatch_{name}({dispatch_params}) {{ {unpack}{early_return}\n{body} }}\n"
        ));
        if let Some(part_key) = &self.names.item_key {
            let part_table = &self.names.part_table;
            let part_list = &self.names.part_list;
            let part_item = &self.names.part_item;
            let o = out.unwrap();
            let part_params = if dispatch_params.is_empty() {
                format!("{part_key}: &str")
            } else {
                format!("{part_key}: &str, {dispatch_params}")
            };
            let part_lookup = format!(
                "if *{o} || !super::has_part_hook(HookId::{hook_id}) {{ return; }} let {part_table} = super::parts(HookId::{hook_id}, \"{name}\"); let {part_list} = {part_table}.for_hook(HookId::{hook_id}).map_or(&[][..], |table| table.item(|| Some({part_key}))); if {part_list}.is_empty() {{ return; }}"
            );
            let part_calls = format!(
                "for {part_item} in super::entered_parts({part_list}, \"{name}\") {{ {} }}",
                self.call(source, part_item, "break"),
            );
            dispatch.push_str(&format!(
                "#[doc(hidden)] pub fn dispatch_{name}_part({part_params}) {{ {unpack}{part_lookup} {build} {part_calls} {write_back} }}\n"
            ));
        }
    }
}
