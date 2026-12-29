//! The host boundary for library services. An extension proxy forwards the call
//! so even a retained handle uses the current host and its current session.
use crate::*;

// hidden: typed service keys and the generated proxy provide the mod-facing API.
#[doc(hidden)]
#[horizon_mod_api_macros::host_area]
pub trait ModServicesServerHost {
    /// Recover this server's scoped state in the declaring native binary or wasm group.
    #[access(WorldOnly)]
    fn scoped_server_state(&mut self, name: &str) -> Option<OwnProvider>;
    /// Resolve a declared server service by name and Wire identity.
    #[access(WorldOnly)]
    fn resolve_mod_service(&self, name: &str, identity: u64) -> Option<ServerServiceRef>;
    /// Invoke an extension method while the service's server session is live.
    #[access(WorldOnly)]
    fn invoke_mod_service(
        &mut self,
        service: ServerServiceRef,
        method: u32,
        args: &[u8],
    ) -> Option<Vec<u8>>;
}
