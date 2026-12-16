pub trait Hooks {
    /// The client pick action (`keyPickItem`, middle-click pick) is about to
    /// pick its target: `block` holds the aimed block position, or `entity`
    /// the aimed entity, never both. `stack` starts unset; on the integrated
    /// client a listener may set it to redirect what gets picked, while on a
    /// remote client the server decides the stack, so setting it has no
    /// effect there; an invalid stack write refuses the whole event
    /// write-back, as with other hooks. Replace `block` or `entity` to
    /// redirect the pick to another target: the final target must pass the
    /// vanilla pick reach and loaded checks, and an entity handle from an
    /// earlier level epoch is refused. Set `stack` to redirect what the
    /// integrated client picks. Clearing both targets, or returning
    /// `Flow::Cancel`, cancels the pick, stack or no stack.
    /// This fires before the clone-item hooks (`block_clone_item`,
    /// `clone_item_stack`) answer for the final target, so those still shape
    /// the stack a redirected block pick takes. Creative versus survival
    /// behaviour stays vanilla unless a listener redirects.
    #[notes = r#"## Client pick

`client_pick` runs with a ClientHost on the pick action, integrated and remote. The target fields name what vanilla aimed at; replacing them redirects, and the final target must pass the vanilla pick reach and loaded checks, with an entity handle from an earlier level epoch refused. A stack set on the integrated client replaces the picked stack outright. On a remote client the stack is decided by the server, so only target redirection and cancellation apply there, and an invalid stack write refuses the whole event write-back. Ordering: `client_pick` first, then `block_clone_item` and `clone_item_stack` for the final block target."#]
    #[hook(
        side = "client",
        contract = "cancel",
        out = "canceled",
        cancellable = true
    )]
    fn client_pick();
}
