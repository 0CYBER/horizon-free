use super::*;

impl Game<'_> {
    /// Notify the owner of the changed key after its holder is readable.
    pub(in crate::game) fn native_attachment_changed(
        &mut self,
        holder: mod_api::Holder,
        namespace: &str,
        name: &str,
        mod_id: &str,
    ) {
        self.fire_attachment_changed(holder, namespace, name, mod_id);
    }
}
