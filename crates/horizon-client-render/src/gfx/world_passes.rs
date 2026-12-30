//! Resume the world after a change of attachments or an intervening compute or copy pass.
//! Each render pass borrows the encoder until it is dropped, independently of the views.

use super::{after_culling_pass, external, pack_timing, surface_pass, world_pass_after_culling};

pub(super) struct Passes<'a> {
    pub(super) group: &'a wgpu::BindGroup,
    pub(super) world_view: &'a wgpu::TextureView,
    pub(super) world_depth: &'a wgpu::TextureView,
    pub(super) world_pixels: u64,
    pub(super) keep_depth: bool,
    pub(super) material: Option<external::TerrainLayers<'a>>,
    pub(super) surface: Option<&'a wgpu::TextureView>,
    pub(super) albedo: Option<&'a wgpu::TextureView>,
}

impl Passes<'_> {
    pub(super) fn bind(&self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_bind_group(0, self.group, &[]);
        self.bind_material(pass);
    }

    pub(super) fn bind_material(&self, pass: &mut wgpu::RenderPass<'_>) {
        if let Some(material) = self.material {
            material.bind(pass);
        }
    }

    pub(super) fn terrain_pass<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        surface: &wgpu::TextureView,
        albedo: Option<&wgpu::TextureView>,
        clear_surface: bool,
        clear_albedo: bool,
        timing: Option<&mut pack_timing::PassTiming>,
        name: &'static str,
    ) -> pack_timing::CountedPass<'e> {
        let writes = timing.and_then(|t| t.writes(name));
        let mut pass = surface_pass(
            encoder,
            self.world_view,
            surface,
            albedo,
            self.world_depth,
            clear_surface,
            clear_albedo,
            writes,
        );
        self.bind(&mut pass);
        pack_timing::CountedPass::plain(pass)
    }

    /// The occlusion test's pipeline draws into the world's colour alone.
    pub(super) fn plain_pass<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
    ) -> pack_timing::CountedPass<'e> {
        let mut pass = after_culling_pass(encoder, self.world_view, self.world_depth, true, None);
        self.bind(&mut pass);
        pack_timing::CountedPass::plain(pass)
    }

    pub(super) fn resume<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        timing: Option<&mut pack_timing::PassTiming>,
        name: &str,
    ) -> pack_timing::CountedPass<'e> {
        let mut pass = world_pass_after_culling(
            encoder,
            self.world_view,
            self.world_depth,
            self.keep_depth,
            timing,
            name,
            self.world_pixels,
        );
        self.bind(&mut pass);
        pass
    }

    pub(super) fn after_culling<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        timing: Option<&mut pack_timing::PassTiming>,
    ) -> pack_timing::CountedPass<'e> {
        let Some(surface) = self.surface else {
            return self.resume(encoder, timing, "World after culling");
        };
        self.terrain_pass(
            encoder,
            surface,
            self.albedo,
            false,
            false,
            timing,
            "World after culling",
        )
    }
}
