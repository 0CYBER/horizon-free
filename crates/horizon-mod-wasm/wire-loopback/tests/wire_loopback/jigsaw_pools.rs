use super::*;
use mod_api::{Compound, PoolElement, PoolElementType, StructureError, Tag};

struct Wrapped;
impl PoolElementType for Wrapped {
    fn decode(&self, data: &Compound) -> Result<PoolElement, StructureError> {
        let Some(Tag::Compound(delegate)) = data.get(&"delegate".into()) else {
            return Err(StructureError("missing delegate".into()));
        };
        Ok(PoolElement::wrap(delegate.clone()))
    }
}

pub(super) struct JigsawPoolsHooks;
impl JigsawPoolsHooks {
    pub(super) fn register(
        &self,
        registrar: &mut dyn mod_api::Registrar,
        cx: &mod_api::RegistrationContext,
    ) {
        registrar.register_pool_element_type("wrapped", Wrapped);
    }
}

#[test]
fn registered_pool_codec_keeps_nested_elements_and_refuses_bad_data() {
    let _phase = enter_world();
    install_counter();
    let (_, codec) = mod_api::__private::pool_element_type_declarations()
        .into_iter()
        .find(|(id, _)| id == "wire_test:wrapped")
        .unwrap();
    let feature = PoolElement::feature("wire_test:flowers", true);
    let data = Compound::from([("delegate".into(), Tag::Compound(feature.data))]);
    let element = codec.decode(&data).unwrap();
    assert_eq!(
        element.data.get(&"feature".into()),
        Some(&Tag::String("wire_test:flowers".into()))
    );
    assert_eq!(
        element.data.get(&"projection".into()),
        Some(&Tag::String("terrain_matching".into()))
    );
    assert_eq!(
        codec.decode(&Compound::new()).unwrap_err().0,
        "missing delegate"
    );
}
