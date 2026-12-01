//! The registry of `snap` variable providers (see [`crate::snapshot`]):
//! the in-memory copy of the persisted `snap` collection.

use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::Arc;

use crate::ShareLock;
use crate::snapshot::SnapProvider;

/// Registry of secure-variable providers. One entry per provider identity;
/// the registration carries the variable names it answers and the hashed
/// secret that guards updates and removal. Values are never stored here.
pub(crate) struct SnapRegistry {
    providers: ShareLock<HashMap<String, SnapProvider>>,
}

impl SnapRegistry {
    pub(crate) fn new() -> Self {
        Self {
            providers: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.providers.read().len()
    }

    /// Replace or insert one provider registration.
    pub(crate) fn insert(&self, provider: SnapProvider) {
        self.providers
            .write()
            .insert(provider.provider.clone(), provider);
    }

    /// Drop one registration and answer the row that was removed.
    pub(crate) fn remove(&self, provider: &str) -> Option<SnapProvider> {
        self.providers.write().remove(provider)
    }

    /// The registration of `provider`, if any.
    pub(crate) fn get(&self, provider: &str) -> Option<SnapProvider> {
        self.providers.read().get(provider).cloned()
    }

    /// Every registration, ordered by provider identity.
    pub(crate) fn list(&self) -> Vec<SnapProvider> {
        let mut rows: Vec<_> = self.providers.read().values().cloned().collect();
        rows.sort_by(|a, b| a.provider.cmp(&b.provider));
        rows
    }
}
