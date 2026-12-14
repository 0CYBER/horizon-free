//! The server's word list, shared: `text_allowed` asks it what the server's
//! [`ChatGuard`](horizon_server_files::chat_guard::ChatGuard) holds, and the
//! chat-guard mod itself (`horizon_chat_filter`) answers the rest of chat
//! filtering. A region handles its own players' chat on its own thread, so
//! the server's hub and every region's hub hold this one guard, not copies.
use super::Hub;
use horizon_server_files::chat_guard::ChatGuard;

/// The server's chat guard, shared by the server's hub and the hubs of its regions.
pub type SharedChatGuard = std::sync::Arc<std::sync::Mutex<Box<dyn ChatGuard>>>;

fn locked(guard: &SharedChatGuard) -> std::sync::MutexGuard<'_, Box<dyn ChatGuard>> {
    guard
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Hub {
    /// `server.toml`'s `[chat_filter]` (dedicated servers); `None` turns it off.
    pub fn set_chat_filter(&mut self, guard: Option<Box<dyn ChatGuard>>) {
        self.chat_filter = guard.map(|g| std::sync::Arc::new(std::sync::Mutex::new(g)));
    }

    /// Whether the filter holds a word of `text`: false without a filter.
    pub fn chat_filter_matches(&self, text: &str) -> bool {
        self.chat_filter
            .as_ref()
            .is_some_and(|g| locked(g).matches(text))
    }
}
