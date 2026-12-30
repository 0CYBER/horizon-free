use super::*;
/// The structure types registered at startup, for the executable to hand to
/// the engine's `StructureRegistry`.
pub(crate) fn installed_structure_type_list()
-> Lookup<[crate::world::structure_type::StructureTypeInfo]> {
    installed_field(&[], |installed| installed.structure_types.as_slice())
}

pub(crate) fn installed_pool_element_types() -> Vec<(String, Arc<dyn crate::PoolElementType>)> {
    installed().map_or_else(Vec::new, |table| table.pool_element_types.clone())
}

pub(crate) fn installed_structure_candidate_list()
-> Lookup<[crate::world::structure_candidate::StructureCandidateInfo]> {
    installed_field(&[], |installed| installed.structure_candidates.as_slice())
}

pub(crate) fn installed_structure_placement_type_list()
-> Lookup<[crate::world::structure_placement_type::StructurePlacementTypeDeclaration]> {
    installed_field(&[], |installed| {
        installed.structure_placement_types.as_slice()
    })
}

impl dyn Registrar + '_ {
    /// Register structure type `name` (`tower` or `mymod:tower`), the way
    /// NeoForge's registries `STRUCTURE_TYPE` and `STRUCTURE_PIECE` register
    /// once at startup: a data pack structure with `"type": "modid:tower"`
    /// then generates by `ty`'s code — its own start and pieces, placed by the
    /// game's own spacing, biome and terrain-adaptation checks. The type's id
    /// is in a namespace owned by the calling mod's manifest (`mymod:tower`); another mod's
    /// namespace, an empty name and an id registered twice refuse the mods at
    /// startup, naming the mod. `ty`'s `load_piece` is its saved pieces'
    /// loader: keep the type for as long as the game runs.
    pub fn register_structure_type<T: crate::StructureType>(&mut self, name: &str, ty: T) {
        self.add_structure_type(name, Arc::new(ty));
    }

    /// Register a template pool `element_type` once at startup. The mod must own
    /// its namespace, and duplicate ids refuse registration.
    pub fn register_pool_element_type<T: crate::PoolElementType>(&mut self, name: &str, ty: T) {
        self.add_pool_element_type(name, Arc::new(ty));
    }

    /// Register a native random-spread candidate selector, named by a level stem's
    /// `generator["horizon:structure_candidates"]` map from structure set id to selector id.
    ///
    /// A bare name uses this mod's namespace. Invalid or unowned ids and duplicate
    /// registrations refuse startup. Registration alone changes no world's placement.
    pub fn register_structure_candidate_selector<T: crate::StructureCandidateSelector>(
        &mut self,
        name: &str,
        selector: T,
    ) {
        self.add_structure_candidate_selector(name, Arc::new(selector));
    }

    /// Register structure placement type `name` (`once` or `mymod:once`) once at startup
    /// (`Registries.STRUCTURE_PLACEMENT`). A structure set whose `placement` has
    /// `"type": "mymod:once"` then starts in the chunks `ty` names; its other keys are decoded
    /// by the game against `config`, less the ones every placement has (`salt`, `frequency`,
    /// `frequency_reduction_method`, `exclusion_zone`, `locate_offset`), which keep working.
    ///
    /// A key the schema doesn't declare, a missing required field or a value out of its bounds
    /// refuses the world's structure sets, as vanilla refuses a placement it can't read. An
    /// unowned namespace, an empty name, an id registered twice, a schema that isn't valid and
    /// one with a field of those shared names refuse the mods at startup, naming the mod.
    pub fn register_structure_placement_type<T: crate::StructurePlacementType>(
        &mut self,
        name: &str,
        config: Vec<crate::DatapackField>,
        ty: T,
    ) {
        self.add_structure_placement_type(name, config, Arc::new(ty));
    }
}

/// Registrar operations for structures.
pub trait StructuresRegistrar {
    /// Register structure type `name` with `ty`; mods reach it through
    /// `register_structure_type`.
    ///
    /// On WebAssembly, worker calls run under the linked group's store lock and call budget.
    fn add_structure_type(&mut self, name: &str, ty: Arc<dyn crate::StructureType>);

    /// Register a pool element codec; mods use `register_pool_element_type`.
    fn add_pool_element_type(&mut self, name: &str, _ty: Arc<dyn crate::PoolElementType>) {
        panic!("this registrar cannot register pool element type {name:?}");
    }

    /// Register a native selector; mods reach it through `register_structure_candidate_selector`.
    ///
    /// Not on wasm: the candidate selector is not bound by the generated worker interface.
    fn add_structure_candidate_selector(
        &mut self,
        name: &str,
        selector: Arc<dyn crate::StructureCandidateSelector>,
    ) {
        let _ = selector;
        panic!("structure candidate selector {name:?}: a wasm mod cannot register a selector");
    }

    /// Register structure placement type `name`, its config schema and its rule; mods reach it
    /// through `register_structure_placement_type`.
    ///
    /// Not on wasm: StructurePlacementType is not bound by the generated worker interface. A
    /// wasm mod's data pack can name a type a native mod registered.
    fn add_structure_placement_type(
        &mut self,
        name: &str,
        config: Vec<crate::DatapackField>,
        ty: Arc<dyn crate::StructurePlacementType>,
    ) {
        let _ = (config, ty);
        panic!(
            "structure placement type {name:?}: a wasm mod cannot register a placement type, only \
             name one a native mod registered in its data pack's structure sets"
        );
    }
}
