//! The `ui:publish` / `ui:get` / `ui:rm` executor: one stored ui
//! declaration is a model-class resource — the ACL grant on the action
//! (checked here, like in every executor) and the row's `rn` scope bind
//! the caller; the provider that owns the store (the ui plugin's) serves
//! the rows through its single `action` entry.

use crate::{
    Principal, Vars,
    export::actions::{Error, Ret, deny},
    scheduler::Runtime,
    ui::{UiAccess, covers_rn},
};
use std::sync::Arc;

/// The ui data store actions. One store per engine: the first registered
/// provider that claims it ([`crate::ui::UiProvider::owns_ui_data_store`])
/// serves the rows.
#[derive(Clone)]
pub struct UiDataExecutor {
    runtime: Arc<Runtime>,
    principal: Arc<Principal>,
}

impl UiDataExecutor {
    pub(crate) fn new(rt: &Arc<Runtime>, principal: &Arc<Principal>) -> Self {
        Self {
            runtime: rt.clone(),
            principal: principal.clone(),
        }
    }

    /// The row behind `id`, or the `NotFound` the provider answered. The
    /// read the `rn` authority checks stand on.
    async fn row(&self, principal: &Principal, options: &Vars) -> Ret {
        // a missing store is the engine's configuration: `Invalid`, the
        // kind `ActError::Config` maps to
        let access = UiAccess::new(self.runtime.store());
        access
            .action(principal, crate::acl::ACTION_UI_GET, options.clone())
            .await
    }

    /// The ui data store actions, dispatched uniformly: the grant on the
    /// action (again — one policy, enforced at each entry point), the row's
    /// `rn` bound to the caller's scope, and a claimed `rn` (`ui:publish`)
    /// likewise. What survives goes to the provider, whose reply is the
    /// wire payload.
    pub async fn action(&self, principal: &Principal, name: &str, options: Vars) -> Ret {
        self.principal.check(name).map_err(deny)?;
        let access = UiAccess::new(self.runtime.store());

        let id = options.get::<String>("id").unwrap_or_default();
        // the row's rn binds every operation: publish replaces it, get
        // reads it, rm removes it — all stand on the same row read. A
        // missing row is only acceptable for publish (it creates one);
        // get/rm answer the NotFound.
        let row = match self.row(principal, &options).await {
            Ok(row) => Some(row),
            Err(err) if name == crate::acl::ACTION_UI_PUBLISH => {
                let _ = err;
                None
            }
            Err(err) => return Err(err),
        };
        if let Some(row) = &row
            && let Some(rn) = row.get("rn").and_then(|rn| rn.as_str())
            && !covers_rn(principal, &Some(rn.to_string()))
        {
            return Err(Error::Denied(format!(
                "the ui data '{id}' belongs to the resource '{rn}', which caller '{}' \
                 does not cover",
                principal.subject()
            )));
        }
        // a claimed rn must be within the caller's own scope — the rule a
        // model deploy answers to
        if name == crate::acl::ACTION_UI_PUBLISH
            && let Some(rn) = options.get::<String>("rn")
            && !covers_rn(principal, &Some(rn.clone()))
        {
            return Err(Error::Denied(format!(
                "the ui data '{id}' claims the resource '{rn}', which caller '{}' \
                 does not cover",
                principal.subject()
            )));
        }

        access.action(principal, name, options).await
    }
}
