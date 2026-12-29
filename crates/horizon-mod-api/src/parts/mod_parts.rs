//! Registration of a library's own Part kinds, shared by native and wasm mods.
use super::*;

/// Return the full id and whether to defer its tag expansion until world load.
pub(crate) fn validate_mod_part_target(
    scope: PartScope,
    target: PartTarget,
) -> Result<(String, bool), String> {
    let (id, tag) = match target {
        PartTarget::Id(id) => (id, false),
        PartTarget::Tag(tag) if matches!(scope, PartScope::Block | PartScope::Item) => (tag, true),
        PartTarget::Tag(tag) => return Err(format!("#{tag}, but {scope:?} has no Part tags")),
        _ => return Err("an unknown target".to_owned()),
    };
    if Identifier::parse_namespaced(&id).is_none() {
        return Err(format!("invalid id {id:?}"));
    }
    Ok((id, tag))
}

impl ModPartsRegistrar for PartRegistrar {
    fn declare_mod_part(&mut self, name: &'static str, scope: PartScope, identity: u64) {
        if Identifier::parse_namespaced(name).is_none() {
            self.refused.push(format!(
                "mod {} declares a Part kind without a valid namespaced id {name:?}",
                self.mod_id
            ));
            return;
        }
        if let Err(reason) = self.owned_declaration_id(name) {
            self.refused.push(reason);
            return;
        }
        if let Some(previous) = self.parts.mod_part_kinds.get(name) {
            self.refused.push(format!(
                "Part kind {name} is declared twice, by {} and {}",
                previous.mod_id, self.mod_id
            ));
            return;
        }
        self.parts.mod_part_kinds.insert(
            name,
            ModPartBindings {
                mod_id: self.mod_id,
                mod_index: self.mod_index,
                scope,
                identity,
                keys: HashMap::new(),
                tags: Vec::new(),
                bound: HashMap::new(),
            },
        );
    }

    fn attach_mod_part(
        &mut self,
        name: &'static str,
        scope: PartScope,
        identity: u64,
        target: PartTarget,
        implementation: &'static str,
        part: Arc<dyn ExtensionHandler>,
    ) {
        let Some(kind) = self.parts.mod_part_kinds.get_mut(name) else {
            self.refused.push(format!(
                "{} attaches {implementation} to undeclared Part kind {name}",
                self.mod_id
            ));
            return;
        };
        if scope != kind.scope || identity != kind.identity {
            self.refused.push(format!(
                "{} attaches {implementation} to Part kind {name} with a different {} from {}",
                self.mod_id,
                if scope != kind.scope {
                    "registry"
                } else {
                    "trait layout"
                },
                kind.mod_id
            ));
            return;
        }
        let (id, tag) = match validate_mod_part_target(scope, target) {
            Ok(valid) => valid,
            Err(reason) => {
                self.refused.push(format!(
                    "{} attaches {implementation} under {name} to {reason}",
                    self.mod_id
                ));
                return;
            }
        };
        self.registered += 1;
        let part = Attached {
            mod_id: self.mod_id,
            mod_index: self.mod_index,
            order: self.registered,
            type_name: implementation,
            part,
        };
        if tag {
            kind.tags.push((id.into(), part));
        } else {
            insert_part(&mut kind.keys, &id, part, &mut self.refused);
        }
    }
}

#[cfg(test)]
#[path = "mod_parts/tests.rs"]
mod tests;
