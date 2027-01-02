use mod_api::content::crash::{ModCall, enter_native_mod};
use mod_api::{
    BlockEntityDrawContext, EntityRenderState, EntityRenderer, EntityRendererRegistry,
    EntityRenderers,
};
use std::sync::{Arc, Mutex};

struct Probe;
impl EntityRenderer for Probe {
    fn submit(
        &self,
        _: &EntityRenderState,
        _: &mut dyn BlockEntityDrawContext,
    ) -> Result<(), String> {
        Ok(())
    }
}

struct Warnings(Mutex<Vec<String>>);
impl log::Log for Warnings {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() == log::Level::Warn
    }
    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            self.0.lock().unwrap().push(record.args().to_string());
        }
    }
    fn flush(&self) {}
}

#[test]
fn registering_renderers_reports_only_known_cross_mod_replacements() {
    static WARNINGS: Warnings = Warnings(Mutex::new(Vec::new()));
    log::set_logger(&WARNINGS).unwrap();
    log::set_max_level(log::LevelFilter::Warn);

    let mut registry = EntityRendererRegistry::default();
    let mut register = |owner: Option<&'static str>, kind: &str| {
        let _scope = owner.map(|id| {
            enter_native_mod(ModCall {
                id,
                hook: "register_entity_renderers",
                part: None,
            })
        });
        let renderer: Arc<dyn EntityRenderer> = Arc::new(Probe);
        registry.register(kind.into(), renderer.clone());
        renderer
    };
    register(Some("first"), "test:bolt");
    register(Some("first"), "test:bolt");
    register(Some("second"), "test:bolt");
    let winner = register(Some("second"), "test:bolt");
    register(Some("first"), "test:dart");
    register(None, "test:dart");
    register(Some("second"), "test:dart");

    let renderers = registry.into_renderers();
    assert!(Arc::ptr_eq(&renderers["test:bolt"], &winner));
    assert_eq!(
        WARNINGS.0.lock().unwrap().as_slice(),
        [
            "Horizon: entity renderer for test:bolt registered by first is replaced by second's registration"
        ]
    );
}
