//! The server and all resident regions share an immutable matcher for `text_allowed`.
//! Chat moderation is handled by server mods.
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
    /// Dedicated startup supplies one matcher for this hub and all its regions.
    pub fn set_word_list(&mut self, words: Option<horizon_server_files::chat_guard::WordList>) {
        self.chat_filter = None;
        self.word_list = words;
    }

    /// Compatibility entry for a host supplying the older guard. `None` turns off either source.
    pub fn set_chat_filter(&mut self, guard: Option<Box<dyn ChatGuard>>) {
        self.word_list = None;
        self.chat_filter = guard.map(|g| std::sync::Arc::new(std::sync::Mutex::new(g)));
    }

    /// Whether the filter holds a word of `text`: false without a filter.
    pub fn chat_filter_matches(&self, text: &str) -> bool {
        if let Some(guard) = &self.chat_filter {
            return locked(guard).matches(text);
        }
        self.word_list.as_ref().is_some_and(|matches| matches(text))
    }
}
