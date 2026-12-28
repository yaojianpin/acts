use crate::{
    ModelGraph, ModelInfo, Principal, Result, Workflow, query::Query, scheduler::Runtime,
    store::PageData, store::Store,
};
use serde_json::Value as JsonValue;
use std::sync::Arc;
use tracing::instrument;

/// `model:ls` — list deployed models.
pub(crate) const LS: &str = "model:ls";
/// `model:get` — read one deployed model.
pub(crate) const GET: &str = "model:get";
/// `model:graph` — read a deployed model's declared node graph.
pub(crate) const GRAPH: &str = "model:graph";
/// `model:deploy` — write a model (and its triggers) into the catalogue.
pub(crate) const DEPLOY: &str = "model:deploy";
/// `model:rm` — delete a model and its triggers.
pub(crate) const RM: &str = "model:rm";

#[derive(Clone)]
pub struct ModelExecutor {
    store: Arc<Store>,
    principal: Arc<Principal>,
}

impl ModelExecutor {
    pub(crate) fn new(
        store: &Arc<Store>,
        _runtime: &Arc<Runtime>,
        principal: &Arc<Principal>,
    ) -> Self {
        Self {
            store: store.clone(),
            principal: principal.clone(),
        }
    }

    #[instrument(skip(self, model, view), fields(id = %model.id, name = %model.name))]
    pub async fn deploy(&self, model: &Workflow, view: Option<&JsonValue>) -> Result<bool> {
        self.principal.check(DEPLOY)?;
        // The resource the model claims must be within the caller's grants:
        // a model without an `rn` is only deployable by an unrestricted
        // user.
        self.principal.check_rn(&model.rn)?;
        model.valid()?;

        // The model row and its trigger (`events`) rows are reconciled and
        // committed as one atomic batch inside `Store::deploy`.
        self.store.clone().deploy(model, view).await
    }

    #[instrument(skip(self, q))]
    pub async fn list(&self, q: &Query) -> Result<PageData<ModelInfo>> {
        self.principal.check(LS)?;
        super::list_infos(self.store.models(), q).await
    }

    #[instrument(skip(self), fields(id = %id))]
    pub async fn get(&self, id: &str, fmt: &str) -> Result<ModelInfo> {
        self.principal.check(GET)?;
        let m =
            self.store.clone().models().find(id).await?.ok_or_else(|| {
                crate::ActError::NotFound(format!("cannot find models by '{id}'"))
            })?;
        let mut model: ModelInfo = m.into();
        match fmt {
            "tree" => {
                let workflow = Workflow::from_yml(&model.data)?;
                model.data = workflow.tree_output();
            }
            "yaml" => {
                let workflow = Workflow::from_yml(&model.data)?;
                model.data = workflow.to_yml()?;
            }
            _ => {
                let workflow = Workflow::from_yml(&model.data)?;
                model.data = workflow.to_json()?;
            }
        }

        Ok(model)
    }

    /// The model's declared graph (`model:graph`): its declared nodes and
    /// kinds (workflow, branch, step — container inline acts included as the
    /// virtual wrappers the run graph carries), in declaration order and
    /// without run state. The node shape is the same `GraphNode` `proc:graph`
    /// answers, so a client draws a model's flow before or across runs.
    #[instrument(skip(self), fields(id = %id))]
    pub async fn graph(&self, id: &str) -> Result<ModelGraph> {
        self.principal.check(GRAPH)?;
        let m =
            self.store.models().find(id).await?.ok_or_else(|| {
                crate::ActError::NotFound(format!("cannot find models by '{id}'"))
            })?;
        let model: ModelInfo = m.into();
        crate::scheduler::model_graph(&model.workflow()?)
    }

    #[instrument(skip(self), fields(id = %id))]
    pub async fn rm(&self, id: &str) -> Result<bool> {
        self.principal.check(RM)?;
        // The model row and its trigger (`events`) rows are removed as one
        // atomic batch inside `Store::rm_model`.
        self.store.clone().rm_model(id).await
    }
}
