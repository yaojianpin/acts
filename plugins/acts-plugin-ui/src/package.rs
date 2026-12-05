//! The `acts.ui.a2ui` package — the catalog face of the a2ui provider.
//!
//! A `Step.ui` declaration names no parser: the kernel hands it to the
//! provider registered under the package's id, and this crate registers
//! [`A2uiPackage`] (the catalog entry a workflow author picks) and the
//! [`A2uiProvider`](crate::A2uiProvider) under that one name
//! ([`PACKAGE_ID`]). The package a client lists (`pack:*`) and the parser
//! the declaration reaches cannot drift apart — they are the same
//! registration.
//!
//! The package *is* the act: a step that declares `ui` runs it as its
//! `uses` package (`run_as: Irq` parks the act), which is also how the
//! kernel picks the parser — the provider a declaration reaches is the
//! provider registered under the step's `uses` id. Its definition exists so
//! the editor lists the dialect (the `resources` below carry a
//! provider-native declaration, §2.1 of `doc/design/ui.md`; the definition
//! schema itself validates the step's params, which are empty — the
//! declaration rides `Step.ui`).

use crate::PACKAGE_ID;
use acts::{
    ActPackage, ActPackageCatalog, ActPackageDefinition, ActResource, ActRunAs, Config, Result,
};
use serde_json::json;

/// The a2ui declaration package: id [`PACKAGE_ID`], catalog
/// [`ActPackageCatalog::Ui`].
#[derive(Clone, Debug, Default)]
pub struct A2uiPackage;

#[async_trait::async_trait]
impl ActPackage for A2uiPackage {
    fn new(_config: &Config) -> Result<Self> {
        Ok(Self)
    }

    fn definition() -> ActPackageDefinition {
        ActPackageDefinition {
            id: PACKAGE_ID,
            name: "A2UI",
            desc: "declared UI for a human act in the a2ui v1.0 dialect: structure in `components`, data in `dataModel`, engine-side sources in `dataSource` — rendered as the createSurface → updateComponents → updateDataModel envelope stream, closed with deleteSurface",
            icon: "icon-ui-a2ui",
            doc: "https://a2ui.org/specification/v1.0-a2ui/",
            version: "1.0.0",
            // The schema validates the step's **params**: either empty (the
            // declaration rides `Step.ui`, the compatible way) or a `data`
            // id naming a declaration in the plugin's ui data store
            // (the `ui:publish` action). The provider validates the
            // declaration itself at render (spec checklist §4.2). This
            // definition's `resources` carry a ready-made declaration.
            schema: json!({
                "type": ["object", "null"],
                "title": "Parameters",
                "description": "Either empty (the declared UI lives in `Step.ui`) or { \"data\": \"<id>\" } naming a declaration in the plugin's ui data store",
                "properties": {
                    "data": {
                        "type": "string",
                        "description": "id of a declaration stored in the engine's ui data store (the plugin publishes its seeds there)"
                    }
                },
                "default": {}
            }),
            options: None,
            run_as: ActRunAs::Irq,
            resources: vec![ActResource {
                name: "Expense approval surface".to_string(),
                desc: "a minimal declared UI: a bound amount, a remark field and an approve button"
                    .to_string(),
                value: json!({
                    "sendDataModel": true,
                    "dataModel": { "amount": "${{ amount }}", "remark": "" },
                    "components": [
                        { "id": "root", "component": "Column", "children": ["amount_text", "remark_field", "btns"] },
                        { "id": "amount_text", "component": "Text", "data": { "@path": "/amount" } },
                        { "id": "remark_field", "component": "TextField", "label": "remark", "value": { "@path": "/remark" } },
                        { "id": "btns", "component": "Row", "children": ["btn_ok"] },
                        { "id": "btn_ok", "component": "Button", "variant": "primary",
                          "action": { "event": { "name": "approve",
                                                 "context": { "decision": "approve", "remark": { "@path": "/remark" } } } } }
                    ]
                }),
            }],
            catalog: ActPackageCatalog::Ui,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The linkage the design rests on: the catalog entry's id is the name
    /// the kernel routes an un-routed declaration to, so the package a
    /// client sees and the parser that answers it are the same name.
    #[test]
    fn the_package_id_is_the_kernel_routing_default() {
        let _ = <A2uiPackage as ActPackage>::new(&Config::default()).unwrap();
        let definition = A2uiPackage::definition();
        assert_eq!(definition.id, PACKAGE_ID);
        assert_eq!(definition.catalog, ActPackageCatalog::Ui);
    }
}
