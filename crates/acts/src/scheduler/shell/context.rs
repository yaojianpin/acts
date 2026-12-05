use crate::{
    ActError, Executor, Result, Vars,
    scheduler::{
        Runtime,
        shell::{Scope, ScopeTask},
    },
    utils::consts,
};

use parking_lot::RwLock;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tracing::debug;

tokio::task_local! {
    static CONTEXT: Context;
}

/// The client decision a package deferred to its own operation's commit (the
/// `acts.core.action` effect): the operation plans it exactly like a durable
/// client decision, in the same atomic commit — never as a concurrent command
/// the effect's own commit would lose to.
#[derive(Clone, Debug)]
pub(crate) struct DeferredAction {
    pub(crate) action: crate::event::EventAction,
    pub(crate) options: Vars,
}

pub struct Context {
    pub runtime: Arc<Runtime>,
    pub executor: Arc<Executor>,
    pub proc: Arc<Scope>,
    task: RwLock<Arc<ScopeTask>>,
    /// The decision slot a package defers a client command into. Only a
    /// headless context (the effect/predicate seams) carries one: there the
    /// caller is an operation, and a decision issued from inside it must ride
    /// that operation's commit. `None` for every other context, where
    /// `defer_action` answers `false` and the package issues the command
    /// itself.
    deferral: Option<Arc<RwLock<Option<DeferredAction>>>>,
}

impl Clone for Context {
    fn clone(&self) -> Self {
        Context {
            runtime: self.runtime.clone(),
            executor: self.executor.clone(),
            proc: self.proc.clone(),
            task: RwLock::new(self.task.read().clone()),
            deferral: self.deferral.clone(),
        }
    }
}

impl std::fmt::Debug for Context {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Context")
            .field("pid", &self.proc.id())
            .field("tid", &self.task().id)
            .finish()
    }
}

impl Context {
    fn init_vars(&self, task: &Arc<ScopeTask>) {
        let inputs = task.declared_inputs(self);
        debug!(inputs = %inputs, "init vars");

        // set the inputs to task's data
        self.task().set_data_with(|data| {
            for (k, v) in inputs.iter() {
                data.set(k, v.clone());
            }
        });
    }

    /// The headless context: the scope and task the effect/predicate seams
    /// built from a [`ScopeSpec`](super::scope::ScopeSpec). It runs under an
    /// operation, so a package may defer a client decision to that operation's
    /// own commit ([`Self::defer_action`]).
    pub(crate) fn headless(runtime: Arc<Runtime>, proc: Arc<Scope>, task: Arc<ScopeTask>) -> Self {
        Self {
            deferral: Some(Arc::new(RwLock::new(None))),
            ..Self::from_scope(runtime, proc, task)
        }
    }

    /// The context over already-built carriers.
    pub(crate) fn from_scope(
        runtime: Arc<Runtime>,
        proc: Arc<Scope>,
        task: Arc<ScopeTask>,
    ) -> Self {
        Context {
            executor: Arc::new(Executor::engine(&runtime)),
            runtime,
            proc,
            task: RwLock::new(task),
            deferral: None,
        }
    }

    pub fn scope<T, F: Fn() -> T>(ctx: &Context, f: F) -> T {
        // This is only an "is a scheduler context active?" probe; cloning the
        // context here would copy all scoped vars on every nested evaluation.
        if CONTEXT.try_with(|_| ()).is_ok() {
            f()
        } else {
            CONTEXT.sync_scope(ctx.clone(), f)
        }
    }

    /// Access the active scheduler context without cloning it.
    pub fn try_with_current<T, F: FnOnce(&Context) -> T>(f: F) -> Result<T> {
        CONTEXT
            .try_with(f)
            .map_err(|e| ActError::Runtime(e.to_string()))
    }

    pub fn with<T, F: Fn(&Context) -> T>(f: F) -> T {
        CONTEXT.with(|ctx| f(ctx))
    }

    pub fn task(&self) -> Arc<ScopeTask> {
        self.task.read().clone()
    }

    /// The resolved secure-variable value of this run, read from the snap
    /// cache. `None` when the acting execution's authority (its own sealed
    /// policy, else the run owner's) names no provider or the entry has
    /// expired; the next prepare re-resolves it.
    #[cfg(feature = "snap")]
    pub(crate) fn snap_var(&self, name: &str) -> Option<Vars> {
        crate::snap::direct_value(self, &self.proc.acting_scope(), name)
    }

    /// The stable idempotency key of the effect this call is executing, when
    /// the call is a package effect (A1c).
    ///
    /// The key is derived from the durable operation identity and is identical
    /// on every retry, replan and restart, so a package can forward it to an
    /// external system as its idempotency token. It is engine-owned and
    /// private: it is not a workflow variable and cannot be forged through
    /// `$env`, nor does it become part of the run's durable data.
    pub fn effect_key(&self) -> Option<String> {
        self.proc
            .with_env(|env| env.get::<String>(consts::EFFECT_KEY))
    }

    /// Defer a client decision on the acting execution to the effect's own
    /// operation commit, answering whether the deferral was taken.
    ///
    /// A package whose work *is* a client command (`acts.core.action`) calls
    /// this instead of issuing the command itself: the operation that runs the
    /// effect plans the decision exactly like a durable client decision and
    /// commits it in the same atomic transition, so the state the action
    /// produces is never a concurrent writer the effect's own commit loses to.
    /// `false` means this context runs outside an operation (no deferral
    /// slot): the caller issues the command itself.
    pub fn defer_action(&self, action: crate::event::EventAction, options: Vars) -> bool {
        match &self.deferral {
            Some(slot) => {
                *slot.write() = Some(DeferredAction { action, options });
                true
            }
            None => false,
        }
    }

    /// The decision a package deferred on this effect's context, if any.
    pub(crate) fn take_deferred_action(&self) -> Option<DeferredAction> {
        self.deferral.as_ref().and_then(|slot| slot.write().take())
    }

    /// The directory this process's filesystem access is confined to
    /// (`<workdir>/<pid>`), or `None` when the engine config declares no
    /// workdir root. Packages that touch the filesystem (shell,
    /// and any custom one) read it here and refuse to leave it; a workflow
    /// script reads the same directory as `$env.WORK_DIR` (see
    /// [`crate::utils::consts::ENV_WORK_DIR`]).
    pub fn workdir(&self) -> Option<std::path::PathBuf> {
        self.proc.workdir()
    }

    /// The run's initiator: the business actor named by the run's `actor`
    /// start variable (a workflow var seeded onto the root scope). `None`
    /// when the start carried none — the ACL subject is deliberately *not*
    /// consulted: an ACL user and a business user are different concepts.
    ///
    /// This is the `initiator` context variable of an owner expression and
    /// the `$initiator` builtin.
    pub fn initiator(&self) -> Option<String> {
        let actor = self
            .proc
            .root_variable::<String>(consts::ACT_ACTOR)
            // A scope without a shared aggregate (the read model, the
            // predicate fallback) carries the root's vars eagerly instead.
            .or_else(|| self.task().find::<String>(&self.proc, consts::ACT_ACTOR))?;
        (!actor.trim().is_empty()).then_some(actor)
    }

    /// The business actor whose decision led to the acting execution: the
    /// most recent decision recorded on the execution itself or on its
    /// nearest ancestor, falling back to the run's initiator while nothing
    /// has been decided yet.
    ///
    /// This is the `current_actor` context variable of an owner expression.
    /// A decision that the engine made without a business actor (a step
    /// rule, a shutdown resume) carries none and is skipped.
    pub fn current_actor(&self) -> Option<String> {
        self.decision_subjects()
            .first()
            .cloned()
            .or_else(|| self.initiator())
    }

    /// The approver before the current actor: `back = 0` is the decision
    /// immediately preceding [`Self::current_actor`], `back = 1` the one
    /// before that, and so on. `None` when the run has no older decision.
    ///
    /// This is the `previous_approver` / `previous_approver_nth` context
    /// variable of an owner expression. Decisions are counted, not people:
    /// the same user approving twice is two entries.
    pub fn previous_approver(&self, back: u32) -> Option<String> {
        let subjects = self.decision_subjects();
        // The newest subject is the current actor; skip it. When the chain is
        // empty the current actor is the initiator and no decision precedes
        // it.
        let start = usize::from(!subjects.is_empty());
        subjects.get(start.saturating_add(back as usize)).cloned()
    }

    /// Evaluate the local atoms of one candidate expression against this
    /// scope.
    ///
    /// This is the deterministic local evaluation — literal users, the
    /// context variables, user-valued variables and the set operations. It
    /// computes an `assign.candidates` pool whose every atom is local, and
    /// the `acts.core.users` package's `prepare_params` for the atoms
    /// that ride its request.
    ///
    /// Business-data atoms (roles, groups, resource owners, relations) are
    /// refused here: they resolve in the business system, through the
    /// `assign.candidates` spec and its `acts.core.users` IRQ package.
    pub fn resolve_local_owners(
        &self,
        expr: &crate::model::CandidateExpr,
    ) -> crate::Result<Vec<crate::model::Participant>> {
        super::caps::assign::evaluate(self, expr)
    }

    /// The decision subjects recorded on the acting execution and its
    /// ancestors, newest first.
    fn decision_subjects(&self) -> Vec<String> {
        self.proc.decision_subjects(self.task().task_id())
    }

    /// A token that fires once this act should stop the work it started: the
    /// engine is shutting down, or the task was overridden while it ran (an
    /// `abort`/`cancel`/`skip`/`remove`/`next` action, or an error — see
    /// [`Task::set_state`](crate::Task::set_state)).
    ///
    /// A package that starts something outside the engine — a child process,
    /// an HTTP request, a subscription — selects on it and gives that work up
    /// when it fires, so a cancelled act does not hold its scheduler lane
    /// until its own deadline. It is a "stop now" signal, not a bound on how
    /// long an act may run: that is the act's own timeout.
    ///
    /// ```no_run
    /// # use acts::{ActError, Context, Result};
    /// # async fn wait(ctx: &Context) -> Result<()> {
    /// let cancel = ctx.cancellation_token();
    /// tokio::select! {
    ///     response = some_request() => Ok(response),
    ///     _ = cancel.cancelled() => Err(ActError::Runtime("cancelled".to_string())),
    /// }
    /// # }
    /// # async fn some_request() -> () {}
    /// ```
    pub fn cancellation_token(&self) -> CancellationToken {
        self.task().cancellation_token()
    }

    /// Seed this evaluation's inputs and resolve snapshot-backed variables
    /// into the snap cache.
    ///
    /// Both writes are per-evaluation; nothing here is part of the run's
    /// durable state.
    pub async fn prepare(&self) -> Result<()> {
        self.init_vars(&self.task());
        #[cfg(feature = "snap")]
        self.runtime.env().resolve(self).await?;
        Ok(())
    }

    /// Read one environment value. The process env is read-only: it is built
    /// from the run's declared `env`, the engine's own keys and the host
    /// environment, and nothing at run time can change it.
    pub fn get_env<T>(&self, name: &str) -> Option<T>
    where
        T: for<'de> Deserialize<'de> + Clone,
    {
        // The directory the process runs in has a readable name of its own
        // (`$env.WORK_DIR`), answered from the process itself — never from a
        // stored var or the OS environment of the same name, either of which
        // would name a directory the run is not in.
        if name == consts::ENV_WORK_DIR {
            let dir = self.workdir()?;
            return T::deserialize(serde_json::json!(dir.display().to_string())).ok();
        }
        // find the env from proc
        if let Some(v) = self.proc.with_env(|vars| vars.get(name)) {
            return Some(v);
        }

        // get from system env
        if let Ok(v) = std::env::var(name) {
            match T::deserialize(serde_json::json!(v)) {
                Ok(value) => return Some(value),
                Err(err) => {
                    tracing::warn!(
                        env = name,
                        target_type = std::any::type_name::<T>(),
                        error = %err,
                        "cannot convert system environment variable; treating it as absent"
                    );
                }
            }
        }

        None
    }

    pub fn eval<T: DeserializeOwned + Serialize>(&self, expr: &str) -> Result<T> {
        Context::scope(self, || self.runtime.env().eval::<T>(expr))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "snap")]
    use crate::MissingParamAction;
    use crate::scheduler::core::model::task_graph::TaskId;
    use crate::scheduler::shell::scope::ScopeSpec;
    use crate::store::MemoryStore;
    use crate::{Config, Vars, model::Workflow};

    fn new_runtime(config: &Config) -> Arc<Runtime> {
        Runtime::new(config, Some(Arc::new(MemoryStore::new()))).unwrap()
    }

    fn spec(owner: crate::ScopePolicy, vars: Vec<(String, String)>) -> ScopeSpec {
        ScopeSpec {
            process_id: "p-ctx".into(),
            node: "s1".into(),
            task_id: TaskId::new("s1", 0).unwrap(),
            model: Workflow::new()
                .with_id("wf-ctx")
                .with_var("v", 1)
                .with_env("declared", "from-env")
                .with_step(|step| {
                    step.with_id("s1").with_uses(
                        "test.irq",
                        // the snapshot tests' target names: a declaration
                        // that names a variable is what moves it into the
                        // seal path
                        Vars::new()
                            .with("p", "${{ v }}")
                            .with("profile", "${{ $profile.name }}")
                            .with("skip", "${{ $skip.name }}")
                            .with("error", "${{ $error.name }}"),
                    )
                }),
            pushed: None,
            vars,
            snapshot: None,
            env: vec![("declared".into(), serde_json::json!("from-env"))],
            owner,
            task_owner: None,
        }
    }

    fn ctx(runtime: &Arc<Runtime>, spec: &ScopeSpec) -> Context {
        crate::scheduler::shell::scope::headless_scope(runtime, spec)
            .unwrap()
            .2
    }

    fn open_owner() -> crate::ScopePolicy {
        crate::ScopePolicy {
            subject: "u1".into(),
            all: true,
            ..crate::ScopePolicy::default()
        }
    }

    /// The debug rendering names the run and the execution, the task-local
    /// scope can be entered from outside or reused inside, and the engine
    /// handles are the scope's and the runtime's.
    #[tokio::test]
    async fn the_context_renders_scopes_with_and_without_a_running_scope() {
        let runtime = new_runtime(&Config::default());
        let ctx = ctx(
            &runtime,
            &spec(open_owner(), vec![("v".into(), "1".into())]),
        );
        let text = format!("{ctx:?}");
        assert!(text.contains("Context"), "{text}");
        assert!(text.contains("p-ctx"), "{text}");

        // Outside: the scope is installed for the call and removed after.
        let pid = Context::scope(&ctx, || ctx.proc.id().to_string());
        assert_eq!(pid, "p-ctx");
        assert!(Context::try_with_current(|_| ()).is_err());

        // Inside: the installed scope is reused, never re-installed.
        let seen = Context::scope(&ctx, || {
            Context::try_with_current(|inner| inner.proc.id().to_string()).unwrap()
        });
        assert_eq!(seen, "p-ctx");

        // Clone, task handle and the cancellation child all point at the run.
        let clone = ctx.clone();
        assert_eq!(clone.task().id, ctx.task().id);
        assert!(!ctx.cancellation_token().is_cancelled());
    }

    /// The env surface: the run directory has its own name, the run env is
    /// read first, the process env answers a scalar, a type mismatch reads as
    /// absent, and a missing name is `None`.
    #[tokio::test]
    async fn the_context_answers_env_from_the_run_and_the_process() {
        let mut config = Config::default();
        config.data.workdir = Some(
            std::env::temp_dir()
                .join(format!("acts-ctx-env-{}", crate::utils::longid()))
                .display()
                .to_string(),
        );
        let runtime = new_runtime(&config);
        let ctx = ctx(
            &runtime,
            &spec(open_owner(), vec![("v".into(), "1".into())]),
        );

        let dir: String = ctx.get_env(consts::ENV_WORK_DIR).unwrap();
        assert!(dir.contains("p-ctx"), "{dir}");
        assert_eq!(
            ctx.get_env::<String>("declared").as_deref(),
            Some("from-env")
        );
        assert_eq!(ctx.eval::<i32>("v").unwrap(), 1);
        assert!(ctx.workdir().is_some());

        // A process env variable that cannot convert to the requested type is
        // treated as absent instead of failing the effect.
        assert!(ctx.get_env::<i32>("PATH").is_none());
        assert!(ctx.get_env::<String>("ACTS_SURELY_MISSING_KEY").is_none());
    }

    #[cfg(feature = "snap")]
    fn provider_owner(provider: &str, extra: &[(&str, &str)]) -> crate::ScopePolicy {
        let mut context =
            std::collections::BTreeMap::from([("provider".to_string(), provider.to_string())]);
        context.insert("token".to_string(), "business-token".to_string());
        for (k, v) in extra {
            context.insert((*k).to_string(), (*v).to_string());
        }
        crate::ScopePolicy {
            subject: "u1".into(),
            all: true,
            context,
            ..crate::ScopePolicy::default()
        }
    }

    #[cfg(feature = "snap")]
    async fn register_profile(
        runtime: &Arc<Runtime>,
        on_missing: MissingParamAction,
        timeout_ms: u64,
    ) {
        let spec = crate::SnapProviderSpec::new(
            "t1",
            vec!["profile".to_string()],
            timeout_ms,
            on_missing,
            "provider-secret",
        )
        .unwrap();
        runtime.add_snap_provider(spec).await.unwrap();
    }

    /// Task data and the owner context are not secure-variable sources: the
    /// resolved value lives only in the snap cache, so a run that merely
    /// carries `profile` still asks the provider.
    #[cfg(feature = "snap")]
    #[tokio::test]
    async fn task_data_and_owner_context_do_not_seed_the_snap_cache() {
        let runtime = new_runtime(&Config::default());
        register_profile(&runtime, MissingParamAction::Error, 100).await;

        let owner = provider_owner("t1", &[]);
        let start_spec = ScopeSpec {
            model: Workflow::new().with_id("wf-direct").with_step(|step| {
                step.with_id("s1")
                    .with_uses("test.irq", Vars::new().with("p", "${{ $profile.name }}"))
            }),
            ..spec(
                owner,
                vec![("profile".into(), r#"{"name":"sealed"}"#.into())],
            )
        };
        let start_ctx = ctx(&runtime, &start_spec);
        let failure = start_ctx.prepare().await.unwrap_err();
        assert!(
            format!("{failure}").contains("was not answered"),
            "{failure}"
        );
        assert!(start_ctx.snap_var("profile").is_none());

        let owner = provider_owner("t1", &[("profile", r#"{"name":"ctx"}"#)]);
        let owner_ctx = ctx(&runtime, &spec(owner, Vec::new()));
        let failure = owner_ctx.prepare().await.unwrap_err();
        assert!(
            format!("{failure}").contains("was not answered"),
            "{failure}"
        );
        assert!(owner_ctx.snap_var("profile").is_none());
    }

    /// `token` is a credential, not a variable, even when a provider lists it.
    #[cfg(feature = "snap")]
    #[tokio::test]
    async fn a_credential_is_never_a_snap_variable() {
        let runtime = new_runtime(&Config::default());
        let provider = crate::SnapProviderSpec::new(
            "t1",
            vec!["token".to_string()],
            100,
            MissingParamAction::Error,
            "provider-secret",
        )
        .unwrap();
        runtime.add_snap_provider(provider).await.unwrap();
        let token_spec = ScopeSpec {
            model: Workflow::new().with_id("wf-token").with_step(|step| {
                step.with_id("s1")
                    .with_uses("test.irq", Vars::new().with("p", "${{ $token.name }}"))
            }),
            ..spec(provider_owner("t1", &[]), Vec::new())
        };
        let token_ctx = ctx(&runtime, &token_spec);
        let failure = token_ctx.prepare().await.unwrap_err();
        assert!(
            format!("{failure}").contains("was not answered"),
            "{failure}"
        );
    }

    /// A fetch reply lands in the snap cache; a timeout folds into the
    /// provider's `on_missing`.
    #[cfg(feature = "snap")]
    #[tokio::test]
    async fn a_fetch_reply_is_cached_and_a_timeout_follows_on_missing() {
        let runtime = new_runtime(&Config::default());
        register_profile(&runtime, MissingParamAction::Error, 200).await;

        let owner = provider_owner("t1", &[("tenant", "t1"), ("unit", "u9")]);
        let scope = serde_json::json!({
            "subject": "u1",
            "tenant": "t1",
            "unit": "u9",
        })
        .to_string();
        let req_id = runtime.fetch_registry().preannounce(
            "t1",
            "profile",
            &scope,
            // the fetch dedup slot is keyed by the caller's token
            "business-token",
        );
        let registry = runtime.fetch_registry().clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            assert!(registry.resolve(&req_id, Some("t1"), Vars::new().with("name", "fetched")));
        });

        let flow_ctx = ctx(&runtime, &spec(owner, Vec::new()));
        flow_ctx.prepare().await.unwrap();
        let value = flow_ctx.snap_var("profile").unwrap();
        assert_eq!(value.get::<String>("name").as_deref(), Some("fetched"));
        assert!(runtime.fetch_registry().pending_keys().is_empty());

        // no answer: Error refuses, Skip leaves the variable out of the cache
        let runtime = new_runtime(&Config::default());
        register_profile(&runtime, MissingParamAction::Error, 100).await;
        let err_ctx = ctx(&runtime, &spec(provider_owner("t1", &[]), Vec::new()));
        let failure = err_ctx.prepare().await.unwrap_err();
        assert!(
            format!("{failure}").contains("was not answered"),
            "{failure}"
        );

        let runtime = new_runtime(&Config::default());
        register_profile(&runtime, MissingParamAction::Skip, 100).await;
        let skip_ctx = ctx(&runtime, &spec(provider_owner("t1", &[]), Vec::new()));
        skip_ctx.prepare().await.unwrap();
        assert!(skip_ctx.snap_var("profile").is_none());
    }

    /// An unregistered provider, or a variable the provider does not list,
    /// resolves nothing — the ordinary unknown-variable path.
    #[cfg(feature = "snap")]
    #[tokio::test]
    async fn an_unregistered_provider_or_variable_is_skipped() {
        let runtime = new_runtime(&Config::default());
        register_profile(&runtime, MissingParamAction::Error, 100).await;

        let unknown = ctx(&runtime, &spec(provider_owner("t2", &[]), Vec::new()));
        unknown.prepare().await.unwrap();
        assert!(unknown.snap_var("profile").is_none());

        // the provider is registered, but it does not answer `other`
        let unlisted = ScopeSpec {
            model: Workflow::new().with_id("wf-unlisted").with_step(|step| {
                step.with_id("s1")
                    .with_uses("test.irq", Vars::new().with("p", "${{ $other.name }}"))
            }),
            ..spec(provider_owner("t1", &[]), Vec::new())
        };
        let other = ctx(&runtime, &unlisted);
        other.prepare().await.unwrap();
        assert!(other.snap_var("other").is_none());
        assert!(runtime.fetch_registry().pending_keys().is_empty());
    }

    /// The reference gate: a variable the act's declaration never names is
    /// not resolved at all — a missing provider answer under `on_missing =
    /// error` does not fail the prepare.
    #[cfg(feature = "snap")]
    #[tokio::test]
    async fn an_unreferenced_variable_is_skipped_entirely() {
        let runtime = new_runtime(&Config::default());
        let provider = crate::SnapProviderSpec::new(
            "t1",
            vec!["other".to_string()],
            100,
            MissingParamAction::Error,
            "provider-secret",
        )
        .unwrap();
        runtime.add_snap_provider(provider).await.unwrap();

        let ctx = ctx(&runtime, &spec(provider_owner("t1", &[]), Vec::new()));
        ctx.prepare().await.unwrap();
        assert!(ctx.snap_var("other").is_none());
    }

    /// `$profile_1` is not a reference to `profile`: a prefix collision must
    /// not resolve the shorter name.
    #[cfg(feature = "snap")]
    #[tokio::test]
    async fn a_prefix_collision_is_not_a_reference() {
        let runtime = new_runtime(&Config::default());
        register_profile(&runtime, MissingParamAction::Error, 100).await;

        let prefix_spec = ScopeSpec {
            model: Workflow::new().with_id("wf-prefix").with_step(|step| {
                step.with_id("s1")
                    .with_uses("test.irq", Vars::new().with("p", "${{ $profile_1.uid }}"))
            }),
            ..spec(provider_owner("t1", &[]), Vec::new())
        };
        let prefix_ctx = ctx(&runtime, &prefix_spec);
        prefix_ctx.prepare().await.unwrap();
        assert!(prefix_ctx.snap_var("profile").is_none());
    }

    /// A value already in the snap cache is not re-resolved by a second
    /// prepare of the same run.
    #[cfg(feature = "snap")]
    #[tokio::test]
    async fn a_cached_value_wins_for_the_whole_evaluation() {
        let runtime = new_runtime(&Config::default());
        register_profile(&runtime, MissingParamAction::Error, 100).await;
        let ctx = ctx(&runtime, &spec(provider_owner("t1", &[]), Vec::new()));
        runtime.fetch_registry().remember_var(
            ctx.proc.id(),
            "t1",
            "profile",
            &crate::snap::scope_identity(&ctx.proc.acting_scope()),
            Vars::new().with("name", "first"),
            std::time::Duration::from_secs(60),
        );
        ctx.prepare().await.unwrap();
        let first = ctx.snap_var("profile").unwrap();
        assert_eq!(first.get::<String>("name").as_deref(), Some("first"));

        ctx.prepare().await.unwrap();
        let kept = ctx.snap_var("profile").unwrap();
        assert_eq!(kept.get::<String>("name").as_deref(), Some("first"));
    }

    /// A pushed act fetches as its requester: the execution's own sealed
    /// authority (`#task_owner`, the `act:push` caller) decides the provider,
    /// token and business scope — never the run owner's. An execution
    /// nobody's action created keeps the run owner's, and one requester's
    /// cached answer is not visible to the other.
    #[cfg(feature = "snap")]
    #[tokio::test]
    async fn a_pushed_act_fetches_as_its_requester() {
        let runtime = new_runtime(&Config::default());
        // The run owner's provider skips silently; the requester's answers.
        register_profile(&runtime, MissingParamAction::Skip, 100).await;
        let t2 = crate::SnapProviderSpec::new(
            "t2",
            vec!["profile".to_string()],
            100,
            MissingParamAction::Error,
            "provider-secret",
        )
        .unwrap();
        runtime.add_snap_provider(t2).await.unwrap();

        let pusher = provider_owner("t2", &[("tenant", "t2")]);
        let scope = crate::snap::user_scope(&pusher).to_string();
        let req_id = runtime.fetch_registry().preannounce(
            "t2",
            "profile",
            &scope,
            // the fetch dedup slot is keyed by the caller's token
            "business-token",
        );
        let registry = runtime.fetch_registry().clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            assert!(registry.resolve(&req_id, Some("t2"), Vars::new().with("name", "pusher")));
        });

        // The acting execution's own authority wins: a fetch as the run owner
        // would ask t1 (which skips) and resolve nothing, failing the prepare
        // under `on_missing = error`.
        let pushed_spec = ScopeSpec {
            task_owner: Some(pusher),
            ..spec(provider_owner("t1", &[]), Vec::new())
        };
        let pushed_ctx = ctx(&runtime, &pushed_spec);
        pushed_ctx.prepare().await.unwrap();
        let value = pushed_ctx.snap_var("profile").unwrap();
        assert_eq!(value.get::<String>("name").as_deref(), Some("pusher"));
        assert!(runtime.fetch_registry().pending_keys().is_empty());

        // Without its own authority the execution fetches as the run owner —
        // and the pusher's answer, cached under the pusher's business
        // identity, is not served to it.
        let owner_ctx = ctx(&runtime, &spec(provider_owner("t1", &[]), Vec::new()));
        owner_ctx.prepare().await.unwrap();
        assert!(owner_ctx.snap_var("profile").is_none());
    }
}
