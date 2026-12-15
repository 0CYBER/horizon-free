pub use world::holder_set_type::{
    HOLDER_SET_TYPES_REGISTRY, HolderSetError, HolderSetKind, HolderSetLookup,
};
mod __private {
    pub use crate::world::holder_set_type::{
        ErasedHolderSetKind, HolderSetTypeInfo, holder_set_type_declarations,
    };
}
