//! Pure F3 debug helpers: texture-filtering fact formatting, CPU-name cache,
//! hitbox shapes/views, debug NBT query tracking, and chunk-generation density cache.
use horizon_client::{debug_layout::Fact, gizmos::Gizmos};
use horizon_core::geometry::Vec3;

pub fn filtering_fact(settings: &horizon_client::settings::Settings, anisotropic: bool) -> Fact {
    let mode = settings.file.int("textureFiltering").clamp(0, 2);
    let caption =
        Fact::default().value(horizon_client::lang::get(settings.texture_filtering_key()));
    if mode != 2 {
        return caption;
    }
    let samples = if anisotropic {
        horizon_client::gfx::sampler_anisotropy(settings.file.int("maxAnisotropyBit"))
    } else {
        1
    };
    caption.text(" ").value(samples).text("x")
}

/// The overlay's CPU name. Reading it can start a process (`reg`, `sysctl`), which the render
/// thread shouldn't wait for, so [`warm_debug_cpu`] reads it ahead.
static DEBUG_CPU: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Cached CPU name for the F3 overlay.
pub fn debug_cpu() -> &'static str {
    DEBUG_CPU.get_or_init(horizon_client::crash::cpu)
}

/// Reads the overlay's CPU name in the background when the window opens, for F3's first frame.
pub fn warm_debug_cpu() {
    // A thread that can't start only leaves the read to that first frame.
    let _ = std::thread::Builder::new()
        .name("debug-cpu-name".into())
        .spawn(|| {
            DEBUG_CPU.get_or_init(horizon_client::crash::cpu);
        });
}

pub fn draw_dragon_part(gizmos: &mut Gizmos, [min, max]: [[f64; 3]; 2]) {
    gizmos.cuboid(
        min,
        max,
        horizon_client::gizmos::DRAGON_PART,
        gizmos.hitboxes.line_width(),
    );
}

/// Geometry shared by the original debug draw and the native frame projection.
pub struct HitboxShape {
    pub bounds: [[f64; 3]; 2],
    pub position: [f64; 3],
    pub eye: f32,
    pub living: bool,
    pub view: (f32, f32),
    pub mob_motion: Option<[f64; 3]>,
    pub vehicle_slab: Option<([f64; 3], f32, f32)>,
    pub vehicle_attachment: Option<(u32, f64)>,
}

impl HitboxShape {
    pub fn sized(
        position: [f64; 3],
        size: (f32, f32),
        eye: f32,
        living: bool,
        view: (f32, f32),
    ) -> Self {
        let [x, y, z] = position;
        let half = f64::from(size.0) / 2.0;
        Self {
            bounds: [
                [x - half, y, z - half],
                [x + half, y + f64::from(size.1), z + half],
            ],
            position,
            eye,
            living,
            view,
            mob_motion: None,
            vehicle_slab: None,
            vehicle_attachment: None,
        }
    }
}

/// Vanilla's `MC_DEBUG_SHOW_LOCAL_SERVER_ENTITY_HIT_BOXES` (default off):
/// Horizon's debug-flag channel is the `HORIZON_…` environment flag the
/// sibling debug toggles read, presence meaning on. The other half of
/// vanilla's gate, `MC_DEBUG_ENABLED`, is the hitboxes debug entry this
/// is built under — the same entry every other debug draw here checks.
pub fn show_local_server_entity_hitboxes() -> bool {
    std::env::var_os("HORIZON_DEBUG_SHOW_LOCAL_SERVER_ENTITY_HIT_BOXES").is_some()
}

/// The `EntityHitboxDebugRenderer.showHitboxes` views for one mob: its
/// client entity always, and — where this window runs its own server
/// and the show-local-server flag is on — the local-server entity too,
/// green (`-16711936`) and with the yellow delta-movement arrow. Both
/// carry the rider slab when the mob is seated. Debug-only: built only
/// under the hitboxes entry above.
pub fn mob_hitbox_views(
    min: [f64; 3],
    max: [f64; 3],
    position: [f64; 3],
    eye_height: f32,
    view: (f32, f32),
    delta_movement: [f64; 3],
    vehicle_slab: Option<([f64; 3], f32, f32)>,
    singleplayer_server: bool,
    show_local_server: bool,
) -> impl Iterator<Item = horizon_client::gizmos::HitboxView<'static>> {
    use horizon_client::gizmos::HitboxView;
    let client = HitboxView {
        min,
        max,
        position,
        eye_height,
        living: true,
        view,
        server_entity: false,
        delta_movement,
        vehicle_slab,
        dragon_parts: &[],
    };
    std::iter::once(client).chain((singleplayer_server && show_local_server).then_some(
        HitboxView {
            server_entity: true,
            ..client
        },
    ))
}

/// The (x, y) rotations whose view vector is the step of a direction.
pub fn step_view(step: [i32; 3]) -> (f32, f32) {
    let [x, y, z] = step.map(f64::from);
    (
        (-y).asin().to_degrees() as f32,
        (-x.atan2(z)).to_degrees() as f32,
    )
}

/// `DebugQueryHandler`: the last debug NBT query (F3+I) sent to the server
/// and what its answer completes. Only the newest query is answered.
#[derive(Debug)]
pub struct DebugQuery {
    transaction: i32,
    pending: Option<QueryReply>,
}
impl Default for DebugQuery {
    fn default() -> Self {
        Self {
            transaction: -1,
            pending: None,
        }
    }
}
/// What a debug query's answer is copied into: the block command
/// (`copyCreateBlockCommand`) or the entity's (`copyCreateEntityCommand`).
#[derive(Clone, Debug, PartialEq)]
pub enum QueryReply {
    Block {
        pos: [i32; 3],
        state: String,
    },
    Entity {
        id: u32,
        kind: String,
        position: Vec3,
    },
}
impl DebugQuery {
    /// `DebugQueryHandler.startTransaction`: the next transaction id, which
    /// replaces any query still waiting.
    pub fn start(&mut self, reply: QueryReply) -> i32 {
        self.pending = Some(reply);
        self.transaction = self.transaction.wrapping_add(1);
        self.transaction
    }
    /// `DebugQueryHandler.handleResponse`: what the answer to `transaction`
    /// completes, once, when it answers the newest query.
    pub fn answer(&mut self, transaction: i32) -> Option<QueryReply> {
        if transaction == self.transaction {
            self.pending.take()
        } else {
            None
        }
    }
}

/// The chunk generation facts, by name.
type DebugFacts = Vec<(String, String)>;

/// `DebugEntryChunkGeneration`'s `lastPos` and `result`: F3's density and biome builder
/// lines are sampled again only when the feet block or the dimension changes. Vanilla adds the group only inside its
/// server-level branch, so with no generator (a remote server, a LAN world joined, the server
/// thread not there yet) nothing is drawn and nothing of the last world is kept.
#[derive(Default)]
pub struct DensityCache(Option<(&'static str, [i32; 3], DebugFacts)>);
impl DensityCache {
    /// The generator's lines to draw; `None` (and `sample` is `None`) without a generator.
    pub fn facts(
        &mut self,
        dim: &'static str,
        feet: [i32; 3],
        sample: Option<impl FnOnce() -> DebugFacts>,
    ) -> Option<&[(String, String)]> {
        let Some(sample) = sample else {
            self.0 = None;
            return None;
        };
        if !self
            .0
            .as_ref()
            .is_some_and(|(d, f, _)| *d == dim && *f == feet)
        {
            self.0 = Some((dim, feet, sample()));
        }
        self.0.as_ref().map(|(_, _, facts)| facts.as_slice())
    }
    /// Another world: its generator, not the last one's line.
    pub fn clear(&mut self) {
        self.0 = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filtering_shows_the_localized_mode_and_supported_multiplier() {
        use horizon_client::{lang, options_file::V, settings::Settings};

        let language = lang::Language::of(
            "de_de",
            [
                ("options.textureFiltering.none".into(), "Keine".into()),
                ("options.textureFiltering.rgss".into(), "RGSS".into()),
                (
                    "options.textureFiltering.anisotropic".into(),
                    "Anisotrop".into(),
                ),
            ],
        );
        lang::scoped(language, || {
            let mut settings = Settings::default();
            for (mode, bit, supported, expected) in [
                (1, 3, true, "RGSS"),
                (2, 2, true, "Anisotrop 4x"),
                (2, 3, true, "Anisotrop 8x"),
                (2, 3, false, "Anisotrop 1x"),
                (0, 3, true, "Keine"),
            ] {
                settings.file.set("textureFiltering", V::Int(mode));
                settings.file.set("maxAnisotropyBit", V::Int(bit));
                assert_eq!(
                    filtering_fact(&settings, supported).result().plain(),
                    expected
                );
            }
        });
    }

    fn block(x: i32) -> QueryReply {
        QueryReply::Block {
            pos: [x, 64, 0],
            state: "minecraft:chest[facing=north,type=single,waterlogged=false]".into(),
        }
    }

    /// `showHitboxes`: a mob is drawn twice — the white client box and
    /// the green (`-16711936`) local-server box with its yellow
    /// delta-movement arrow; both carry the rider slab — only where
    /// this window runs its own server *and* the show-local-server flag
    /// is on. With either off (a remote server, or the flag's default)
    /// there is no local-server pass and no delta arrow.
    #[test]
    fn a_local_server_mob_gets_a_green_hitbox_with_its_delta_arrow() {
        use horizon_client::gizmos::{WHITE, YELLOW};
        let slab = Some(([0.5, 64.7, 0.5], 1.4, 0.6));
        let views = |singleplayer_server: bool, show_local_server: bool| {
            mob_hitbox_views(
                [0.2, 64.0, 0.2],
                [0.8, 65.8, 0.8],
                [0.5, 64.0, 0.5],
                1.62,
                (0.0, 0.0),
                [0.0, 0.0, 0.25],
                slab,
                singleplayer_server,
                show_local_server,
            )
        };
        let draw = |singleplayer_server: bool, show_local_server: bool| {
            let mut g = Gizmos::default();
            for v in views(singleplayer_server, show_local_server) {
                g.show_hitboxes(&v);
            }
            g
        };
        // Client pass: box, slab, eye slab, view arrow (12+12+12+5).
        // Server pass: the same plus the delta arrow (41+5).
        let g = draw(true, true);
        assert_eq!(g.lines.len(), 41 + 46);
        assert_eq!(g.lines[0].color, WHITE);
        assert_eq!(g.lines[41].color, 0xFF00_FF00, "-16711936 server box");
        let delta = g.lines[41 + 41];
        assert_eq!(delta.color, YELLOW, "-256 delta arrow");
        assert_eq!(delta.start, [0.5, 64.0, 0.5]);
        assert_eq!(delta.end, [0.5, 64.0, 0.75]);
        // The rider slab is drawn in both passes.
        assert_eq!(
            g.lines.iter().filter(|l| l.color == YELLOW).count(),
            12 + 12 + 5
        );
        // Flag off (its default), or no local server: client view only.
        for both in [(true, false), (false, true), (false, false)] {
            let g = draw(both.0, both.1);
            assert_eq!(g.lines.len(), 41, "{both:?}");
        }
        let g = draw(true, false);
        assert_eq!(
            g.lines.iter().filter(|l| l.color == YELLOW).count(),
            12,
            "only the rider slab, no delta arrow"
        );
    }

    #[test]
    fn a_debug_query_is_answered_once_and_only_the_newest() {
        let mut q = DebugQuery::default();
        // The first transaction is 0 (the handler starts at -1).
        assert_eq!(q.start(block(1)), 0);
        assert_eq!(q.answer(0), Some(block(1)));
        assert_eq!(q.answer(0), None);
        // A second press before the first answer: the older answer is ignored
        // and the newer one copies the newer target.
        assert_eq!(q.start(block(2)), 1);
        assert_eq!(q.start(block(3)), 2);
        assert_eq!(q.answer(1), None);
        assert_eq!(q.answer(2), Some(block(3)));
    }

    #[test]
    fn the_density_line_is_sampled_when_the_block_or_the_dimension_changes() {
        let mut cache = DensityCache::default();
        let samples = std::cell::Cell::new(0);
        let at = |cache: &mut DensityCache, dim, feet, present: bool| {
            let sample = || {
                samples.set(samples.get() + 1);
                vec![("Final Density".to_owned(), samples.get().to_string())]
            };
            cache
                .facts(dim, feet, present.then_some(sample))
                .and_then(|facts| facts.first().map(|f| f.1.clone()))
        };
        // Standing still draws the first sample again and again.
        assert_eq!(at(&mut cache, "o", [0, 70, 0], true).as_deref(), Some("1"));
        assert_eq!(at(&mut cache, "o", [0, 70, 0], true).as_deref(), Some("1"));
        // A new block, then a new dimension at the same block, sample again.
        assert_eq!(at(&mut cache, "o", [1, 70, 0], true).as_deref(), Some("2"));
        assert_eq!(at(&mut cache, "n", [1, 70, 0], true).as_deref(), Some("3"));
        // No generator: nothing is drawn, nothing is kept, even on the same block.
        assert_eq!(at(&mut cache, "n", [1, 70, 0], false), None);
        assert_eq!(at(&mut cache, "n", [1, 70, 0], true).as_deref(), Some("4"));
        // Another world clears it too.
        cache.clear();
        assert_eq!(at(&mut cache, "n", [1, 70, 0], true).as_deref(), Some("5"));
    }
}
