//! The effect capability: running a Func package's work inside the host's
//! `ApplyAction` operation.
//!
//! The capability is the trait (contract + request/response vocabulary) and
//! the kernel's own implementation in one module: a host with no runner
//! attached **defers** a step that declares a package (the act stays open, its
//! effect never reported as done); the kernel's own tests install
//! [`TestEffectRunner`] explicitly. The serving host has
//! [`PackageEffectRunner`] attached, which
//! executes the step's package for real and folds its outputs into the same
//! atomic commit that completes the execution. The effect runs before the
//! state commits, exactly like the legacy `exec` → persist ordering, but it
//! is **not** blindly re-run when that commit is lost: A1a turns the
//! operation `EffectUnknown`, and A1c lets only the executor's observation
//! decide it. The executor receives the stable [`EffectKey`] of the
//! operation, so a retry, replan or restart can present the same
//! idempotency token instead of a fresh random one.
//!
//! The runner drives the package through a *headless* scope: the acting
//! node's content, its data values and the run's env, with no
//! `Process` or node tree. Packages read the context they always read — the params
//! resolve through the same `fill_params` path — and nothing the headless
//! scope touches is durably written: outputs come back as values and land
//! in the aggregate through the operation's own plan.

use crate::{
    ActRunAs, Result, Vars,
    scheduler::shell::caps::Capability,
    scheduler::{
        DeferredAction, Runtime, ScopeSpec,
        shell::{Context, Scope, ScopeTask},
    },
    utils::consts,
};
use std::sync::Arc;

pub use crate::scheduler::EffectKey;

/// The definition an operation's act was started against.
///
/// The start operation pins it in the aggregate (`#def`); the effect runner
/// re-reads the stored definition and refuses to execute a different content.
/// Without that, replacing a package definition would silently change what an
/// in-flight run executes, and a `Func` act planned under one schema could run
/// another. An older run (started before the binding existed) carries none and
/// is allowed through.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DefinitionBinding {
    pub id: String,
    pub version: String,
    pub hash: String,
}

/// One package effect request: everything the runner needs besides the
/// engine handles it was built with.
pub struct EffectRequest {
    /// The variable space the headless scope sees (the acting execution's
    /// scope, the run's env and authority).
    pub scope: ScopeSpec,
    /// The step's `uses` package id.
    pub package: String,
    /// The definition this act was started against, when the start pinned one.
    pub binding: Option<DefinitionBinding>,
}

/// The act facts one `uses` step resolves to before it runs — the legacy
/// act's `run()` up to (not including) the package's own execution. The
/// message operation needs them for every `run_as` (the legacy act's Created
/// message carries the resolved params and its options); the effect operation needs
/// them for the package it executes (Func).
#[derive(Debug)]
pub struct ResolvedEffect {
    /// The step's resolved params (`task.params(ctx)`), the message's
    /// `params` input.
    pub params: serde_json::Value,
    /// The step's declared options, the message's `options` input.
    pub options: serde_json::Value,
    /// The definition the facts were resolved from; the start pins it and the
    /// effect re-checks it before executing.
    pub definition: Option<DefinitionBinding>,
}

/// What one package effect left behind: the values the host folds into the
/// same atomic commit that completes the execution.
#[derive(Clone, Debug)]
pub struct EffectOutcome {
    /// The package's returned outputs — the only way a package changes the
    /// run's variables. The host writes them to the acting scope.
    pub(crate) outputs: Option<Vars>,
    /// The client decision a package deferred to its own operation's commit
    /// (`Context::defer_action`, the `acts.core.action` effect): the host
    /// plans it exactly like a durable client decision, in that same commit.
    pub(crate) decision: Option<DeferredAction>,
}

impl EffectOutcome {
    pub fn empty() -> Self {
        Self {
            outputs: None,
            decision: None,
        }
    }

    /// A manually reconciled applied effect: the operator proved the external
    /// work happened, but the package's returned values were not captured.
    /// Only the declared outputs can be supplied.
    pub fn from_outputs(outputs: Vars) -> Self {
        Self {
            outputs: Some(outputs),
            decision: None,
        }
    }
}

/// What an executor can prove about one effect key (A1c).
///
/// The observation is the executor's own durable fact, not the aggregate's:
/// the host asks it when an `EffectUnknown` operation is recovered and only
/// lets the proof decide the operation's fate. `Unknown` (the default for an
/// executor that does not keep observations) is always safe — it leaves the
/// operation for manual reconciliation.
// `Failed`/`NotApplied` are the executor-facing vocabulary: an attached
// runner (in-tree or an embedder's) is the only constructor, and the default
// `observe` answers `Unknown`. The host consumes all four variants, so the
// lint would flag a vocabulary that is used by construction.
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub enum EffectObservation {
    /// The effect ran and produced this outcome; recovery re-plans it without
    /// running it again.
    Applied(EffectOutcome),
    /// The effect ran and failed with this message; recovery takes the
    /// failure path without running it again.
    Failed(String),
    /// The executor can prove the effect did not run.
    NotApplied,
    /// The executor cannot prove either way.
    Unknown,
}

/// Runs one package effect. The host's serving assembly installs an
/// implementation; without one the host auto-completes (the shadow contract).
#[async_trait::async_trait]
pub trait EffectRunner: Capability {
    /// Resolve the step's package facts — the legacy act's `run()` before the
    /// `run_as` match. Every `run_as` goes through here at task start, exactly
    /// like the legacy engine: a schema violation fails the act whether it
    /// runs a package or waits for a client. A runner that has no package
    /// registry answers `None` (no facts to pin); the start then keeps the
    /// declared params, as it does for a step with no runner attached.
    async fn resolve(&self, request: &EffectRequest) -> Result<Option<ResolvedEffect>>;

    /// The package's work: a Func package executes (an Irq/Msg package has
    /// none). The outcome carries the values to fold into the operation's commit.
    ///
    /// `key` is the stable identity of this effect (see [`EffectKey`]); an
    /// executor that forwards it to an external system gets the same token on
    /// every retry, replan and restart. Reusing a key is the executor's
    /// deduplication contract, not a new one: the host never mints a second
    /// key for one operation.
    async fn run(&self, request: EffectRequest, key: EffectKey) -> Result<EffectOutcome>;

    /// Whether executing this effect twice under the same key is provably
    /// harmless. Only such an effect may be re-queued after an executor
    /// observation proves it did not run. The default is "not provable".
    fn idempotent(&self, _request: &EffectRequest) -> bool {
        false
    }

    /// Whether the package's work runs even though the act waits for an
    /// external answer (`auto == "0"`). A waiting act normally executes
    /// nothing — an `Irq` waits for its client — but a subflow's act must
    /// start the child before it waits for the child's return. The default
    /// is "no"; the package runner answers from the package's `run_as`.
    fn executes_while_waiting(&self, _package: &str) -> bool {
        false
    }

    /// The package's run-bound kind — the import-time `run_as` decision the
    /// auto and msg maps were built from. A pushed act is not in those maps
    /// (the model is immutable), so its push derives the decisions from here
    /// at push time. `None` for an unregistered package, the `Irq` default.
    fn run_as(&self, _package: &str) -> Option<ActRunAs> {
        None
    }

    /// The executor's own observation for `key`. A runner that does not keep
    /// one answers [`EffectObservation::Unknown`], which keeps the operation in
    /// manual reconciliation.
    async fn observe(&self, _key: &EffectKey) -> Result<EffectObservation> {
        Ok(EffectObservation::Unknown)
    }
}

/// Runs real packages through the engine's registry and a headless scope.
pub(crate) struct PackageEffectRunner {
    runtime: Arc<Runtime>,
}

impl PackageEffectRunner {
    pub(crate) fn new(runtime: Arc<Runtime>) -> Self {
        Self { runtime }
    }

    /// The binding an operation records for this definition.
    fn binding_of(
        definition: &crate::scheduler::shell::validation::CachedPackage,
    ) -> DefinitionBinding {
        DefinitionBinding {
            id: definition.id().to_string(),
            version: definition.version().to_string(),
            hash: definition.content_hash().to_string(),
        }
    }

    /// Refuse to execute a definition whose content moved since the act
    /// started. An act with no binding predates the binding (an upgraded
    /// database) and is allowed; a stored row with no hash cannot prove
    /// either way and is allowed with the same reasoning.
    fn check_binding(
        request: &EffectRequest,
        definition: &crate::scheduler::shell::validation::CachedPackage,
    ) -> Result<()> {
        let Some(bound) = &request.binding else {
            return Ok(());
        };
        if definition.content_hash().is_empty() {
            return Ok(());
        }
        if bound.hash != definition.content_hash() {
            return Err(crate::ActError::Package(format!(
                "package '{}' changed since the act started (bound version '{}' hash {}, stored version '{}' hash {}); redeploy the run",
                request.package,
                bound.version,
                bound.hash,
                definition.version(),
                definition.content_hash()
            )));
        }
        Ok(())
    }

    /// The headless scope the legacy run evaluated in: a bare in-memory
    /// process over the declaring model with one task on the acting node (see
    /// [`super::scope`]). The run's caller authority travels with it, so the
    /// seal below fetches secure variables only under the provider context its
    /// starter carries; the run's own directory (`<workdir>/<pid>`) and the
    /// workflow's declared env are seeded, so `$env.WORK_DIR` and `$env.X`
    /// answer read-only values.
    fn headless(&self, request: &EffectRequest) -> Result<(Arc<Scope>, Arc<ScopeTask>, Context)> {
        crate::scheduler::shell::scope::headless_scope(&self.runtime, &request.scope)
    }
}

impl Capability for PackageEffectRunner {
    fn key(&self) -> &str {
        "kernel.effect"
    }
}

#[async_trait::async_trait]
impl EffectRunner for PackageEffectRunner {
    async fn resolve(&self, request: &EffectRequest) -> Result<Option<ResolvedEffect>> {
        let definition = self.runtime.package_definition(&request.package).await?;
        Self::check_binding(request, &definition)?;
        // The legacy task init path: seed the task's own vars and seal the
        // snapshot data its target declares, under the owner's authority. A
        // seal error — a denied scope, a missing required param under
        // `on_missing = error` — fails the effect, exactly where the legacy
        // run would fail the task.
        let (_, task, ctx) = self.headless(request)?;
        ctx.prepare().await?;
        let params = task.params(&ctx);
        definition.validate(&params)?;
        let params = match self.runtime.package().get(definition.id()) {
            Some(_) => {
                let package = self
                    .runtime
                    .package()
                    .create(definition.id(), self.runtime.config())?;
                package.prepare_params(&ctx, params).await?
            }
            // A published-only `Irq`/`Msg` package is executed by the client:
            // there is no local instance, so the request carries the declared
            // params (the legacy contract for a definition published without
            // an implementation). A `Func` package executes **here**, so a
            // missing runtime instance is a deployment error — the act fails
            // at start instead of running later with unprepared params.
            None if definition.run_as() != ActRunAs::Func => params,
            None => {
                return Err(crate::ActError::Package(format!(
                    "func package '{}' is published but has no runtime instance",
                    definition.id()
                )));
            }
        };
        Ok(Some(ResolvedEffect {
            params,
            options: serde_json::to_value(task.options()).unwrap_or(serde_json::Value::Null),
            definition: Some(Self::binding_of(&definition)),
        }))
    }

    async fn run(&self, request: EffectRequest, key: EffectKey) -> Result<EffectOutcome> {
        let definition = self.runtime.package_definition(&request.package).await?;
        Self::check_binding(&request, &definition)?;
        // Every `run_as` prepares the act's scope first — the legacy act's own
        // `run()`: seed its vars and seal the snapshot data its target
        // declares, under the run's authority. A resolution failure (a denied
        // scope, a missing required param under `on_missing = error`) fails
        // the act *here*, which is the operation the start operation deferred it to; the
        // legacy engine prepared before it dispatched on `run_as` too, so an
        // Irq act whose seal is refused failed instead of waiting forever.
        let (process, task, ctx) = self.headless(&request)?;
        // The stable effect identity travels into the package's own process
        // env under a private key: `Context::effect_key` answers it and the
        // read-only `$env` never exposes a private key, so it never becomes
        // durable run data.
        process.with_env_mut(|env| env.set(consts::EFFECT_KEY, key.wire()));
        ctx.prepare().await?;
        if definition.run_as() != ActRunAs::Func {
            // The package itself only executes for Func: Irq waits for the
            // client and Msg only emits, so neither folds anything into the
            // completion.
            return Ok(EffectOutcome::empty());
        }

        // Params resolve through the same fill path the legacy run uses.
        let params = task.params(&ctx);
        definition.validate(&params)?;

        let package = self
            .runtime
            .package()
            .create(definition.id(), self.runtime.config())?;
        let params = package.prepare_params(&ctx, params).await?;
        // A package that panics is a failed act, not a dead engine: the panic
        // is contained here and reported through the ordinary package-error
        // path (the execution `Failed`, its error walk carries it), exactly
        // where the legacy engine reported a panicking `run`.
        let outputs =
            match crate::scheduler::shell::errors::CatchPanic::new(package.execute(&ctx, &params))
                .await
            {
                Ok(outputs) => outputs?,
                Err(payload) => {
                    return Err(crate::ActError::Package(format!(
                        "package '{}' panicked: {}",
                        definition.id(),
                        crate::scheduler::shell::errors::panic_message(&payload)
                    )));
                }
            };

        // The write-back: only the outputs the package returned. They fold
        // into the operation's atomic commit, so a crash before the commit
        // re-runs the package with the same pre-state (the legacy `exec` →
        // persist ordering). A decision the package deferred on this context
        // rides the same commit (see `EffectOutcome::decision`).
        Ok(EffectOutcome {
            outputs,
            decision: ctx.take_deferred_action(),
        })
    }

    fn idempotent(&self, request: &EffectRequest) -> bool {
        // The declaration is the package registration's, next to its
        // `run_as`: a package opts in only when executing it twice with the
        // same key is provably harmless.
        self.runtime
            .package()
            .get(&request.package)
            .is_some_and(|register| (register.idempotent)())
    }

    fn executes_while_waiting(&self, package: &str) -> bool {
        // A `Func` package is the kernel's executing kind. Only a waiting
        // `Func` package (the subflow) reaches this question: the start
        // operation runs the effect and leaves the act waiting for the return
        // that completes it.
        self.runtime
            .package()
            .get(package)
            .is_some_and(|register| (register.meta)().run_as == ActRunAs::Func)
    }

    fn run_as(&self, package: &str) -> Option<crate::ActRunAs> {
        self.runtime
            .package()
            .get(package)
            .map(|register| (register.meta)().run_as)
    }
}

/// The kernel test host's effect runner: it resolves no package facts and
/// executes no package work. A test that drives a package step gets the old
/// "nothing to run" completion **explicitly installed** (`Workers::new`), so
/// the serving path can never acquire that behaviour by leaving the slot
/// empty.
#[cfg(test)]
pub(crate) struct TestEffectRunner;

#[cfg(test)]
impl Capability for TestEffectRunner {
    fn key(&self) -> &str {
        "test.effect"
    }
}

#[cfg(test)]
#[async_trait::async_trait]
impl EffectRunner for TestEffectRunner {
    async fn resolve(&self, _request: &EffectRequest) -> Result<Option<ResolvedEffect>> {
        // No registry, no facts: the start keeps the declared params.
        Ok(None)
    }

    async fn run(&self, _request: EffectRequest, _key: EffectKey) -> Result<EffectOutcome> {
        Ok(EffectOutcome::empty())
    }
}

/// Turns package outputs into aggregate variable writes (the aggregate's
/// string-valued representation). The caller scopes them to the acting
/// execution.
pub(crate) fn outputs_as_writes(outputs: &Vars) -> Vec<(String, String)> {
    outputs
        .iter()
        .map(|(name, value)| (name.clone(), value.to_string()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The output projection is the aggregate's variable representation:
    /// JSON-encoded values on the acting scope.
    #[test]
    fn outputs_project_as_json_strings() {
        let outputs = Vars::new().with("k1", "v1").with("n", 2);
        let writes = outputs_as_writes(&outputs);
        assert_eq!(writes.len(), 2);
        assert!(writes.contains(&("k1".to_string(), "\"v1\"".to_string())));
        assert!(writes.contains(&("n".to_string(), "2".to_string())));
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::scheduler::core::model::operation::OperationId;
    use crate::scheduler::core::model::task_graph::TaskId;
    use crate::store::MemoryStore;
    use crate::{Config, model::Workflow};

    fn runtime() -> Arc<Runtime> {
        Runtime::new(&Config::default(), Some(Arc::new(MemoryStore::new()))).unwrap()
    }

    fn request(package: &str) -> EffectRequest {
        EffectRequest {
            scope: crate::scheduler::shell::scope::ScopeSpec {
                process_id: "p-effect".into(),
                node: "s1".into(),
                task_id: TaskId::new("s1", 0).unwrap(),
                model: Workflow::new().with_step(|step| step.with_id("s1")),
                pushed: None,
                vars: Vec::new(),
                snapshot: None,
                env: Vec::new(),
                owner: crate::ScopePolicy::deny_all(),
                task_owner: None,
            },
            package: package.into(),
            binding: None,
        }
    }

    /// The declared idempotency is read from the registration, and an
    /// unregistered package is not provably idempotent.
    #[tokio::test]
    async fn the_package_idempotency_is_the_registration_declaration() {
        let runner = PackageEffectRunner::new(runtime());
        runner.runtime.package().register(
            "idem",
            &crate::package::ActPackageRegister {
                meta: || panic!("unused"),
                create: |_| panic!("unused"),
                idempotent: || true,
            },
        );
        runner.runtime.package().register(
            "plain",
            &crate::package::ActPackageRegister {
                meta: || panic!("unused"),
                create: |_| panic!("unused"),
                idempotent: || false,
            },
        );
        assert!(runner.idempotent(&request("idem")));
        assert!(!runner.idempotent(&request("plain")));
        assert!(!runner.idempotent(&request("missing")));
    }

    /// The run pins the definition it started against: an effect refuses a
    /// definition whose content changed under it, and pins the stored hash
    /// when the binding matches.
    #[tokio::test]
    async fn an_effect_refuses_a_definition_changed_since_the_start() {
        let runtime = runtime();
        let row = crate::data::Package {
            id: "bound".into(),
            name: "bound".into(),
            version: "1.0".into(),
            schema: "{}".into(),
            ..Default::default()
        };
        runtime.store().publish(&row).await.unwrap();
        let hash = crate::store::Store::package_hash(&row);
        let runner = PackageEffectRunner::new(runtime);

        let mut stale = request("bound");
        stale.binding = Some(DefinitionBinding {
            id: "bound".into(),
            version: "1.0".into(),
            hash: "stale".into(),
        });
        let error = runner.resolve(&stale).await.unwrap_err();
        assert!(
            error.to_string().contains("changed since the act started"),
            "the refusal names the change: {error}"
        );

        let mut bound = request("bound");
        bound.binding = Some(DefinitionBinding {
            id: "bound".into(),
            version: "1.0".into(),
            hash: hash.clone(),
        });
        let resolved = runner.resolve(&bound).await.unwrap().expect("facts");
        assert_eq!(
            resolved.definition.expect("the resolved binding").hash,
            hash,
            "the facts carry the definition the run is bound to"
        );
    }

    /// A runner that declares nothing is not idempotent and cannot observe
    /// anything: both defaults keep the operation safe.
    #[tokio::test]
    async fn the_runner_defaults_are_conservative() {
        struct Bare;

        impl Capability for Bare {
            fn key(&self) -> &str {
                "test.effect"
            }
        }

        #[async_trait::async_trait]
        impl EffectRunner for Bare {
            async fn resolve(&self, _request: &EffectRequest) -> Result<Option<ResolvedEffect>> {
                Ok(Some(ResolvedEffect {
                    params: serde_json::Value::Null,
                    options: serde_json::Value::Null,
                    definition: None,
                }))
            }

            async fn run(&self, _request: EffectRequest, _key: EffectKey) -> Result<EffectOutcome> {
                Ok(EffectOutcome::empty())
            }
        }

        let request = request("any");
        assert!(!Bare.idempotent(&request));
        let operation = OperationId {
            process_id: "p".into(),
            task: TaskId::new("s1", 0).unwrap(),
            sequence: 0,
        };
        assert!(matches!(
            Bare.observe(&EffectKey::of(&operation)).await.unwrap(),
            EffectObservation::Unknown
        ));
    }
}
