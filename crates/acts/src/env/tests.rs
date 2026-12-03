use crate::{
    ActFunction, ActUserVar, Context, Engine, Vars, Workflow,
    env::Environment,
    utils::{consts, test::FlowFixture},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use serial_test::serial;

/// Build the root context of a finished run from its projected rows.
async fn completed_context(engine: &Engine, pid: &str) -> Context {
    let runtime = engine.runtime();
    let read = runtime
        .read_proc(pid)
        .await
        .unwrap()
        .expect("the finished run has rows");
    crate::scheduler::read_context(&runtime, &read).unwrap()
}

/// Start an engine, run a workflow to completion, and hand back the engine and
/// the finished run's root context. The workflow must finish on its own (no
/// IRQ wait).
async fn start_completed(workflow: &Workflow, vars: Vars) -> (Engine, Context) {
    let engine = Engine::builder().start().await.unwrap();
    let sig = engine.signal(());
    let done = sig.clone();
    engine.channel().on_complete(move |_| {
        let done = done.clone();
        async move { done.close() }
    });
    let pid = engine.runtime().start(workflow, vars).await.unwrap();
    sig.recv().await;
    let context = completed_context(&engine, &pid).await;
    (engine, context)
}

// ---- expression basics ----

#[test]
fn env_eval_number() {
    let env = Environment::new();
    assert_eq!(env.eval::<i64>("5").unwrap(), 5);
}

#[test]
fn env_eval_arithmetic() {
    let env = Environment::new();
    assert_eq!(env.eval::<i64>("2 + 3 * 4").unwrap(), 14);
    assert_eq!(env.eval::<i64>("(2 + 3) * 4").unwrap(), 20);
}

#[test]
fn env_eval_bool() {
    let env = Environment::new();
    assert!(env.eval::<bool>("10 > 0").unwrap());
    assert!(!env.eval::<bool>("10 < 0").unwrap());
    assert!(env.eval::<bool>("'a' == 'a' && 1 != 2").unwrap());
}

#[test]
fn env_eval_string() {
    let env = Environment::new();
    assert_eq!(env.eval::<String>("'hello'").unwrap(), "hello");
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_eval_array() {
    let env = Environment::new();
    let workflow = Workflow::new()
        .with_var("list", json!(["u1", "u2"]))
        .with_step(|step| step.with_id("step1"));
    let (_engine, context) = start_completed(&workflow, Vars::new()).await;
    Context::scope(&context, || {
        assert_eq!(env.eval::<Vec<String>>("list").unwrap(), ["u1", "u2"]);
        assert_eq!(env.eval::<String>("list[1]").unwrap(), "u2");
    });
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_eval_object() {
    #[derive(Debug, Deserialize, Serialize, PartialEq, Clone)]
    struct Obj {
        a: i32,
        b: String,
    }

    let env = Environment::new();
    let workflow = Workflow::new()
        .with_var("obj", json!({ "a": 1, "b": "abc" }))
        .with_step(|step| step.with_id("step1"));
    let (_engine, context) = start_completed(&workflow, Vars::new()).await;
    Context::scope(&context, || {
        let result = env.eval::<Obj>("obj").unwrap();
        assert_eq!(
            result,
            Obj {
                a: 1,
                b: "abc".to_string()
            }
        );
        assert_eq!(env.eval::<String>("obj.b").unwrap(), "abc");
    });
}

/// Collections are injected, not written into an expression: the evaluator is
/// an expression evaluator, and a literal would be a second, differently
/// specified way to spell a value the workflow already holds.
#[test]
fn env_eval_collection_literals_are_rejected() {
    let env = Environment::new();

    for source in ["['u1', 'u2']", "{'a': 1}"] {
        let err = env.eval::<serde_json::Value>(source).unwrap_err();
        assert!(err.to_string().contains("inject"), "{source}: {err}");
    }
}

/// A built-in method inside arithmetic, through the engine's own path (the
/// crate's tests cover the methods themselves; this pins them where a workflow
/// uses them, past the JSON bridge).
#[test]
fn env_eval_method_with_arithmetic() {
    let env = Environment::new();

    assert_eq!(
        env.eval::<i64>(r#"("item".length() + 3) * 1000"#).unwrap(),
        7000
    );
    assert!(
        env.eval::<bool>(r#""item".contains("te") && "item".startsWith("it")"#)
            .unwrap()
    );
}

#[test]
fn env_eval_null() {
    let env = Environment::new();
    assert_eq!(env.eval::<serde_json::Value>("null").unwrap(), json!(null));
}

#[test]
fn env_eval_parse_error() {
    let env = Environment::new();
    assert!(
        env.eval::<serde_json::Value>("this is not an expression")
            .is_err()
    );
}

#[test]
fn env_eval_plugin_function() {
    #[derive(Clone)]
    struct Join;

    impl ActFunction for Join {
        fn name(&self) -> String {
            "join".to_string()
        }

        fn call(&self, args: &[serde_json::Value]) -> crate::Result<serde_json::Value> {
            let parts: Vec<&str> = args.iter().filter_map(|value| value.as_str()).collect();
            Ok(json!(parts.join("-")))
        }
    }

    let env = Environment::new();
    env.register_fn(&Join, Some("test")).unwrap();
    assert_eq!(env.eval::<String>("join('a', 'b')").unwrap(), "a-b");
    // The first registration of a name is the one an expression calls.
    assert!(env.eval::<String>("join('a')").is_ok());
}

/// The `(name, provider)` pair is the conflict key: one provider
/// registering a name twice is refused; two providers (global included)
/// carrying one name coexist, and the caller context's provider picks.
#[test]
fn a_function_registration_conflicts_on_name_and_provider() {
    #[derive(Clone)]
    struct J1;
    impl ActFunction for J1 {
        fn name(&self) -> String {
            "conflict_probe".to_string()
        }
        fn call(&self, _args: &[serde_json::Value]) -> crate::Result<serde_json::Value> {
            Ok(json!("one"))
        }
    }
    #[derive(Clone)]
    struct J2;
    impl ActFunction for J2 {
        fn name(&self) -> String {
            "conflict_probe".to_string()
        }
        fn call(&self, _args: &[serde_json::Value]) -> crate::Result<serde_json::Value> {
            Ok(json!("two"))
        }
    }

    let env = Environment::new();
    // global registration (`None`): the default answer
    env.register_fn(&J1, None).unwrap();
    assert_eq!(env.eval::<String>("conflict_probe()").unwrap(), "one");
    // the same provider (global), the same name: refused — "global" is the
    // provider shown in the message
    let err = env.register_fn(&J2, None).unwrap_err();
    assert!(
        err.to_string()
            .contains("provider 'global' already registered function 'conflict_probe'"),
        "{err}"
    );
    // a scoped provider, the same name: registered; without a context
    // preference the global one still answers
    env.register_fn(&J2, Some("acts.other")).unwrap();
    assert_eq!(env.eval::<String>("conflict_probe()").unwrap(), "one");
}

/// A user-var registration is conflict-keyed the same way.
#[test]
fn a_var_registration_conflicts_on_name_and_provider() {
    use crate::{ActUserVar, Vars};

    #[derive(Clone)]
    struct MyVar;
    impl ActUserVar for MyVar {
        fn name(&self) -> String {
            "myvar".to_string()
        }
        fn default_data(&self) -> Option<Vars> {
            Some(Vars::new().with("origin", "first"))
        }
    }

    let env = Environment::new();
    env.register_var(&MyVar, None).unwrap();
    let err = env.register_var(&MyVar, None).unwrap_err();
    assert!(
        err.to_string()
            .contains("provider 'global' already registered variable 'myvar'"),
        "{err}"
    );
    env.register_var(&MyVar, Some("acts.other")).unwrap();
    assert_eq!(
        env.user_var("myvar")
            .unwrap()
            .get::<String>("origin")
            .as_deref(),
        Some("first")
    );
}

#[test]
fn env_eval_undeclared_var_is_error() {
    let env = Environment::new();
    assert!(env.eval::<serde_json::Value>("not_exists").is_err());
}

/// A run whose sealed context names a provider reads that provider's
/// registrations; without one it reads the global registrations.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_context_provider_prefers_its_vars_and_functions() {
    use crate::{ActUserVar, Principal, UserPolicy, Vars};

    #[derive(Clone)]
    struct GlobalVar;
    impl ActUserVar for GlobalVar {
        fn name(&self) -> String {
            "greeting".to_string()
        }
        fn default_data(&self) -> Option<Vars> {
            Some(Vars::new().with("origin", "global"))
        }
    }
    #[derive(Clone)]
    struct ScopedVar;
    impl ActUserVar for ScopedVar {
        fn name(&self) -> String {
            "greeting".to_string()
        }
        fn default_data(&self) -> Option<Vars> {
            Some(Vars::new().with("origin", "scoped"))
        }
    }
    #[derive(Clone)]
    struct GlobalFn;
    impl crate::ActFunction for GlobalFn {
        fn name(&self) -> String {
            "who".to_string()
        }
        fn call(&self, _args: &[serde_json::Value]) -> crate::Result<serde_json::Value> {
            Ok(json!("global"))
        }
    }
    #[derive(Clone)]
    struct ScopedFn;
    impl crate::ActFunction for ScopedFn {
        fn name(&self) -> String {
            "who".to_string()
        }
        fn call(&self, _args: &[serde_json::Value]) -> crate::Result<serde_json::Value> {
            Ok(json!("scoped"))
        }
    }

    let env = Environment::new();
    env.register_var(&GlobalVar, None).unwrap();
    env.register_var(&ScopedVar, Some("acts.a")).unwrap();
    env.register_fn(&GlobalFn, None).unwrap();
    env.register_fn(&ScopedFn, Some("acts.a")).unwrap();

    let engine = Engine::builder().start().await.unwrap();
    let workflow = Workflow::new()
        .with_id("provider-pref")
        .with_rn("ops:run")
        .with_step(|step| step.with_id("step1"));

    // a run whose sealed owner context names the provider
    let op = Principal::from_policy(&UserPolicy {
        name: "op".into(),
        enabled: true,
        allow: vec!["@execute".into(), "@deploy".into()],
        patterns: vec!["ops:*".into()],
        context: [("provider".to_string(), "acts.a".to_string())]
            .into_iter()
            .collect(),
        ..Default::default()
    })
    .unwrap();
    engine
        .executor(&op)
        .model()
        .deploy(&workflow, None)
        .await
        .unwrap();
    let handle = engine
        .executor(&op)
        .proc()
        .start(&workflow.id, Vars::new())
        .await
        .unwrap();
    handle.wait().await.unwrap();
    let context = completed_context(&engine, handle.pid()).await;
    Context::scope(&context, || {
        assert_eq!(env.eval::<String>("greeting.origin").unwrap(), "scoped");
        assert_eq!(env.eval::<String>("who()").unwrap(), "scoped");
    });

    // a run without a provider context reads the global registrations
    let handle = engine
        .executor(&Principal::unrestricted())
        .proc()
        .start(&workflow.id, Vars::new())
        .await
        .unwrap();
    handle.wait().await.unwrap();
    let context = completed_context(&engine, handle.pid()).await;
    Context::scope(&context, || {
        assert_eq!(env.eval::<String>("greeting.origin").unwrap(), "global");
        assert_eq!(env.eval::<String>("who()").unwrap(), "global");
    });
    engine.close().await;
}

#[test]
fn env_eval_division_by_zero_is_error() {
    let env = Environment::new();
    assert!(env.eval::<serde_json::Value>("1 / 0").is_err());
}

#[test]
fn env_eval_large_numbers_round_trip_exactly() {
    #[derive(Clone)]
    struct BigNumberVar;

    impl ActUserVar for BigNumberVar {
        fn name(&self) -> String {
            "bignumbers".to_string()
        }

        fn default_data(&self) -> Option<Vars> {
            Some(
                Vars::new()
                    .with("over_i32", 3_000_000_000i64)
                    .with("millis", 1_757_318_400_000i64)
                    .with("snowflake", 1_234_567_890_123_456_789i64)
                    .with("min", i64::MIN)
                    .with("over_i64", u64::MAX),
            )
        }
    }

    let env = Environment::new();
    env.register_var(&BigNumberVar, Some("test")).unwrap();

    // Above i32, inside the i64 range: preserved exactly.
    assert_eq!(
        env.eval::<i64>("bignumbers.over_i32").unwrap(),
        3_000_000_000
    );
    assert_eq!(
        env.eval::<i64>("bignumbers.millis").unwrap(),
        1_757_318_400_000
    );
    assert_eq!(
        env.eval::<i64>("bignumbers.snowflake").unwrap(),
        1_234_567_890_123_456_789
    );
    assert_eq!(env.eval::<i64>("bignumbers.min").unwrap(), i64::MIN);
    assert_eq!(env.eval::<u64>("bignumbers.over_i64").unwrap(), u64::MAX);

    // Arithmetic on the injected value stays exact.
    assert_eq!(
        env.eval::<i64>("bignumbers.snowflake - 1").unwrap(),
        1_234_567_890_123_456_788
    );
}

// ---- engine-context expressions ----

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_eval_sys_env() {
    unsafe {
        std::env::set_var("TOKEN", "abc");
    }
    let env = Environment::new();
    let workflow = Workflow::new().with_step(|step| step.with_id("step1"));
    let (_engine, context) = start_completed(&workflow, Vars::new()).await;
    Context::scope(&context, || {
        assert_eq!(env.eval::<String>("$env.TOKEN").unwrap(), "abc");
    });
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_task_get_value() {
    let env = Environment::new();
    let workflow = Workflow::new()
        .with_var("a", 10)
        .with_step(|step| step.with_id("step1"));
    let (_engine, context) = start_completed(&workflow, Vars::new()).await;
    Context::scope(&context, || {
        assert_eq!(env.eval::<i64>("a").unwrap(), 10);
    });
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_task_get_var_not_exists() {
    let env = Environment::new();
    let workflow = Workflow::new().with_step(|step| step.with_id("step1"));
    let (_engine, context) = start_completed(&workflow, Vars::new()).await;
    Context::scope(&context, || {
        assert!(env.eval::<serde_json::Value>("not_exists").is_err());
    });
}

/// A run with no timeout carries no `#cost` datum, so `$cost_in` reads the
/// acting task's elapsed cost instead of a frozen timeout marker.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_cost_without_a_timeout_reads_the_elapsed_cost() {
    let env = Environment::new();
    let workflow = Workflow::new().with_step(|step| step.with_id("step1"));
    let (_engine, context) = start_completed(&workflow, Vars::new()).await;
    Context::scope(&context, || {
        assert!(env.eval::<bool>("$cost_in('0s')").unwrap());
        assert!(!env.eval::<bool>("$cost_in('100000d')").unwrap());
    });
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_task_get_fn_not_exists() {
    let env = Environment::new();
    let workflow = Workflow::new().with_step(|step| step.with_id("step1"));
    let (_engine, context) = start_completed(&workflow, Vars::new()).await;
    Context::scope(&context, || {
        assert_eq!(
            env.eval::<serde_json::Value>("$get('not_exists')").unwrap(),
            serde_json::Value::Null
        );
    });
}

/// A name the expression builds itself is the one thing `$get` is for:
/// everything else is read by its own name — `a > b`, `step1.total`,
/// `secrets.TOKEN` — which is what an expression is supposed to look like.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_get_a_name_the_expression_builds() {
    let env = Environment::new();
    let workflow = Workflow::new()
        .with_var("prefix", "var")
        .with_var("var_a", 7)
        .with_var("var_b", 9)
        .with_step(|step| step.with_id("step1").with_var("total", 8));
    let (_engine, context) = start_completed(&workflow, Vars::new()).await;
    Context::scope(&context, || {
        // Two vars by name: the condition a workflow is written as.
        assert!(env.eval::<bool>("var_b > var_a").unwrap());
        assert_eq!(env.eval::<i64>("var_a + var_b").unwrap(), 16);
        // The same comparison, with the name built at runtime.
        assert_eq!(env.eval::<i64>("$get(prefix + '_a')").unwrap(), 7);
        assert!(env.eval::<bool>("$get(prefix + '_b') > var_a").unwrap());
    });
}

/// Expressions are read-only: the setters are gone and `$env` cannot be
/// assigned to. Variables change only through a package's returned outputs.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_expressions_are_read_only() {
    let env = Environment::new();
    let workflow = Workflow::new()
        .with_var("a", 10)
        .with_step(|step| step.with_id("step1"));
    let (_engine, context) = start_completed(&workflow, Vars::new()).await;
    Context::scope(&context, || {
        for source in [
            "$set('a', 100)",
            "$set_process_var('a', 100)",
            "$set_step_value('step1', 'a', 100)",
            "$env.TEST1 = 'value'",
        ] {
            assert!(
                env.eval::<serde_json::Value>(source).is_err(),
                "{source} must be rejected"
            );
        }
        assert_eq!(context.task().data().get::<i64>("a"), Some(10));
    });
}

/// The engine's private env keys (the process owner credential and its
/// workdir) are not workflow state: `$env` must not read them, or a model
/// could widen its own scope authority.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_private_keys_are_engine_only() {
    let env = Environment::new();
    let workflow = Workflow::new().with_step(|step| step.with_id("step1"));
    let (_engine, context) = start_completed(&workflow, Vars::new()).await;
    context
        .proc
        .with_env_mut(|env| env.set(crate::utils::consts::PROC_OWNER, "forged"));

    Context::scope(&context, || {
        let read =
            env.eval::<serde_json::Value>(&format!("$env.{}", crate::utils::consts::PROC_OWNER));
        assert!(read.is_err(), "private key must not be readable");
    });
}

/// A workflow's declared `env` is readable as `$env.X` and cannot be changed
/// at run time.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_workflow_env_is_read_only() {
    let env = Environment::new();
    let workflow = Workflow::new()
        .with_env("TEST1", "value")
        .with_step(|step| step.with_id("step1"));
    let (_engine, context) = start_completed(&workflow, Vars::new()).await;
    Context::scope(&context, || {
        assert_eq!(env.eval::<String>("$env.TEST1").unwrap(), "value");
        assert!(
            env.eval::<serde_json::Value>("$env.TEST1 = 'other'")
                .is_err()
        );
    });
}

/// The directory a process runs in has a readable name of its own —
/// `$env.WORK_DIR` — answered from the process rather than stored.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_work_dir_names_the_process_directory() {
    let env = Environment::new();
    let workflow = Workflow::new().with_step(|step| step.with_id("step1"));
    let (_engine, context) = start_completed(&workflow, Vars::new()).await;
    let dir = std::env::temp_dir().join(format!("acts_workdir_{}", crate::utils::longid()));
    context
        .proc
        .with_env_mut(|env| env.set(consts::PROC_WORKDIR, &dir));

    Context::scope(&context, || {
        assert_eq!(
            env.eval::<String>("$env.WORK_DIR").unwrap(),
            dir.display().to_string()
        );
        assert_eq!(
            context.get_env::<std::path::PathBuf>(consts::ENV_WORK_DIR),
            Some(dir.clone())
        );
    });
    assert_eq!(context.proc.workdir(), Some(dir));
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_user_var_get_from_context() {
    #[derive(Clone)]
    struct MyVarPlugin;

    impl ActUserVar for MyVarPlugin {
        fn name(&self) -> String {
            "test".to_string()
        }
    }

    let engine = Engine::builder().start().await.unwrap();
    engine
        .executor(&crate::Principal::unrestricted())
        .ext()
        .register_var(&MyVarPlugin, Some("test"))
        .unwrap();
    let env = engine.runtime().env().clone();

    let sig = engine.signal(());
    let done = sig.clone();
    engine.channel().on_complete(move |_| {
        let done = done.clone();
        async move { done.close() }
    });

    let workflow = Workflow::new().with_step(|step| step.with_id("step1"));
    let pid = engine
        .runtime()
        .start(
            &workflow,
            Vars::new().with("test", Vars::new().with("var1", 10)),
        )
        .await
        .unwrap();
    sig.recv().await;
    let context = completed_context(&engine, &pid).await;
    Context::scope(&context, || {
        assert_eq!(env.eval::<i32>("test.var1").unwrap(), 10);
    });
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_user_var_get_default() {
    #[derive(Clone)]
    struct MyVarPlugin;

    impl ActUserVar for MyVarPlugin {
        fn name(&self) -> String {
            "test".to_string()
        }

        fn default_data(&self) -> Option<Vars> {
            Some(Vars::new().with("var1", 5))
        }
    }

    let engine = Engine::builder().start().await.unwrap();
    engine
        .executor(&crate::Principal::unrestricted())
        .ext()
        .register_var(&MyVarPlugin, Some("test"))
        .unwrap();
    let env = engine.runtime().env().clone();

    let sig = engine.signal(());
    let done = sig.clone();
    engine.channel().on_complete(move |_| {
        let done = done.clone();
        async move { done.close() }
    });

    let workflow = Workflow::new().with_step(|step| step.with_id("step1"));
    let pid = engine
        .runtime()
        .start(&workflow, Vars::new())
        .await
        .unwrap();
    sig.recv().await;
    let context = completed_context(&engine, &pid).await;
    Context::scope(&context, || {
        assert_eq!(env.eval::<i32>("test.var1").unwrap(), 5);
    });
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_user_var_secrets_get() {
    let env = Environment::new();
    let workflow = Workflow::new().with_step(|step| step.with_id("step1"));
    let (_engine, context) = start_completed(
        &workflow,
        Vars::new().with("secrets", Vars::new().with("TOKEN", "my_token")),
    )
    .await;
    Context::scope(&context, || {
        assert_eq!(env.eval::<String>("secrets.TOKEN").unwrap(), "my_token");
    });
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_user_var_os_get() {
    let env = Environment::new();
    let result = env.eval::<String>("$os").unwrap();
    assert!(["linux", "windows", "macos"].contains(&result.as_str()));
}

/// Each evaluation derives a fresh CEL scope from the shared function root:
/// variables injected for one task are not visible to a later evaluation that
/// runs against a different task.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_eval_scopes_do_not_leak_vars() {
    let env = Environment::new();

    let w1 = Workflow::new()
        .with_var("a", 1)
        .with_step(|step| step.with_id("step1"));
    let (_e1, c1) = start_completed(&w1, Vars::new()).await;
    Context::scope(&c1, || assert_eq!(env.eval::<i64>("a").unwrap(), 1));

    let w2 = Workflow::new().with_step(|step| step.with_id("step1"));
    let (_e2, c2) = start_completed(&w2, Vars::new()).await;
    Context::scope(&c2, || assert!(env.eval::<i64>("a").is_err()));
}

/// A headless context whose scope resolves names from the run's shared
/// aggregate, prepared exactly like an effect. The run itself comes from the
/// crate-wide [`FlowFixture`].
async fn shared_context<F>(workflow: &Workflow, node: &str, mutate: F) -> (FlowFixture, Context)
where
    F: FnOnce(&mut crate::scheduler::ProcessSnapshot),
{
    shared_context_with(workflow, node, Vars::new(), mutate).await
}

/// [`shared_context`] with the run's start vars (the business `actor` included).
async fn shared_context_with<F>(
    workflow: &Workflow,
    node: &str,
    vars: Vars,
    mutate: F,
) -> (FlowFixture, Context)
where
    F: FnOnce(&mut crate::scheduler::ProcessSnapshot),
{
    let mut fixture = FlowFixture::deploy(workflow).await;
    let pid = fixture.start_with_pid("envshared", vars).await.unwrap();
    let runtime = fixture.engine().runtime();
    let mut snapshot = runtime.workers().snapshot(&pid).await.unwrap().unwrap();
    mutate(&mut snapshot);
    let task_id = snapshot
        .tasks
        .keys()
        .find(|id| id.node.as_str() == node)
        .cloned()
        .expect("the acting execution exists");
    let spec = crate::scheduler::ScopeSpec {
        process_id: snapshot.process_id.clone(),
        node: node.to_string(),
        task_id,
        model: workflow.clone(),
        pushed: None,
        vars: Vec::new(),
        snapshot: Some(std::sync::Arc::new(snapshot)),
        env: Vec::new(),
        owner: crate::ScopePolicy::deny_all(),
        task_owner: None,
    };
    let (_scope, _task, ctx) = crate::scheduler::headless_scope(&runtime, &spec).unwrap();
    ctx.prepare().await.unwrap();
    (fixture, ctx)
}

/// `$data` is the local overlay; parent/root values are read from the shared
/// chain on demand, never copied into the local map.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_data_is_local_and_parent_root_resolve_lazily() {
    let env = Environment::new();
    let workflow = Workflow::new()
        .with_id("env-lazy-vars")
        .with_var("root", 7)
        .with_var("shadow", 1)
        .with_step(|step| {
            step.with_id("s1")
                .with_var("shadow", 2)
                .with_uses(crate::utils::test::USES_IRQ, Vars::new().with("key", "a"))
        })
        .with_step(|step| {
            step.with_id("s2")
                .with_uses(crate::utils::test::USES_IRQ, Vars::new().with("key", "b"))
        });
    let (fixture, ctx) = shared_context(&workflow, "s2", |_| {}).await;
    Context::scope(&ctx, || {
        assert!(ctx.task().data().get_value("root").is_none());
        assert_eq!(env.eval::<i64>("root").unwrap(), 7);
        assert_eq!(env.eval::<i64>("shadow").unwrap(), 1);
        assert_eq!(env.eval::<serde_json::Value>("$data()").unwrap(), json!({}));
    });
    fixture.close().await;
}

/// `$parent` is the *previous flow execution* (step1 when evaluating step2),
/// and `$root` is the workflow root's data. Both are engine-scope objects, not
/// local data: `$data()` stays empty and a local shadow never changes what
/// they answer.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_parent_and_root_resolve_their_scopes() {
    let env = Environment::new();
    let workflow = Workflow::new()
        .with_id("env-parent-root")
        .with_var("root", 7)
        .with_var("shadow", 1)
        .with_step(|step| {
            step.with_id("s1")
                .with_var("manager", "u1")
                .with_uses(crate::utils::test::USES_IRQ, Vars::new().with("key", "a"))
        })
        .with_step(|step| {
            step.with_id("s2")
                .with_var("shadow", 2)
                .with_uses(crate::utils::test::USES_IRQ, Vars::new().with("key", "b"))
        });
    let (fixture, ctx) = shared_context(&workflow, "s2", |_| {}).await;
    Context::scope(&ctx, || {
        assert_eq!(
            env.eval::<serde_json::Value>("$parent").unwrap(),
            json!({ "manager": "u1" }),
            "the parent is the preceding step, not the root"
        );
        assert_eq!(env.eval::<String>("$parent.manager").unwrap(), "u1");
        let root = env.eval::<serde_json::Value>("$root").unwrap();
        assert_eq!(root["root"], json!(7));
        assert_eq!(root["shadow"], json!(1));
        assert_eq!(env.eval::<i64>("$root.root").unwrap(), 7);
        // The local overlay still wins over the root for a bare name.
        assert_eq!(env.eval::<i64>("shadow").unwrap(), 2);
        // The scope objects are not workflow data: the local overlay holds
        // only the step's own declared var.
        assert_eq!(
            env.eval::<serde_json::Value>("$data()").unwrap(),
            json!({ "shadow": 2 })
        );
    });
    fixture.close().await;
}

/// A bare step id and the `$step_*` helpers read a previous execution's data,
/// and `$inputs` projects predecessor outputs plus the step's own vars without
/// copying either into the local map.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_step_id_and_inputs_read_previous_execution() {
    let env = Environment::new();
    let workflow = Workflow::new()
        .with_id("env-step-id")
        .with_step(|step| {
            step.with_id("s1")
                .with_uses(crate::utils::test::USES_IRQ, Vars::new().with("key", "a"))
        })
        .with_step(|step| {
            step.with_id("s2")
                .with_var("own", 5)
                .with_uses(crate::utils::test::USES_IRQ, Vars::new().with("key", "b"))
        });
    let (fixture, ctx) = shared_context(&workflow, "s2", |snapshot| {
        let s1 = snapshot
            .tasks
            .keys()
            .find(|id| id.node.as_str() == "s1")
            .cloned()
            .unwrap();
        snapshot
            .variables
            .insert((s1, "a".to_string()), "5".to_string());
    })
    .await;
    Context::scope(&ctx, || {
        assert!(ctx.task().data().get_value("a").is_none());
        assert_eq!(env.eval::<i64>("s1.a").unwrap(), 5);
        assert_eq!(env.eval::<i64>("$step_value('s1', 'a')").unwrap(), 5);
        assert_eq!(
            env.eval::<serde_json::Value>("$step_data('s1')").unwrap()["a"],
            json!(5)
        );
        assert_eq!(
            env.eval::<serde_json::Value>("$step_inputs('s1')").unwrap()["a"],
            json!(5)
        );
        let inputs = env.eval::<serde_json::Value>("$inputs()").unwrap();
        assert_eq!(inputs["a"], json!(5));
        assert_eq!(inputs["own"], json!(5));
        let steps = env.eval::<serde_json::Value>("$steps()").unwrap();
        let steps = steps.as_array().unwrap();
        assert!(steps.contains(&json!("s1")));
        assert!(steps.contains(&json!("s2")));
    });
    fixture.close().await;
}

// ---- the business actor: $initiator / $actor / $previous_approver ----

/// `$initiator` is the business `actor` the start carried — never the ACL
/// subject — and `$actor` falls back to it before any decision.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_initiator_reads_the_start_actor() {
    let env = Environment::new();
    let workflow = Workflow::new().with_id("env-initiator").with_step(|step| {
        step.with_id("s1")
            .with_uses(crate::utils::test::USES_IRQ, Vars::new().with("key", "a"))
    });
    let (fixture, ctx) =
        shared_context_with(&workflow, "s1", Vars::new().with("actor", "biz-1"), |_| {}).await;
    Context::scope(&ctx, || {
        assert_eq!(env.eval::<String>("$initiator").unwrap(), "biz-1");
        assert_eq!(env.eval::<String>("$actor").unwrap(), "biz-1");
        assert_eq!(
            env.eval::<serde_json::Value>("$previous_approver(0)")
                .unwrap(),
            json!(null)
        );
    });
    fixture.close().await;
}

/// Without a start `actor`, the ACL subject is not substituted: the business
/// actor is simply absent.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_initiator_without_a_start_actor_is_absent() {
    let env = Environment::new();
    let workflow = Workflow::new()
        .with_id("env-initiator-absent")
        .with_step(|step| {
            step.with_id("s1")
                .with_uses(crate::utils::test::USES_IRQ, Vars::new().with("key", "a"))
        });
    let (fixture, ctx) = shared_context(&workflow, "s1", |_| {}).await;
    Context::scope(&ctx, || {
        assert_eq!(
            env.eval::<serde_json::Value>("$initiator").unwrap(),
            json!(null)
        );
        assert_eq!(
            env.eval::<serde_json::Value>("$actor").unwrap(),
            json!(null)
        );
    });
    fixture.close().await;
}

/// Each act decision records its business `actor`: `$actor` is the newest
/// decision's actor and `$previous_approver(0)` the one before it.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn env_actor_follows_the_business_decisions() {
    let workflow = Workflow::new()
        .with_id("env-actor-chain")
        .with_step(|step| {
            step.with_id("s1")
                .with_uses(crate::utils::test::USES_IRQ, Vars::new().with("key", "a"))
        })
        .with_step(|step| {
            step.with_id("s2")
                .with_uses(crate::utils::test::USES_IRQ, Vars::new().with("key", "b"))
        })
        .with_step(|step| {
            step.with_id("s3").with_uses(
                crate::utils::test::USES_IRQ,
                Vars::new()
                    .with("key", "c")
                    .with("initiator", "${{ $initiator }}")
                    .with("actor", "${{ $actor }}")
                    .with("previous", "${{ $previous_approver(0) }}"),
            )
        });
    let mut fixture = FlowFixture::deploy(&workflow).await;
    fixture.start(Vars::new().with("actor", "starter")).await;

    let s1 = fixture.wait_created("s1").await;
    fixture
        .complete(&s1.pid, &s1.tid, Vars::new().with("actor", "u1"))
        .await;
    let s2 = fixture.wait_created("s2").await;
    fixture
        .complete(&s2.pid, &s2.tid, Vars::new().with("actor", "u2"))
        .await;

    let s3 = fixture.wait_created("s3").await;
    let params = s3.params().expect("the resolved params");
    assert_eq!(
        params.get::<String>("initiator").as_deref(),
        Some("starter")
    );
    assert_eq!(params.get::<String>("actor").as_deref(), Some("u2"));
    assert_eq!(params.get::<String>("previous").as_deref(), Some("u1"));
    fixture.close().await;
}
