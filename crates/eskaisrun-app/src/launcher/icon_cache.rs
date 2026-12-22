use std::collections::{HashMap, VecDeque};

use rune::Pixels;

/// Small LRU cache for decoded application icons.
pub(crate) struct IconCache {
    entries: HashMap<String, Pixels>,
    order: VecDeque<String>,
    capacity: usize,
}

impl IconCache {
    pub(super) fn new(capacity: usize) -> Self {
        Self { entries: HashMap::new(), order: VecDeque::new(), capacity }
    }

    pub(crate) fn get(&self, item_id: &str) -> Option<&Pixels> {
        self.entries.get(item_id)
    }

    /// Mark an icon as recently used. Returns whether it is cached.
    pub(super) fn touch(&mut self, item_id: &str) -> bool {
        if !self.entries.contains_key(item_id) {
            return false;
        }
        self.order.retain(|current| current != item_id);
        self.order.push_back(item_id.to_owned());
        true
    }

    pub(super) fn insert(&mut self, item_id: String, image: Pixels) {
        self.order.retain(|current| current != &item_id);
        self.entries.insert(item_id.clone(), image);
        self.order.push_back(item_id);
        while self.entries.len() > self.capacity {
            if let Some(evicted) = self.order.pop_front() {
                self.entries.remove(&evicted);
            }
        }
    }
}
