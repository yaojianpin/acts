//! The stored ui declarations: one row per named declaration a ui step's
//! `data` param can reference (see `crate::ui` and `doc/design/ui.md`).

use serde::{Deserialize, Serialize};

use crate::store::{DbCollectionIden, StoreIden};

/// One stored ui declaration. A declaration is data, not a runnable
/// package — it lives in its own collection on the same store (the ACL's
/// users do the same), so the package shape (`run_as`, `schema`, version
/// conflicts) is never borrowed for it. The provider that renders a step
/// resolves the row at request time; the `${{ }}` templates inside `data`
/// resolve then, against the act's scope.
#[derive(Default, Deserialize, Serialize, Debug, Clone)]
pub struct UiData {
    /// the id a ui step's params name (`{ "data": "<id>" }`)
    pub id: String,
    pub name: String,
    pub desc: String,
    /// the ui provider (dialect) the declaration belongs to — the
    /// registration name of the [`crate::ui::UiProvider`] that renders it
    /// (the `acts.ui.a2ui` package id for the shipped dialect); a provider
    /// refuses a stored row of another dialect
    pub provider: String,
    /// the resource the declaration belongs to (`None` = unrestricted): a
    /// model-class resource — only a run whose model `rn` the pattern
    /// covers may reference the row, and `ui:get`/`ui:rm`/re-publish are
    /// bound to callers whose resource scope covers it
    pub rn: Option<String>,
    /// the provider-native declaration (`components`/`envelopes`/...),
    /// JSON text
    pub data: String,
    pub create_time: i64,
    pub update_time: i64,
    pub timestamp: i64,
    pub v: i32,
}

impl DbCollectionIden for UiData {
    fn iden() -> String {
        StoreIden::UiData.as_ref().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The identity the collection keys rows under — its own namespace on
    /// the shared store, distinct from every other collection's prefix.
    #[test]
    fn ui_data_ids_under_its_own_prefix() {
        assert_eq!(UiData::iden(), "ui_datas");
        assert_ne!(UiData::iden(), crate::data::Package::iden());
    }
}
