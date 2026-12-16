//! The clientbound rewriter hook, alone in its module: a `[[native.mixin]]` copy of a replaceable
//! function takes its module's imports with it, so this one imports nothing a mod's copy can't
//! reach.

use std::sync::Arc;

/// What rewrites the play packets the server sends player `uuid`
/// (`horizon_protocol::connection::ClientboundRewriter`): nothing, in vanilla. A mod that shows each
/// player its own view of a level, or filters what players are sent, replaces this with a
/// `[[native.mixin]]`. Asked once as the player's connection enters play; the rewriter then runs on
/// that connection's network thread for every play packet it wants, and the packet goes out as it
/// leaves it.
#[horizon_mod_api_macros::replaceable]
pub fn clientbound_rewriter_for(
    uuid: u128,
) -> Option<Arc<dyn horizon_protocol::connection::ClientboundRewriter>> {
    let _ = uuid;
    None
}
