//! Vanilla's friends machinery without its screens: authlib's
//! `MinecraftServicesFriendsService` (`getFriends`, `updateFriends`,
//! `updateAttributes`, `updatePresence`), `RemoteFriendListUpdateHandler`'s worker and
//! state, `PlayerSocialManager`'s flags and block list (`UserApiService`'s
//! `getBlocklist`), and `PresenceHandler`'s posting.
//!
//! `title::poll_account` starts this the way `Minecraft`'s constructor does: the
//! account's `friendsPreferences` (`UserFlag.FRIENDS_ENABLED`,
//! `UserFlag.ACCEPT_FRIEND_INVITES`) decide whether the worker reads the lists, and
//! `startOnlineMode`'s block-list refresh runs once at the same point. No screen shows
//! them yet; the overlay and the Online options are later parts.
//!
//! The requests keep authlib's cache rules: `If-None-Match` with the last `ETag`, a 304
//! or an empty answer keeps the cached lists, `Retry-After` sets the poll interval, and
//! `getFriendData` waits out a ten-second cooldown between reads. The presence statuses
//! are `PresenceHandler.getPresenceStatus`'s, supplied by the client each tick.
mod blocklist;
mod list_updates;
mod manager;
mod model;
mod presence;
mod service;

pub use blocklist::cached_player_blocked;
use list_updates::Handler;
pub use list_updates::{State, set_foreground};
use manager::Manager;
pub use manager::{
    accept_incoming_friend_request, allow_friend_requests, blocked_players, chat_allowed,
    chat_friends_only, friend_list_state, friends, incoming_requests, init, is_blocked_player,
    is_friend, is_friend_list_enabled, outgoing_requests, refresh_block_list, remove_friend,
    send_friend_request, set_allow_friend_requests, set_chat_allowed, set_chat_friends_only,
    set_friend_list_enabled, update_friend_settings,
};
pub use model::{
    Friend, FriendData, Presence, PresenceStatus, ResultCode, parse_friends, parse_presence,
};

use presence::PresenceHandler;
pub use presence::{
    SharePresence, latest_presence, send_offline_presence, set_presence_status, set_share_presence,
    tick, try_update_presence,
};
use service::Service;
use std::sync::{Arc, Mutex, OnceLock};

struct Inner {
    service: Service,
    handler: Handler,
    presence: PresenceHandler,
    manager: Manager,
    share: SharePresence,
    started: bool,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            service: Service::default(),
            handler: Handler::default(),
            presence: PresenceHandler::default(),
            manager: Manager::default(),
            share: SharePresence::All,
            started: false,
        }
    }
}

fn inner() -> &'static Arc<Mutex<Inner>> {
    static INNER: OnceLock<Arc<Mutex<Inner>>> = OnceLock::new();
    INNER.get_or_init(|| Arc::new(Mutex::new(Inner::default())))
}

fn lock() -> std::sync::MutexGuard<'static, Inner> {
    inner().lock().unwrap_or_else(|e| e.into_inner())
}
