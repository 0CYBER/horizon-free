use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// A server pushes resource pack `pack`: set `choice` to skip it or to load
    /// it without its shaders. Client-side.
    pub(in crate::game) fn native_server_resource_pack_push(
        &mut self,
        pack: u128,
        url: &str,
        hash: &str,
        required: bool,
        prompt: Option<&str>,
        choice: &mut Option<mod_api::ServerPackChoice>,
    ) {
        self.fire_server_resource_pack_push(pack, url, hash, required, prompt, choice);
    }
}
