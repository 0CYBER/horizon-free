//! Disk measurements for the Versions page in both launcher styles.
use std::sync::Arc;

#[derive(Default)]
pub(super) struct VersionSizes {
    /// Each scan owns a distinct allocation, even after returning to the same tags.
    request: Arc<[String]>,
    writes: u64,
    rows: Vec<(String, u64)>,
    /// A file shared by several versions counts only once in the backend's total.
    pub(super) total: u64,
}

impl VersionSizes {
    pub(super) fn invalidate(&mut self) -> bool {
        if self.request.is_empty() {
            return false;
        }
        *self = Self {
            writes: self.writes,
            ..Self::default()
        };
        true
    }

    /// A data file can finish after the Versions page has already measured its folder.
    pub(super) fn observe_writes(&mut self, writes: u64) -> bool {
        if self.writes == writes {
            return false;
        }
        self.writes = writes;
        self.invalidate()
    }

    pub(super) fn request(&mut self, installed: &[String]) -> Option<Arc<[String]>> {
        if self.request.as_ref() == installed {
            return None;
        }
        self.request = Arc::from(installed);
        self.rows.clear();
        self.total = 0;
        (!installed.is_empty()).then(|| Arc::clone(&self.request))
    }

    pub(super) fn finish(&mut self, request: &Arc<[String]>, rows: Vec<(String, u64)>, total: u64) {
        if !Arc::ptr_eq(&self.request, request) {
            return;
        }
        if rows.iter().map(|(tag, _)| tag).eq(request.iter()) {
            self.rows = rows;
            self.total = total;
        }
    }

    pub(super) fn size(&self, tag: &str) -> Option<u64> {
        self.rows.iter().find(|(t, _)| t == tag).map(|(_, n)| *n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disk_measurement_of_an_earlier_installed_list_is_dropped() {
        let mut disk = VersionSizes::default();
        let both = disk.request(&["a".into(), "b".into()]).unwrap();
        let one = disk.request(&["a".into()]).unwrap();
        disk.finish(&both, vec![("a".into(), 5), ("b".into(), 9)], 14);
        disk.finish(&one, vec![("a".into(), 5), ("b".into(), 9)], 14);
        assert_eq!(disk.size("a"), None);
        disk.finish(&one, vec![("a".into(), 7)], 7);
        assert_eq!(disk.size("a"), Some(7));
        assert!(disk.request(&[]).is_none());
        disk.finish(&one, vec![("a".into(), 7)], 7);
        assert_eq!(disk.size("a"), None);
        assert_eq!(disk.total, 0);
    }

    #[test]
    fn returning_to_the_same_versions_keeps_the_latest_sizes_and_shared_total() {
        let mut disk = VersionSizes::default();
        let tags = ["a".into(), "b".into()];
        let first = disk.request(&tags).unwrap();
        let other = disk.request(&["c".into()]).unwrap();
        disk.finish(&other, vec![("c".into(), 19)], 19);
        let last = disk.request(&tags).unwrap();
        assert_eq!(disk.total, 0);
        assert_eq!(disk.size("c"), None);
        assert!(disk.request(&tags).is_none());

        // Both versions include 10 shared bytes.
        disk.finish(&last, vec![("a".into(), 37), ("b".into(), 15)], 42);
        disk.finish(&first, vec![("a".into(), 6), ("b".into(), 9)], 15);
        assert_eq!(disk.size("a"), Some(37));
        assert_eq!(disk.size("b"), Some(15));
        assert_eq!(disk.total, 42);
    }

    #[test]
    fn changing_files_without_changing_tags_retires_the_scan() {
        let mut disk = VersionSizes::default();
        let tags = ["a".into()];
        let before = disk.request(&tags).unwrap();
        assert!(disk.observe_writes(1));
        let after = disk.request(&tags).unwrap();
        assert!(!disk.observe_writes(1));
        assert!(disk.request(&tags).is_none());
        disk.finish(&before, vec![("a".into(), 6)], 6);
        assert_eq!(disk.size("a"), None);
        disk.finish(&after, vec![("a".into(), 37)], 37);
        assert_eq!(disk.size("a"), Some(37));
    }
}
