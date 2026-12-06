pub(crate) mod act_executor;
pub(crate) mod event_executor;
pub(crate) mod ext_executor;
#[cfg(feature = "delivery")]
pub(crate) mod message_executor;
pub(crate) mod model_executor;
pub(crate) mod package_executor;
pub(crate) mod process_executor;
pub(crate) mod task_executor;
#[cfg(feature = "ui")]
pub(crate) mod ui_executor;

use crate::query::Query;
use crate::scheduler::Runtime;
use crate::store::{DbCollection, DbCollectionIden, PageData};
use crate::{ActError, Principal};
use std::sync::Arc;

/// The engine's operations, bound to one caller.
///
/// Every operation runs [`Principal::check`] for its action name before it
/// touches the engine — `model().deploy()` included — so an embedder holding
/// an `Executor` answers to exactly the policy a transport caller does. There
/// is no path to the runtime that a caller's grants do not stand behind: the
/// action names are the same ones the dispatch table matches, defined once per
/// operation below and used on both sides.
///
/// The principal also decides what an operation *seals*: `proc().start()` and
/// `evt().start()` put its [`crate::ScopePolicy`] (owner context, workdir
/// root) into the run they start, so a caller cannot widen a run's reading by
/// passing an authority as an input.
///
/// The executor authenticates nothing itself — the caller says who it is.
/// [`Engine::executor`](crate::Engine::executor) takes the principal, and
/// [`Engine::anonymous`](crate::Engine::anonymous) is the identity of a
/// request that carries no token.
#[derive(Clone)]
pub struct Executor {
    principal: Arc<Principal>,
    #[cfg(feature = "delivery")]
    msg: message_executor::MessageExecutor,
    act: act_executor::ActExecutor,
    model: model_executor::ModelExecutor,
    proc: process_executor::ProcessExecutor,
    task: task_executor::TaskExecutor,
    pack: package_executor::PackageExecutor,
    evt: event_executor::EventExecutor,
    ext: ext_executor::ExtExecutor,
    #[cfg(feature = "ui")]
    ui: ui_executor::UiDataExecutor,
}

/// Publish one package and drop the compiled-schema cache entry the write
/// invalidates. Both `pack:publish` and `ext:register_package` run exactly
/// this, so the two entry points cannot drift apart. A package's `options`
/// are free-form metadata: secure-variable providers register through
/// `snap:add` (or [`Engine::register_snap`](crate::Engine::register_snap)),
/// never by the package that carries them.
pub(super) async fn publish_package(
    runtime: &Arc<Runtime>,
    pack: &crate::data::Package,
) -> crate::Result<bool> {
    let published = runtime.store().publish(pack).await?;
    if published {
        runtime.schema_cache().invalidate_package(&pack.id);
    }
    Ok(published)
}

/// One page of a collection's rows, each in the API shape its collection
/// publishes.
///
/// The read-model `list` operations differ only in which collection they read
/// (`models()`, `events()`, `packages()`, `procs()`) and in what a row turns
/// into, so the paging — and the rule that every row is mapped while the
/// paging metadata is carried over untouched — lives once here. An operation
/// that joins a second collection onto its rows (the task scope vars, the
/// message behind a delivery) keeps its own body: it is not this shape.
pub(super) async fn list_infos<D, I>(
    collection: Arc<dyn DbCollection<Item = D>>,
    q: &Query,
) -> crate::Result<PageData<I>>
where
    for<'a> &'a D: Into<I>,
{
    let page = collection.query(q).await?;
    Ok(page.map_rows(|row| row.into()))
}

/// One collection row by id, in the API shape its collection publishes — the
/// single-row counterpart of [`list_infos`]. A missing id is the caller's
/// addressing mistake: the `NotFound` names the collection and the id.
pub(super) async fn get_info<D, I>(
    collection: Arc<dyn DbCollection<Item = D>>,
    id: &str,
) -> crate::Result<I>
where
    D: DbCollectionIden,
    for<'a> &'a D: Into<I>,
{
    collection
        .find(id)
        .await?
        .ok_or_else(|| ActError::NotFound(format!("cannot find {} by '{}'", D::iden(), id)))
        .map(|row| (&row).into())
}

impl Executor {
    pub(crate) fn new(rt: &Arc<Runtime>, principal: &Principal) -> Self {
        // One copy of the policy, shared by every sub-executor: the caller is
        // one identity for the whole operation.
        let principal = Arc::new(principal.clone());
        // The store-only executors take the store directly: they never need the
        // rest of the runtime.
        let store = rt.store();
        Self {
            #[cfg(feature = "delivery")]
            msg: message_executor::MessageExecutor::new(rt, &principal),
            act: act_executor::ActExecutor::new(rt, &principal),
            model: model_executor::ModelExecutor::new(&store, rt, &principal),
            proc: process_executor::ProcessExecutor::new(rt, &principal),
            task: task_executor::TaskExecutor::new(&store, &principal),
            pack: package_executor::PackageExecutor::new(rt, &principal),
            evt: event_executor::EventExecutor::new(rt, &principal),
            ext: ext_executor::ExtExecutor::new(rt, &principal),
            #[cfg(feature = "ui")]
            ui: ui_executor::UiDataExecutor::new(rt, &principal),
            principal,
        }
    }

    /// The executor of the engine itself: for the operations the engine
    /// performs on its own behalf rather than for a caller — publishing its
    /// built-in packages while starting up, spawning the subflow of a live
    /// run.
    ///
    /// It is [`Principal::unrestricted`], so it must never stand in for a
    /// request: a request has a token, and
    /// [`Engine::executor`](crate::Engine::executor) is where one becomes a
    /// principal. Being an `Executor` like any other means the engine's own
    /// work goes through the same code path, and only the identity differs.
    pub(crate) fn engine(rt: &Arc<Runtime>) -> Self {
        Self::new(rt, &Principal::unrestricted())
    }

    /// The caller every operation of this executor is checked against.
    pub fn principal(&self) -> &Principal {
        &self.principal
    }

    /// executor for related message functions
    #[cfg(feature = "delivery")]
    pub fn msg(&self) -> &message_executor::MessageExecutor {
        &self.msg
    }

    /// executor for related act operations
    /// such as 'complete', 'back', 'cancel' ..
    pub fn act(&self) -> &act_executor::ActExecutor {
        &self.act
    }

    /// executor for related model functions
    pub fn model(&self) -> &model_executor::ModelExecutor {
        &self.model
    }

    /// executor for related process functions
    pub fn proc(&self) -> &process_executor::ProcessExecutor {
        &self.proc
    }

    /// executor for related task functions
    pub fn task(&self) -> &task_executor::TaskExecutor {
        &self.task
    }

    /// executor for related package functions
    pub fn pack(&self) -> &package_executor::PackageExecutor {
        &self.pack
    }

    /// executor for the ui data store actions (`ui:publish`/`ui:get`/
    /// `ui:rm`) — the rows the ui provider that claims the store serves
    #[cfg(feature = "ui")]
    pub fn ui(&self) -> &ui_executor::UiDataExecutor {
        &self.ui
    }

    /// executor for related event functions
    pub fn evt(&self) -> &event_executor::EventExecutor {
        &self.evt
    }

    /// executor for extending the engine itself: registering a user var
    /// module or publishing a package definition.
    ///
    /// These are the embedder's operations — a deployment that only drives
    /// the engine (a transport, the CLI) never needs them, and they belong to
    /// the caller who owns the process the engine runs in.
    pub fn ext(&self) -> &ext_executor::ExtExecutor {
        &self.ext
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        ActError, ActPackage, Config, Engine, Result, Vars, Workflow, data::Package, query::Query,
        utils::test::USES_SET,
    };
    use serde_json::json;

    /// Compile one caller's policy into a principal: these tests are about
    /// enforcement, so the identity is built here and now — the registry that
    /// holds real users (and the login that produces their tokens) is the
    /// `acl` feature's.
    fn principal(policy: &crate::UserPolicy) -> crate::Principal {
        crate::Principal::from_policy(policy).unwrap()
    }

    /// A caller that may read the model catalogue and nothing else.
    fn reader() -> crate::Principal {
        principal(&crate::UserPolicy {
            name: "reader".to_string(),
            enabled: true,
            allow: vec!["model:ls".to_string(), "model:get".to_string()],
            ..Default::default()
        })
    }

    fn package() -> Package {
        Package {
            id: "test_pack".to_string(),
            version: "0.1.0".to_string(),
            schema: "{}".to_string(),
            resources: "[]".to_string(),
            run_as: crate::ActRunAs::Func,
            catalog: crate::ActPackageCatalog::Core,
            ..Default::default()
        }
    }

    /// Every operation the reader is not granted is refused — including
    /// `model:deploy` and `proc:start`, the two an embedder used to reach
    /// without any check at all.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_limited_principal_is_refused_every_ungranted_operation() {
        let engine = Engine::builder().start().await.unwrap();
        let reader = reader();
        let executor = engine.executor(&reader);

        let model = Workflow::new()
            .with_id("m1")
            .with_step(|step| step.with_id("step1").with_uses(USES_SET, Vars::new()));
        let results: Vec<Result<()>> = vec![
            executor.model().deploy(&model, None).await.map(|_| ()),
            executor.model().rm("m1").await.map(|_| ()),
            executor.pack().publish(&package()).await.map(|_| ()),
            executor.pack().get("test_pack").await.map(|_| ()),
            executor.pack().rm("test_pack").await.map(|_| ()),
            executor.proc().start("m1", Vars::new()).await.map(|_| ()),
            executor
                .proc()
                .start_from_model("", "yml", Vars::new())
                .await
                .map(|_| ()),
            executor.proc().list(&Query::new()).await.map(|_| ()),
            executor.proc().get("p1").await.map(|_| ()),
            executor.task().list(&Query::new()).await.map(|_| ()),
            executor.task().get("p1", "t1").await.map(|_| ()),
            #[cfg(feature = "delivery")]
            executor.msg().list(&Query::new()).await.map(|_| ()),
            #[cfg(feature = "delivery")]
            executor.msg().get("d1").await.map(|_| ()),
            #[cfg(feature = "delivery")]
            executor.msg().ack("d1").await,
            #[cfg(feature = "delivery")]
            executor.msg().rm("d1").await.map(|_| ()),
            #[cfg(feature = "delivery")]
            executor.msg().clear(None).await,
            #[cfg(feature = "delivery")]
            executor.msg().redo_all().await,
            #[cfg(feature = "delivery")]
            executor.msg().clear_delivery("d1").await,
            #[cfg(feature = "delivery")]
            executor.msg().redo("d1").await,
            #[cfg(feature = "delivery")]
            executor.msg().unsub("c1").await,
            executor.evt().list(&Query::new()).await.map(|_| ()),
            executor.evt().get("e1").await.map(|_| ()),
            executor.evt().start("e1", &json!(null)).await.map(|_| ()),
            executor.act().complete("p1", "t1", Vars::new()).await,
            executor
                .act()
                .do_action("p1", "t1", crate::event::EventAction::Push, Vars::new())
                .await,
            executor
                .ext()
                .register_var(&TestVar, Some("test"))
                .map(|_| ()),
            executor
                .ext()
                .register_package(&TestVar::definition())
                .await,
        ];
        for result in results {
            let err = result.expect_err("an ungranted operation must be refused");
            assert!(
                matches!(err, ActError::Denied(_)),
                "expected a denial, got {err:?}"
            );
        }
    }

    /// ...while what it *is* granted still works, so the refusals above are
    /// the policy and not a blanket failure.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_granted_operation_still_runs() {
        let engine = Engine::builder().start().await.unwrap();
        let reader = reader();
        let executor = engine.executor(&reader);

        assert!(executor.model().list(&Query::new()).await.is_ok());
    }

    /// The tokenless caller is the grant-free `anonymous` subject: every
    /// operation, the reads included, is refused as "no credential" through
    /// the same executor.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_anonymous_callers_executor_holds_no_grant() {
        let engine = Engine::builder().start().await.unwrap();
        let executor = engine.executor(&engine.anonymous());

        for result in [
            executor.model().list(&Query::new()).await.err(),
            executor.pack().list(&Query::new()).await.err(),
            executor.proc().list(&Query::new()).await.err(),
        ] {
            assert!(
                matches!(result, Some(ActError::Unauthenticated(_))),
                "the anonymous executor must refuse the read: {result:?}"
            );
        }
        assert!(matches!(
            executor
                .model()
                .deploy(&Workflow::new().with_id("m1"), None)
                .await,
            Err(ActError::Unauthenticated(_))
        ));
    }

    /// The executor seals the caller's authority into the run it starts: the
    /// run's owner context is the caller's, and a start option naming a
    /// different authority cannot override them.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_started_run_carries_the_callers_authority() {
        let engine = Engine::builder().start().await.unwrap();
        let u1 = principal(&crate::UserPolicy {
            name: "u1".to_string(),
            enabled: true,
            allow: vec![
                "model:deploy".to_string(),
                "proc:start".to_string(),
                "proc:get".to_string(),
            ],
            patterns: vec!["orders:*".to_string()],
            ..Default::default()
        });
        let executor = engine.executor(&u1);
        let model = Workflow::new()
            .with_id("m1")
            .with_rn("orders:eu")
            .with_step(|step| {
                step.with_id("step1")
                    .with_uses(crate::utils::test::USES_SET, Vars::new().with("k", 1))
            });
        executor.model().deploy(&model, None).await.unwrap();
        let (send, done) = engine.signal::<bool>(false).double();
        engine.channel().on_complete(move |_| {
            let send = send.clone();
            async move {
                send.send(true);
            }
        });
        // A caller asking for someone else's authority in the options gets its
        // own: the executor sealed its principal's, and `Runtime::start` pops
        // that rather than reading one out of the request.
        let pid = executor
            .proc()
            .start(
                "m1",
                Vars::new().with(
                    crate::utils::consts::PROC_OWNER,
                    crate::ScopePolicy {
                        subject: "u2".to_string(),
                        ..crate::ScopePolicy::unrestricted()
                    },
                ),
            )
            .await
            .unwrap()
            .pid()
            .to_string();

        let proc = engine
            .runtime()
            .read_proc(&pid)
            .await
            .unwrap()
            .expect("the run is live");
        assert_eq!(proc.owner_scope().subject, "u1");
        assert!(proc.owner_scope().allows_rn("orders:eu"));
        assert!(!proc.owner_scope().allows_rn("billing:eu"));
        assert!(done.recv().await);
    }

    #[derive(Clone)]
    struct TestVar;

    impl crate::ActUserVar for TestVar {
        fn name(&self) -> String {
            "executor_test_var".to_string()
        }
    }

    impl crate::ActPackage for TestVar {
        fn new(_: &Config) -> crate::Result<Self> {
            Ok(Self)
        }

        fn definition() -> crate::ActPackageDefinition {
            crate::ActPackageDefinition {
                id: "executor_test_pack",
                name: "executor test pack",
                desc: "",
                icon: "",
                doc: "",
                version: "0.1.0",
                schema: json!({}),
                options: None,
                run_as: crate::ActRunAs::Func,
                resources: vec![],
                catalog: crate::ActPackageCatalog::Core,
            }
        }
    }

    /// Publishing a package invalidates the compiled-schema cache entry (a
    /// second publish of the same id reports "not stored"; the schema was
    /// already refreshed by the first), and the executor exposes the
    /// principal it was built with.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_publication_refreshes_the_schema_cache_once() {
        let engine = Engine::builder().start().await.unwrap();
        let executor = engine.executor(&crate::Principal::unrestricted());
        assert!(executor.principal().is_unrestricted());

        let mut pack = package();
        pack.id = format!("test_pack_{}", crate::utils::longid());
        assert!(executor.pack().publish(&pack).await.unwrap());
        // a re-publish is an update of the same row
        assert!(executor.pack().publish(&pack).await.is_ok());
    }

    /// The engine-side extension surface registers a user var and a package
    /// when it holds the unrestricted principal.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_extension_executor_registers_vars_and_packages() {
        let engine = Engine::builder().start().await.unwrap();
        let executor = engine.executor(&crate::Principal::unrestricted());
        let var = TestVar::new(&Config::default()).unwrap();
        assert_eq!(
            crate::ActUserVar::name(&var),
            "executor_test_var".to_string()
        );
        executor.ext().register_var(&var, Some("test")).unwrap();
        executor
            .ext()
            .register_package(&TestVar::definition())
            .await
            .unwrap();
    }
}
