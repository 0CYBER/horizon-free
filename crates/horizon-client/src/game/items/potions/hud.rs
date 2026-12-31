// Status effect HUD icons, inventory effect panels, tooltips, and status JSON.

impl Game<'_> {
    /// `Screen.showsActiveEffects`: the survival and creative inventories
    /// draw their own effect list when `EffectsInInventory.canSeeEffects`
    /// (32 or more pixels right of the screen).
    fn screen_shows_active_effects(&self, batch: &HudBatch) -> bool {
        let (ox, image_width) = match self.screen {
            Screen::Inventory
                if self.container.is_none() && self.craft_size == 2 && !self.mount_active() =>
            {
                (self.inventory_origin(batch).0, 176)
            }
            Screen::Creative => (
                Self::creative_origin(batch).0,
                horizon_client::creative::Creative::WIDTH as i32,
            ),
            _ => return false,
        };
        batch.width as i32 - (ox as i32 + image_width + 2) >= 32
    }
    /// `Hud.extractEffects`: icons top-right, beneficial row then harmful row;
    /// every screen but the inventories keeps them.
    pub(super) fn draw_effect_icons(&self, batch: &mut HudBatch) {
        if self.potions.effects.list.is_empty() || self.screen_shows_active_effects(batch) {
            return;
        }
        let icons: Vec<hud_overlays::EffectIcon> = self
            .potions
            .effects
            .list
            .iter()
            .map(hud_overlays::EffectIcon::from)
            .collect();
        let draws = hud_overlays::effects(batch.width as i32, false, &icons);
        hud_layout::paint(batch, &self.gui.atlas, &draws);
    }
    /// `EffectsInInventory`: panels to the right of survival/creative inventory.
    /// The caller draws the returned tooltip after every other tooltip.
    /// `ScreenEvent.RenderInventoryMobEffects` fires when the build lays the
    /// panels out once a frame, and its answer is kept in the build.
    pub(super) fn draw_inventory_effects(
        &self,
        batch: &mut HudBatch,
        origin: (f32, f32),
        image_width: i32,
    ) -> Option<Vec<(Text, u32)>> {
        let space = Self::effects_space(batch, [origin.0, origin.1], image_width as f32);
        let layout = self.built_container(batch).map_or_else(
            || inventory_effects::EffectsLayout::vanilla(space.available()),
            |layout| layout.effects_layout,
        );
        let panels = self.effect_panels(&space, &layout);
        let hovered = inventory_effects::paint(
            batch,
            &self.gui.atlas,
            &panels,
            self.cursor.pixel_i32().into(),
        )?;
        Some(self.effect_tooltip(batch, hovered))
    }
    /// A hovered panel's tooltip lines, after `GatherEffectScreenTooltipsEvent`
    /// (fired only while a mod listens).
    fn effect_tooltip(
        &self,
        batch: &HudBatch,
        hovered: inventory_effects::HoveredEffectPanel<'_, '_>,
    ) -> Vec<(Text, u32)> {
        let panel = hovered.panel;
        let mut lines = inventory_effects::tooltip(hovered);
        if mod_api::__private::listened(mod_api::HookId::GatherEffectScreenTooltips) {
            let view = self.screen_view(batch, self.screen);
            let effect = super::native_living_effects::active_effect(panel.effect);
            self.native_gather_effect_screen_tooltips(&view, &effect, &mut lines);
        }
        lines
    }
    /// The rectangle `draw_inventory_effects` covers, none with no effects
    /// or too little room right of the window, laid out as `layout` says.
    pub(super) fn inventory_effects_rect(
        &self,
        batch: &HudBatch,
        origin: [f32; 2],
        image_width: f32,
        layout: &inventory_effects::EffectsLayout,
    ) -> Option<[f32; 4]> {
        let space = Self::effects_space(batch, origin, image_width);
        let panels = self.effect_panels(&space, layout);
        let first = panels.first()?;
        let width = panels.iter().map(|p| p.width).max()?;
        let height = (panels.len() as i32 - 1) * first.spacing + 32;
        Some([first.x as f32, first.y as f32, width as f32, height as f32])
    }
    /// The room the effect panels lay out in (`EffectsInInventory`'s space):
    /// the window's width, the container's origin and its image width.
    pub(super) fn effects_space(
        batch: &HudBatch,
        origin: [f32; 2],
        image_width: f32,
    ) -> inventory_effects::EffectsSpace {
        inventory_effects::EffectsSpace {
            screen_width: batch.width as i32,
            origin: [origin[0] as i32, origin[1] as i32],
            image_width: image_width as i32,
        }
    }
    fn effect_panels(
        &self,
        space: &inventory_effects::EffectsSpace,
        layout: &inventory_effects::EffectsLayout,
    ) -> Vec<inventory_effects::EffectPanel<'_>> {
        inventory_effects::panels(
            space,
            layout,
            &self.potions.effects.list,
            self.clock.rate(),
            &|key| self.pack.names.display_get(key),
            &|text| self.gui.atlas.font.width(text).ceil() as i32,
        )
    }
    /// Vanilla's layout, as `native_screen_render_inventory_mob_effects`
    /// leaves it, for the panels and their exclusion rect. No fire with no
    /// effect to show or no room (vanilla returns first), nor with no mod
    /// listening. The answer is taken once a frame: the display's change
    /// builds twice in one frame (`apply_ui_settings` then `observe_screen`),
    /// and the second build reuses the first one's answer.
    pub(super) fn inventory_effects_layout(
        &self,
        space: &inventory_effects::EffectsSpace,
        rect: [f32; 4],
    ) -> inventory_effects::EffectsLayout {
        let mut layout = inventory_effects::EffectsLayout::vanilla(space.available());
        if self.potions.effects.list.is_empty()
            || space.available() < 32
            || !mod_api::__private::listened(mod_api::HookId::ScreenRenderInventoryMobEffects)
        {
            return layout;
        }
        if let Some(answer) =
            self.screen_state
                .build
                .effects_answer(self.frames, self.screen, *space)
        {
            return answer;
        }
        let view = self.screen_view_at(self.screen, rect);
        let mut canceled = false;
        self.native_screen_render_inventory_mob_effects(
            &view,
            space.available(),
            &mut layout.compact,
            &mut layout.offset,
            &mut canceled,
        );
        layout.hidden = canceled;
        self.screen_state
            .build
            .keep_effects_answer(self.frames, self.screen, *space, layout);
        layout
    }
    /// Effects saved in level.dat (`Player.active_effects`).
    pub(super) fn restore_effects(&mut self) {
        self.potions = PotionState::default();
        self.potions.effects = PlayerEffects::from_saved(&self.level.active_effects);
    }
    pub(super) fn effects_json(&self) -> serde_json::Value {
        serde_json::json!({
            "active": self.potions.effects.list.iter().map(|e| serde_json::json!({ "id": e.id, "duration": e.duration, "amplifier": e.amplifier })).collect::<Vec<_>>(),
            "thrown": self.potions.thrown.iter().map(|t| [t.position.x, t.position.y, t.position.z]).collect::<Vec<_>>(),
        })
    }
}
