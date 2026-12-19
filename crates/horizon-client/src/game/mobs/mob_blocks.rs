//! Blocks mobs carry: block items in a hand (`ItemInHandLayer`) and the
//! block state an enderman holds (`CarriedBlockLayer`). Also the block
//! models mobs wear (`SnowGolemHeadLayer`, `MushroomCowMushroomLayer`).
use super::Game;
use horizon_client::{
    items::ItemStack,
    mesher::Vertex,
    mobs::{Mob, Species, render},
    particles::ELDER_GUARDIAN_LIFETIME,
};

/// The mob's open draw span and any item transforms made alongside its body.
type HeldSkin<'a> = (
    &'a mut super::creatures::Skinned,
    &'a render::HeldTransforms,
);

// `FishingRodCast`: the main hand takes precedence when both hold rods.
fn fishing_cast_item(
    player_id: u32,
    hook_owners: impl Iterator<Item = u32>,
    main_hand_rod: bool,
    off_hand: bool,
) -> bool {
    hook_owners.into_iter().any(|owner| owner == player_id) && main_hand_rod != off_hand
}

/// `CarriedBlockLayer.submit`: block models use coordinates in [0, 1].
fn carried_block_matrix(base: glam::Mat4) -> glam::Mat4 {
    base * glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.6875, -0.75))
        * glam::Mat4::from_rotation_x(20.0f32.to_radians())
        * glam::Mat4::from_rotation_y(45.0f32.to_radians())
        * glam::Mat4::from_translation(glam::Vec3::new(0.25, 0.1875, 0.25))
        * glam::Mat4::from_scale(glam::Vec3::new(-0.5, -0.5, 0.5))
        * glam::Mat4::from_rotation_y(90.0f32.to_radians())
}

/// Drops the quads of `out[first..]` that face away from the eye, which is the origin of
/// camera-relative vertices, as a pipeline that culls back faces does. A quad's front is
/// the side its winding faces, `(v1 - v0) x (v2 - v0)` (`FaceBakery.calculateFacing`), not
/// the baked `facing` in `Vertex::normal`: that is the nearest axis, 45 degrees off for a
/// cross model's planes, and would keep the wrong one of a coplanar pair from some angles.
fn cull_back_quads(out: &mut Vec<Vertex>, first: usize) {
    let mut kept = first;
    for quad in (first..out.len()).step_by(4) {
        let [a, b, c] = [0, 1, 2].map(|k| glam::Vec3::from_array(out[quad + k].pos));
        // The eye is at the origin: the front is seen when `front . (eye - a) > 0`.
        if (b - a).cross(c - a).dot(a) < 0.0 {
            out.copy_within(quad..quad + 4, kept);
            kept += 4;
        }
    }
    out.truncate(kept);
}

/// `CustomHeadLayer.translateToHead` and the banner's `head` display.
fn banner_matrix(head: glam::Mat4) -> glam::Mat4 {
    head * glam::Mat4::from_translation(glam::Vec3::new(0.0, -0.25, 0.0))
        * glam::Mat4::from_rotation_y(std::f32::consts::PI)
        * glam::Mat4::from_scale(glam::Vec3::new(0.625, -0.625, -0.625))
        * glam::Mat4::from_translation(glam::Vec3::new(0.0, 1.0, 7.0 / 16.0))
        * glam::Mat4::from_rotation_y(std::f32::consts::PI)
        * glam::Mat4::from_scale(glam::Vec3::splat(1.5))
        * glam::Mat4::from_translation(glam::Vec3::new(0.0, -0.5, 0.0))
        * glam::Mat4::from_scale(glam::Vec3::new(2.0 / 3.0, -2.0 / 3.0, -2.0 / 3.0))
}

/// `CustomHeadLayer.Transforms`: where a renderer's head layer puts a worn item or skull.
#[derive(Clone, Copy, Debug, PartialEq)]
struct HeadTransforms {
    y_offset: f32,
    skull_y_offset: f32,
    horizontal_scale: f32,
    vertical_scale: f32,
}

impl HeadTransforms {
    /// `CustomHeadLayer.Transforms.DEFAULT`.
    const DEFAULT: Self = Self::new(0.0, 0.0, 1.0, 1.0);

    const fn new(y_offset: f32, skull_y_offset: f32, horizontal: f32, vertical: f32) -> Self {
        Self {
            y_offset,
            skull_y_offset,
            horizontal_scale: horizontal,
            vertical_scale: vertical,
        }
    }
}

/// The `CustomHeadLayer.Transforms` the mob's renderer adds its head layer with, or `None` for a
/// renderer with no `CustomHeadLayer`: in 26.3 only `HumanoidMobRenderer` (zombies, skeletons,
/// piglins and their kin), `IllagerRenderer`, `VillagerRenderer`, `WanderingTraderRenderer`,
/// `CopperGolemRenderer`, `SulfurCubeRenderer` and `AvatarRenderer` add one (`ArmorStandRenderer`
/// too, drawn in `armor_stands.rs`). A creeper, pig, enderman, witch or giant draws nothing in its
/// head slot.
fn custom_head_transforms(mob: &Mob) -> Option<HeadTransforms> {
    if render::avatar(mob) {
        return Some(HeadTransforms::DEFAULT);
    }
    Some(match mob.species() {
        Species::Zombie
        | Species::Husk
        | Species::Drowned
        | Species::Skeleton
        | Species::Stray
        | Species::Bogged
        | Species::Parched
        | Species::WitherSkeleton
        | Species::Pillager
        | Species::Vindicator
        | Species::Evoker
        | Species::Illusioner
        | Species::WanderingTrader
        | Species::CopperGolem => HeadTransforms::DEFAULT,
        // `VillagerRenderer.CUSTOM_HEAD_TRANSFORMS`, which `ZombieVillagerRenderer` shares.
        Species::Villager | Species::ZombieVillager => {
            HeadTransforms::new(-0.117_187_5, -0.074_218_75, 1.0, 1.0)
        }
        // `PiglinRenderer.PIGLIN_CUSTOM_HEAD_TRANSFORMS`, which `ZombifiedPiglinRenderer` shares.
        Species::Piglin | Species::PiglinBrute | Species::ZombifiedPiglin => {
            HeadTransforms::new(0.0, 0.0, 1.001_953_1, 1.0)
        }
        // `SulfurCubeRenderer.CUSTOM_HEAD_TRANSFORMS`: a skull fills the cube.
        Species::SulfurCube => HeadTransforms::new(0.0, 0.625, 0.842_105_27, 0.842_105_27),
        _ => return None,
    })
}

/// `BlockDecorationLayer.submit` and `CopperGolemModel.applyBlockOnAntennaTransform`, then the
/// block model's own display transformation, which `BlockModelRenderState.submitModel` post-multiplies.
fn antenna_block_matrix(head: glam::Mat4, flowerbed_shift: bool) -> glam::Mat4 {
    // UNIT_CUBE_BOTTOM_CENTER_TO_ANTENNA_CENTER: translation(-0.5, 0, -0.5)
    // then rotateAround(Z 180, 0.5, 0.5, 0.5), which JOML post-multiplies.
    let unit = glam::Mat4::from_translation(glam::Vec3::new(-0.5, 0.0, -0.5))
        * glam::Mat4::from_translation(glam::Vec3::splat(0.5))
        * glam::Mat4::from_rotation_z(180.0f32.to_radians())
        * glam::Mat4::from_translation(glam::Vec3::splat(-0.5));
    let t = head * glam::Mat4::from_translation(glam::Vec3::new(0.0, -1.75, 0.0)) * unit;
    if flowerbed_shift {
        // `BuiltInBlockModels.createFlowerBedModel`'s Transformation(0.25, 0, 0.25).
        t * glam::Mat4::from_translation(glam::Vec3::new(0.25, 0.0, 0.25))
    } else {
        t
    }
}

impl Game<'_> {
    /// `ElderGuardianParticleGroup`: the ghostly elder guardian that swings
    /// up in front of the camera while the curse is laid, fading in and out.
    pub(super) fn elder_apparition_geometry(&self, alpha: f64, out: &mut Vec<Vertex>) {
        for &left in self.particles.elder_guardians() {
            self.elder_guardian_geometry(left, alpha, out);
        }
    }

    fn elder_guardian_geometry(&self, left: i32, alpha: f64, out: &mut Vec<Vertex>) {
        let Some(kind) = self.res.mob_types().get("minecraft:elder_guardian") else {
            return;
        };
        let Some(r) = self.gui.atlas.sprites.get(&kind.texture).copied() else {
            return;
        };
        let age = (ELDER_GUARDIAN_LIFETIME - left) as f32 + alpha as f32;
        let t = age / ELDER_GUARDIAN_LIFETIME as f32;
        let fade = 0.05 + 0.5 * (t * std::f32::consts::PI).sin();
        let color = (((fade * 255.0) as u32) << 24) | 0x00FF_FFFF;
        let (yaw, pitch) = (self.yaw.to_radians(), self.pitch.to_radians());
        let forward = glam::Vec3::new(
            -yaw.sin() * pitch.cos(),
            -pitch.sin(),
            yaw.cos() * pitch.cos(),
        );
        let right = forward.cross(glam::Vec3::Y).normalize_or_zero();
        let up = right.cross(forward).normalize_or_zero();
        // The camera's rotation: local +x right, +y up, +z behind.
        let camera = glam::Mat4::from_cols(
            right.extend(0.0),
            up.extend(0.0),
            (-forward).extend(0.0),
            glam::Vec4::W,
        );
        let k = 0.425_531_92;
        let m = camera
            * glam::Mat4::from_rotation_x((60.0 - 150.0 * t).to_radians())
            * glam::Mat4::from_scale(glam::Vec3::new(k, -k, -k))
            * glam::Mat4::from_translation(glam::Vec3::new(0.0, -0.56, 3.5));
        let mut poses = horizon_client::mobs::anim::Poses::pooled();
        poses.reset(&kind.model);
        render::draw(
            &kind.model,
            m,
            &poses,
            [r.u0, r.v0, r.u1, r.v1],
            color,
            240 | 240 << 8,
            0,
            out,
        );
    }
    /// The ominous banner a raid captain wears on its head: the banner model
    /// with its eight pattern layers (`CustomHeadLayer`).
    pub(in crate::game) fn captain_banner_geometry(
        &self,
        mob: &Mob,
        camera: glam::DVec3,
        alpha: f64,
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        use horizon_client::mobs::anim::Poses;
        if !horizon_client::mobs::raider::is_captain_display(mob) {
            return;
        }
        // The entity drawn now, as a mod's `render_worn_equipment` and hidden stock layers let its
        // head slot be drawn.
        if horizon_client::mobs::stock_layer_mask::hidden_stock_layers()
            .contains(mod_api::StockLayer::CustomHead)
        {
            return;
        }
        let shown = render::shown_equipment();
        let worn = mod_api::EquipmentRenderSlot::Head;
        if shown.hides(worn, mod_api::EquipmentRenderPart::Base) {
            return;
        }
        let Some((pole, flag)) = &self.entity_models.banner else {
            return;
        };
        // Only a renderer with a `CustomHeadLayer` draws the banner.
        let Some((transforms, head)) = self.custom_head_matrix(mob, camera, alpha) else {
            return;
        };
        // `translateToHead`'s `yOffset`, which `banner_matrix` leaves at the default.
        let m = banner_matrix(
            head * glam::Mat4::from_translation(glam::Vec3::new(0.0, transforms.y_offset, 0.0)),
        );
        let atlas = &self.gui.atlas;
        let uv = |name: &str| atlas.sprites.get(name).map(|r| [r.u0, r.v0, r.u1, r.v1]);
        // BannerRenderer: the flag sways with a per-banner phase.
        let phase =
            (((u64::from(mob.id) * 7 + u64::from(mob.age)) % 100) as f32 + alpha as f32) / 100.0;
        let mut flag_poses = Poses::pooled();
        flag_poses.reset(flag);
        flag_poses.xrot(
            "flag",
            (-0.0125 + 0.01 * (2.0 * std::f32::consts::PI * phase).cos()) * std::f32::consts::PI,
        );
        let mut still = Poses::pooled();
        still.reset(pole);
        let white = 0xFFFF_FFFF;
        let start = out.len();
        if let Some(r) = uv("entity/banner/banner_base") {
            render::draw(pole, m, &still, r, white, light, 0, out);
            render::draw(flag, m, &flag_poses, r, white, light, 0, out);
        }
        let layers =
            std::iter::once(("base", "white")).chain(horizon_client::item_data::OMINOUS_LAYERS);
        for (pattern, dye) in layers {
            let Some(r) = uv(&format!("entity/banner/{pattern}")) else {
                continue;
            };
            let index = render::DYE_NAMES
                .iter()
                .position(|n| *n == dye)
                .unwrap_or(0);
            let color = render::abgr(render::dye(index));
            render::draw(flag, m, &flag_poses, r, color, light, 0, out);
        }
        render::tint_vertices(&mut out[start..], shown.tint_color(worn));
    }
    /// `BlockModelRenderState.submit` of a block state's baked model, as every block layer of
    /// a mob draws it (`CarriedBlockLayer`, `MushroomCowMushroomLayer`, `SnowGolemHeadLayer`,
    /// `IronGolemFlowerLayer`, `BlockDecorationLayer`): lit, through
    /// `Sheets.cutoutBlockItemSheet` or `translucentBlockItemSheet`, whose `ITEM_CUTOUT` and
    /// `ITEM_TRANSLUCENT` pipelines cull back faces. Without the cull both coplanar sides of
    /// a cross model (a flower, a mushroom) are drawn and flicker as the mob moves. `CULL_BACK`
    /// would drop them too, but it turns off the normal lighting this model needs.
    fn block_layer_vertices(
        &self,
        state: horizon_world::registry::BlockStateId,
        seed: i64,
        t: glam::Mat4,
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        let first = out.len();
        self.block_model_vertices(state, seed, t, light, true, out);
        cull_back_quads(out, first);
    }
    /// The blocks one mob holds or carries.
    pub(super) fn mob_block_geometry(
        &self,
        mob: &Mob,
        camera: glam::DVec3,
        alpha: f64,
        light: u32,
        skin: Option<HeldSkin<'_>>,
        out: &mut Vec<Vertex>,
    ) {
        // The local player wears the inventory's helmet. Other head items
        // come from the head slot or a sulfur cube's swallowed skull.
        let head = mob.extra.head_id().is_some();
        if head {
            self.captain_banner_geometry(mob, camera, alpha, light, out);
        }
        if mob.extra.main_hand_id().is_some() || mob.extra.off_hand_id().is_some() {
            self.held_item_geometry(mob, camera, alpha, light, true, skin, out);
        }
        self.worn_block_geometry(mob, camera, alpha, light, out);
        if head || mob.species() == Species::SulfurCube || &*mob.kind.id == "minecraft:player" {
            self.head_item_geometry(mob, camera, alpha, light, true, out);
        }
        self.golem_flower_geometry(mob, camera, alpha, light, out);
        self.antenna_block_geometry(mob, camera, alpha, light, out);
        if mob.species() == Species::Enderman
            && let Some(state) = mob.extra.carried
        {
            // CarriedBlockLayer: OverlayTexture.NO_OVERLAY, never the hurt tint;
            // the block's baked model (seed 42) on the unit cube, not centred.
            let base = render::base_transform(mob, alpha as f32, camera);
            let t = carried_block_matrix(base);
            // Preserve cross models (flowers, fungi) and state properties (facing).
            self.block_layer_vertices(state, 42, t, light, out);
        }
    }
    /// `BlockDecorationLayer.submit`: the block item in a copper golem's
    /// antenna slot (a flower, or any block item), drawn at the antenna by
    /// `CopperGolemModel.applyBlockOnAntennaTransform` with `NO_OVERLAY`. Only
    /// the block's default state with the item's `block_state` component
    /// applied (`BlockItemStateProperties.apply`). It has no `isInvisible` check: the block
    /// stays on an invisible golem.
    fn antenna_block_geometry(
        &self,
        mob: &Mob,
        camera: glam::DVec3,
        alpha: f64,
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        if mob.species() != Species::CopperGolem {
            return;
        }
        let Some(stack) = mob.saddle_item() else {
            return;
        };
        let Some(mut state) = self.pack.assets.registry.default_state(&stack.item) else {
            return;
        };
        // CopperGolemRenderer.extractRenderState: blockItemState.apply, one
        // property at a time; a property the block lacks or a value it
        // cannot take leaves the state as it was.
        if let Some(horizon_core::nbt::Tag::Compound(saved)) =
            stack.data().and_then(|d| d.other("minecraft:block_state"))
        {
            for (k, v) in saved.iter() {
                let horizon_core::nbt::Tag::String(v) = v else {
                    continue;
                };
                let (k, v) = (k.to_string_lossy(), v.to_string_lossy());
                let has = self
                    .pack
                    .assets
                    .registry
                    .state(state)
                    .is_some_and(|s| s.properties.contains_key(&*k));
                if has && let Some(next) = self.with_props(state, &[(&*k, &*v)]) {
                    state = next;
                }
            }
        }
        let Some(head) =
            render::part_transform(mob, alpha as f32, camera, self.res.mob_data(), "head")
        else {
            return;
        };
        // Only wildflowers and pink petals carry the flowerbed display shift.
        let flowerbeds = matches!(
            &*stack.item,
            "minecraft:wildflowers" | "minecraft:pink_petals"
        );
        let t = antenna_block_matrix(head, flowerbeds);
        self.block_layer_vertices(state, 42, t, light, out);
    }
    /// `IronGolemFlowerLayer`: the poppy in the right arm while the golem
    /// offers it (`getOfferFlowerTick() > 0`), drawn with `NO_OVERLAY`, an invisible golem's too
    /// (the layer has no `isInvisible` check).
    fn golem_flower_geometry(
        &self,
        mob: &Mob,
        camera: glam::DVec3,
        alpha: f64,
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        use glam::{Mat4, Vec3};
        if mob.species() != Species::IronGolem || mob.extra.counter <= 0 {
            return;
        }
        let Some(state) = self.pack.assets.registry.default_state("minecraft:poppy") else {
            return;
        };
        let Some(arm) =
            render::part_transform(mob, alpha as f32, camera, self.res.mob_data(), "right_arm")
        else {
            return;
        };
        let t = arm
            * Mat4::from_translation(Vec3::new(-1.1875, 1.0625, -0.9375))
            * Mat4::from_translation(Vec3::splat(0.5))
            * Mat4::from_scale(Vec3::splat(0.5))
            * Mat4::from_rotation_x((-90.0f32).to_radians())
            * Mat4::from_translation(Vec3::splat(-0.5));
        self.block_layer_vertices(state, 42, t, light, out);
    }
    /// `SnowGolemHeadLayer` and `MushroomCowMushroomLayer`: the carved pumpkin
    /// on a snow golem's head, and the mushrooms on an adult mooshroom's back
    /// and head, as baked block models.
    pub(in crate::game) fn worn_block_geometry(
        &self,
        mob: &Mob,
        camera: glam::DVec3,
        alpha: f64,
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        use glam::{Mat4, Vec3};
        let species = mob.species();
        let on_head = match species {
            Species::SnowGolem => {
                !mob.extra.sheared
                    && !horizon_client::mobs::stock_layer_mask::hidden_stock_layers()
                        .contains(mod_api::StockLayer::SnowGolemHead)
            }
            Species::Mooshroom => !mob.is_baby(),
            _ => false,
        };
        // The layers draw nothing on an invisible mob (the glow outline is not drawn).
        if !on_head || mob.is_invisible() {
            return;
        }
        let registry = &self.pack.assets.registry;
        let block = match species {
            Species::SnowGolem => "minecraft:carved_pumpkin",
            _ if mob.extra.variant == 1 => "minecraft:brown_mushroom",
            _ => "minecraft:red_mushroom",
        };
        let Some(state) = registry.default_state(block) else {
            return;
        };
        let alpha = alpha as f32;
        let Some(head) = render::part_transform(mob, alpha, camera, self.res.mob_data(), "head")
        else {
            return;
        };
        let unit = Mat4::from_translation(Vec3::splat(-0.5));
        let flip = Mat4::from_scale(Vec3::new(-1.0, -1.0, 1.0));
        let at = |x: f32, y: f32, z: f32| Mat4::from_translation(Vec3::new(x, y, z));
        let spin = |degrees: f32| Mat4::from_rotation_y(degrees.to_radians());
        let mut transforms = [Mat4::IDENTITY; 3];
        let count = if species == Species::SnowGolem {
            transforms[0] = head
                * at(0.0, -0.34375, 0.0)
                * spin(180.0)
                * Mat4::from_scale(Vec3::new(0.625, -0.625, -0.625))
                * unit;
            1
        } else {
            let base = render::base_transform(mob, alpha, camera);
            transforms[0] = base * at(0.2, -0.35, 0.5) * spin(-48.0) * flip * unit;
            transforms[1] = base
                * at(0.2, -0.35, 0.5)
                * spin(42.0)
                * at(0.1, 0.0, -0.6)
                * spin(-48.0)
                * flip
                * unit;
            transforms[2] = head * at(0.0, -0.7, -0.2) * spin(-78.0) * flip * unit;
            3
        };
        // The hurt tint reaches these blocks as it does the body.
        let overlay = horizon_client::overlay::living(0.0, mob.hurt_time > 0 || mob.death_time > 0);
        for &t in &transforms[..count] {
            let start = out.len();
            self.block_layer_vertices(state, 0, t, light, out);
            for vertex in &mut out[start..] {
                vertex.layer = overlay;
            }
        }
    }
    /// `ItemInHandLayer`: both hands through the item model pipeline; `lit`
    /// applies the level's diffuse lighting (off for GUI previews, which
    /// light the projected quads themselves).
    /// `skin`: the mob's GPU path draws, which a lit item joins when it can.
    pub(in crate::game) fn held_item_geometry(
        &self,
        mob: &Mob,
        camera: glam::DVec3,
        alpha: f64,
        light: u32,
        lit: bool,
        mut skin: Option<HeldSkin<'_>>,
        out: &mut Vec<Vertex>,
    ) {
        // The entity drawn now, as a mod's `render_worn_equipment` and hidden stock layers let its
        // hands be drawn.
        let shown = render::shown_equipment();
        let hidden_stock = horizon_client::mobs::stock_layer_mask::hidden_stock_layers();
        use mod_api::{EquipmentRenderPart as Drawn, EquipmentRenderSlot as Worn};
        // ItemInHandLayer submits with OverlayTexture.NO_OVERLAY: no hurt tint.
        for (slot, off_hand) in [
            (horizon_items::equipment::MAINHAND, false),
            (horizon_items::equipment::OFFHAND, true),
        ] {
            let Some(item) = mob.extra.slot_stack(slot).map(|s| &s.item) else {
                continue;
            };
            let stock_hand = if off_hand {
                mod_api::Hand::Off
            } else {
                mod_api::Hand::Main
            };
            if hidden_stock.contains(mod_api::StockLayer::HeldItem(stock_hand)) {
                continue;
            }
            let worn_hand = if off_hand {
                Worn::OffHand
            } else {
                Worn::MainHand
            };
            if shown.hides(worn_hand, Drawn::Base) {
                continue;
            }
            let left = off_hand != mob.main_arm_left();
            let slot = if off_hand {
                horizon_client::mobs::gear::OFF
            } else {
                horizon_client::mobs::gear::MAIN
            };
            let local_player = self
                .player_model
                .as_ref()
                .is_some_and(|p| p.id == mob.id && p.kind.id == mob.kind.id);
            let mut stack = if local_player {
                let Some(stack) = self.stack_in(if off_hand {
                    super::shield::OFFHAND_SLOT
                } else {
                    self.selected
                }) else {
                    continue;
                };
                stack.clone()
            } else if mob.species() == Species::Witch
                && horizon_client::mobs::witch::holds_potion(item)
                && &**item != "minecraft:potion"
            {
                // A witch an older Horizon saved mid-drink holds the potion's type: draw a potion.
                ItemStack::new("minecraft:potion", 1).with_potion(item)
            } else {
                // The stack the equipment packet (or the mob's own AI) left:
                // its components are what the item model reads, a loaded
                // crossbow's `charged_projectiles` included.
                let Some(stack) = render::held_item_stack(&mob.extra, off_hand) else {
                    continue;
                };
                stack
            };
            // PlayerItemInHandLayer.submitArmWithItem (avatars only): a spyglass
            // in use, with no swing in progress, is held to the eye (`heldOnHead`).
            let spyglass_to_eye = self.stack_can_perform(
                &stack,
                super::item_abilities::ability::SPYGLASS_SCOPE,
                &*stack.item == "minecraft:spyglass",
            ) && (&*mob.kind.id == "minecraft:player"
                || mob.species() == Species::Mannequin)
                && off_hand == mob.extra.using_off_hand
                && mob.extra.using_item > 0
                && horizon_client::mobs::anim::state(mob, alpha as f32).swing < 1.0e-5;
            let t = if spyglass_to_eye {
                render::held_to_eye_matrix(mob, alpha as f32, camera, self.res.mob_data(), left)
            } else {
                skin.as_ref()
                    .and_then(|(_, hands)| hands.get(left))
                    .or_else(|| {
                        render::held_item_transform(
                            mob,
                            alpha as f32,
                            camera,
                            self.res.mob_data(),
                            left,
                        )
                    })
            };
            let Some(t) = t else {
                continue;
            };
            if !local_player && horizon_client::mobs::gear::enchanted(mob, slot) {
                // The gear's enchantments are not tracked, only that it has some.
                stack.enchant("minecraft:unbreaking", 1);
            }
            if &**item == "minecraft:crossbow" && mob.extra.flag2 {
                stack.data_mut().charged = vec![ItemStack::new("minecraft:arrow", 1)];
            }
            let mut owner = super::item_draw::owner_at(
                [mob.position.x, mob.position.y, mob.position.z],
                mob.body_yaw,
                &mob.kind.id,
            );
            owner.fishing_cast_with_this_item = if local_player {
                self.cast_rod().is_some() && self.main_hand_rod() != off_hand
            } else {
                let active = self.remote_hooks.iter().filter(|h| h.owner_fishing);
                let main_rod = render::held_item_stack(&mob.extra, false)
                    .is_some_and(|s| self.can_cast_rod(&s));
                fishing_cast_item(mob.id, active.map(|hook| hook.owner), main_rod, off_hand)
            };
            owner.main_arm_left = mob.main_arm_left();
            if off_hand == mob.extra.using_off_hand && mob.extra.using_item > 0 {
                owner.using_this_item = true;
                owner.use_duration = 72_000;
                owner.use_item_remaining_ticks = 72_000 - mob.extra.using_item;
                owner.crossbow_charge_duration = 25;
            }
            use horizon_assets::item_model::DisplayContext as Context;
            // PandaHoldsItemLayer, FoxHeldItemLayer and DolphinCarryingItemLayer
            // show the item as it lies on the ground.
            let (context, ordinal) = match (mob.species(), left) {
                // The spyglass held to the eye is the HEAD display.
                _ if spyglass_to_eye => (Context::Head, 5),
                (Species::Panda | Species::Fox | Species::Witch | Species::Dolphin, _) => {
                    (Context::Ground, 7)
                }
                (_, true) => (Context::ThirdPersonLeftHand, 1),
                (_, false) => (Context::ThirdPersonRightHand, 2),
            };
            // `updateForLiving`: seeded by the entity id plus the context ordinal.
            let seed = mob.id as i32 + ordinal;
            let hand = if off_hand {
                horizon_client::cit::Hand::Off
            } else {
                horizon_client::cit::Hand::Main
            };
            let mut state = self.resolve_item_in_hand(&stack, context, Some(&owner), seed, hand);
            if shown.hides(worn_hand, Drawn::Glint) {
                for layer in &mut state.layers {
                    layer.foil = horizon_assets::item_model::FoilType::None;
                }
            }
            // A tinted item is drawn on the CPU, where its colours are multiplied.
            let tint = shown.tint_color(worn_hand);
            if lit
                && tint == 0xFF_FFFF
                && let Some((skinned, _)) = skin.as_mut()
                && self.skin_item_into(&state, t, light, skinned)
            {
                continue;
            }
            let start = out.len();
            if lit {
                self.submit_item_world(&state, t, light, out);
            } else {
                self.submit_item_unlit(&state, t, light, out);
            }
            render::tint_vertices(&mut out[start..], tint);
        }
    }
    /// `CustomHeadLayer.submit` up to the worn item: the renderer's `Transforms`, and the pose
    /// after its scale, `root().translateAndRotate` and `translateToHead` (the sulfur cube's
    /// head is its `cube`). `None` for a mob whose renderer adds no `CustomHeadLayer`.
    fn custom_head_matrix(
        &self,
        mob: &Mob,
        camera: glam::DVec3,
        alpha: f64,
    ) -> Option<(HeadTransforms, glam::Mat4)> {
        let transforms = custom_head_transforms(mob)?;
        let part = if mob.species() == Species::SulfurCube {
            "cube"
        } else {
            "head"
        };
        let scale = glam::Vec3::new(
            transforms.horizontal_scale,
            transforms.vertical_scale,
            transforms.horizontal_scale,
        );
        let head = render::scaled_part_transform(
            mob,
            alpha as f32,
            camera,
            self.res.mob_data(),
            part,
            scale,
        )?;
        Some((transforms, head))
    }
    /// `CustomHeadLayer.submit`: non-armour items worn in the head slot (carved
    /// pumpkins, mob skulls and player heads, or custom blocks) on players and
    /// the mobs whose renderer adds the layer ([`custom_head_transforms`]).
    pub(in crate::game) fn head_item_geometry(
        &self,
        mob: &Mob,
        camera: glam::DVec3,
        alpha: f64,
        light: u32,
        lit: bool,
        out: &mut Vec<Vertex>,
    ) {
        // The layer also draws on an invisible mob. A captain's banner is drawn by
        // `captain_banner_geometry`.
        if horizon_client::mobs::raider::is_captain_display(mob) {
            return;
        }
        // The entity drawn now, as a mod's `render_worn_equipment` and hidden stock layers let its
        // head slot be drawn.
        if horizon_client::mobs::stock_layer_mask::hidden_stock_layers()
            .contains(mod_api::StockLayer::CustomHead)
        {
            return;
        }
        let shown = render::shown_equipment();
        let worn = mod_api::EquipmentRenderSlot::Head;
        if shown.hides(worn, mod_api::EquipmentRenderPart::Base) {
            return;
        }
        let unglinted = shown.hides(worn, mod_api::EquipmentRenderPart::Glint);
        let local_player = self
            .player_model
            .as_ref()
            .is_some_and(|p| p.id == mob.id && p.kind.id == mob.kind.id);
        // `SulfurCubeRenderer.extractRenderState`: a skull the cube swallowed (its body slot)
        // is worn in place of whatever its head slot holds.
        let swallowed_skull = (mob.species() == Species::SulfurCube)
            .then(|| mob.extra.body_stack())
            .flatten()
            .filter(|s| super::armor_stands::skull_kind(&s.item).is_some());
        let mut stack = if let Some(skull) = swallowed_skull {
            skull.clone()
        } else if local_player {
            let Some(stack) = &self.armor[0] else { return };
            stack.clone()
        } else if let Some(stack) = mob.extra.slot_stack(horizon_items::equipment::HEAD) {
            stack.clone()
        } else {
            return;
        };
        // Helmets are drawn by HumanoidArmorLayer, not CustomHeadLayer
        // (LivingEntityRenderer.extractRenderState: HumanoidArmorLayer.shouldRender).
        if swallowed_skull.is_none()
            && horizon_client::item_sync::equippable(&stack, self.res.items())
                .is_some_and(|e| e.asset_id.is_some() && e.slot == "head")
        {
            return;
        }
        if !local_player
            && swallowed_skull.is_none()
            && horizon_client::mobs::gear::enchanted(mob, horizon_client::mobs::gear::HEAD)
        {
            stack.enchant("minecraft:unbreaking", 1);
        }
        // Only the renderers that add a `CustomHeadLayer` draw the head slot.
        let Some((transforms, head)) = self.custom_head_matrix(mob, camera, alpha) else {
            return;
        };
        if let Some(kind) = super::armor_stands::skull_kind(&stack.item) {
            // The renderer's `skullYOffset`, then the skull's SKULL_SCALE.
            let pose =
                head * glam::Mat4::from_translation(glam::Vec3::new(
                    0.0,
                    transforms.skull_y_offset,
                    0.0,
                )) * glam::Mat4::from_scale(glam::Vec3::splat(1.1875));
            let special = horizon_assets::item_model::SpecialModel {
                kind: if kind == "player" {
                    horizon_assets::item_model::SpecialKind::PlayerHead
                } else {
                    horizon_assets::item_model::SpecialKind::Head {
                        kind: kind.to_owned(),
                        texture: None,
                        animation: worn_head_animation(
                            mob,
                            // The local player's synthetic mob carries no `mount`.
                            mob.extra
                                .mount
                                .or(if local_player { self.riding } else { None }),
                            &self.mobs,
                            alpha as f32,
                        ),
                    }
                },
            };
            let start = out.len();
            let mut sink = horizon_client::item_render::WorldSink {
                out,
                light,
                lights: if lit {
                    Some(horizon_client::block_entity_render::diffuse_lights(
                        self.nether_lighting(),
                    ))
                } else {
                    None
                },
                glint: self.glint(),
                tier: 0,
            };
            let profile = stack
                .extra
                .as_deref()
                .and_then(|d| d.other.iter().find(|(k, _)| k == "minecraft:profile"))
                .map(|(_, t)| horizon_client::scoreboard::tag_to_json(t))
                .unwrap_or(serde_json::Value::Null);
            let has_foil = !unglinted && stack.data().is_some_and(|d| !d.enchantments.is_empty());
            self.pack.item_renderer.submit_special(
                &special,
                &profile,
                has_foil,
                pose,
                &self.gui.atlas.sprites,
                &self.item_host(),
                &mut sink,
            );
            render::tint_vertices(&mut sink.out[start..], shown.tint_color(worn));
            return;
        }
        use horizon_assets::item_model::DisplayContext;
        // `CustomHeadLayer.translateToHead` with the renderer's `yOffset`.
        let pose = head
            * glam::Mat4::from_translation(glam::Vec3::new(0.0, -0.25 + transforms.y_offset, 0.0))
            * glam::Mat4::from_rotation_y(std::f32::consts::PI)
            * glam::Mat4::from_scale(glam::Vec3::new(0.625, -0.625, -0.625));
        let owner = super::item_draw::owner_at(
            [mob.position.x, mob.position.y, mob.position.z],
            mob.body_yaw,
            &mob.kind.id,
        );
        let seed = mob.id as i32 + 5;
        let mut state = self.resolve_item(&stack, DisplayContext::Head, Some(&owner), seed);
        if unglinted {
            for layer in &mut state.layers {
                layer.foil = horizon_assets::item_model::FoilType::None;
            }
        }
        let start = out.len();
        if lit {
            self.submit_item_world(&state, pose, light, out);
        } else {
            self.submit_item_unlit(&state, pose, light, out);
        }
        render::tint_vertices(&mut out[start..], shown.tint_color(worn));
    }
}

/// `LivingEntityRenderer.extractRenderState`'s `wornHeadAnimationPos`: the
/// walk position of the living mob `mount` carries the wearer on (a boat or
/// minecart is no mob, so it is not found), else the wearer's own.
fn worn_head_animation(wearer: &Mob, mount: Option<u32>, mobs: &[Mob], alpha: f32) -> f32 {
    mount
        .and_then(|id| mobs.iter().find(|m| m.id == id))
        .map_or_else(
            || horizon_client::mobs::anim::state(wearer, alpha).pos,
            |v| horizon_client::mobs::anim::walk_position(v, alpha),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Mat4, Vec3};

    /// A mob of the prepared resources' type `kind` (None without them).
    fn mob(id: u32, kind: &str) -> Option<horizon_client::mobs::Mob> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        let types = horizon_client::mobs::MobTypes::load(&root).ok()?;
        let t = std::sync::Arc::new(types.types.get(kind)?.clone());
        Some(horizon_client::mobs::Mob::new(
            id,
            t,
            horizon_core::geometry::Vec3::new(0.0, 0.0, 0.0),
            0.0,
        ))
    }

    #[test]
    fn remote_fishing_rod_cast_follows_owner_and_holding_hand() {
        let owners = [7, 12];
        assert!(fishing_cast_item(7, owners.into_iter(), true, false));
        assert!(!fishing_cast_item(7, owners.into_iter(), true, true));
        assert!(fishing_cast_item(12, owners.into_iter(), false, true));
        assert!(!fishing_cast_item(12, owners.into_iter(), false, false));
        assert!(!fishing_cast_item(8, owners.into_iter(), true, false));
        assert!(!fishing_cast_item(7, [].into_iter(), true, false));
    }

    #[test]
    fn a_worn_head_follows_the_living_vehicle() {
        let (Some(mut wearer), Some(mut horse)) =
            (mob(1, "minecraft:zombie"), mob(2, "minecraft:horse"))
        else {
            return;
        };
        wearer.limb_position = 1.0;
        wearer.limb_speed = 0.5;
        horse.limb_position = 4.0;
        horse.limb_speed = 1.0;
        let mobs = [horse];
        // Walking on its own: its own position (1 - 0.5 * 0.5).
        assert_eq!(worn_head_animation(&wearer, None, &mobs, 0.5), 0.75);
        // A mount that is no mob (boat, minecart) or unknown: still its own.
        assert_eq!(worn_head_animation(&wearer, Some(99), &mobs, 0.5), 0.75);
        // Riding the horse (a passenger's own position is 0): the horse's.
        wearer.extra.passenger = true;
        assert_eq!(worn_head_animation(&wearer, None, &mobs, 0.5), 0.0);
        assert_eq!(worn_head_animation(&wearer, Some(2), &mobs, 0.5), 3.5);
        // Dead wearer, living vehicle: the vehicle's.
        wearer.health = 0.0;
        assert_eq!(worn_head_animation(&wearer, Some(2), &mobs, 0.5), 3.5);
    }

    /// One plane of a cross model, turned 45 degrees about Y, as its two baked faces. Face
    /// `a` is wound towards (1, 0, 1), face `b` the other way, but their baked `facing` is the
    /// nearest axis: south and north. The eye (the origin) looks at the plane from a side
    /// that is on `a`'s front yet north of the plane, or the mirror of that, so a cull by
    /// `facing` keeps the face a culling pipeline drops.
    #[test]
    fn cross_planes_keep_the_face_wound_towards_the_eye() {
        let vertex = |pos: Vec3, normal: [i8; 4]| Vertex {
            pos: pos.to_array(),
            uv: [0.0; 2],
            layer: 0,
            color: u32::MAX,
            light: 0,
            normal,
            glint_uv: [0.0; 2],
        };
        let along = Vec3::new(1.0, 0.0, -1.0);
        for (to_eye, a_seen) in [
            (Vec3::new(2.0, 0.0, -1.0), true),
            (Vec3::new(-2.0, 0.0, 1.0), false),
        ] {
            let corner = -to_eye - (along + Vec3::Y) * 0.5;
            let a = [
                corner,
                corner + along,
                corner + along + Vec3::Y,
                corner + Vec3::Y,
            ];
            let b = [
                corner,
                corner + Vec3::Y,
                corner + along + Vec3::Y,
                corner + along,
            ];
            let mut out: Vec<Vertex> = a.iter().map(|p| vertex(*p, [0, 0, 127, 127])).collect();
            out.extend(b.iter().map(|p| vertex(*p, [0, 0, -127, 127])));
            cull_back_quads(&mut out, 0);
            let kept: Vec<[f32; 3]> = out.iter().map(|v| v.pos).collect();
            let expected = if a_seen { a } else { b };
            assert_eq!(
                kept,
                expected.map(|p| p.to_array()),
                "eye on the {to_eye} side"
            );
        }
    }

    #[test]
    fn carried_block_vertices_match_vanilla_block_coordinates() {
        // Captured from 26.3 CarriedBlockLayer.submit with an identity PoseStack:
        // origin, three unit axes, opposite corner, and the block's center.
        let samples = [
            (Vec3::ZERO, Vec3::new(0.3535534, 0.8636924, -0.68587124)),
            (Vec3::X, Vec3::new(0.0, 0.9846148, -1.0181028)),
            (Vec3::Y, Vec3::new(0.3535534, 0.3938461, -0.8568813)),
            (Vec3::Z, Vec3::new(0.0, 0.74277, -0.35363975)),
            (Vec3::ONE, Vec3::new(-0.3535534, 0.3938461, -0.85688126)),
            (Vec3::splat(0.5), Vec3::new(0.0, 0.6287693, -0.77137625)),
        ];
        let bases = [
            Mat4::IDENTITY,
            Mat4::from_translation(Vec3::new(3.0, 2.0, -7.0))
                * Mat4::from_rotation_y(1.2)
                * Mat4::from_scale(Vec3::new(-1.0, -1.0, 1.0)),
        ];
        for base in bases {
            let block = carried_block_matrix(base);
            for (point, expected) in samples {
                let actual = block.transform_point3(point);
                let expected = base.transform_point3(expected);
                assert!(
                    actual.abs_diff_eq(expected, 1e-6),
                    "{actual:?} != {expected:?}"
                );
            }
        }
        // `antenna_block_matrix` with an identity head, from the 26.3 expressions:
        // `UNIT_CUBE_BOTTOM_CENTER_TO_ANTENNA_CENTER` (`translate(-0.5, 0, -0.5)`
        // then `rotateAround(Z 180, 0.5, 0.5, 0.5)`) sends (x, y, z) to
        // (0.5 - x, 1 - y, z - 0.5), the antenna drops it 1.75, and
        // `createFlowerBedModel`'s quarter block lands on (-0.25, 0, 0.25) because
        // the Z-180 turn flips it.
        let antenna = [
            (Vec3::ZERO, Vec3::new(0.5, -0.75, -0.5)),
            (Vec3::X, Vec3::new(-0.5, -0.75, -0.5)),
            (Vec3::Y, Vec3::new(0.5, -1.75, -0.5)),
            (Vec3::Z, Vec3::new(0.5, -0.75, 0.5)),
            (Vec3::ONE, Vec3::new(-0.5, -1.75, 0.5)),
            (Vec3::splat(0.5), Vec3::new(0.0, -1.25, 0.0)),
        ];
        for (shifted, shift) in [(false, Vec3::ZERO), (true, Vec3::new(-0.25, 0.0, 0.25))] {
            for base in bases {
                let m = antenna_block_matrix(base, shifted);
                for (point, expected) in antenna {
                    let actual = m.transform_point3(point);
                    let expected = base.transform_point3(expected + shift);
                    assert!(
                        actual.abs_diff_eq(expected, 1e-6),
                        "{actual:?} != {expected:?}"
                    );
                }
            }
        }
    }
}
