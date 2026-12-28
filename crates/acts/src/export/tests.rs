use crate::{
    ActSchema, ChannelOptions, Engine, Message, Signal, Variant, VariantTypes, Vars, Workflow,
    data::{self, Package},
    event::MessageState,
    store::query::*,
    utils::{self, consts, test::USES_IRQ, test::USES_SET},
};
use parking_lot::Mutex;
use serde_json::json;
use std::sync::Arc;

use serial_test::serial;

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_publish_ok() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let pack = data::Package {
        id: "pack1".to_string(),
        desc: "desc".to_string(),
        icon: "icon".to_string(),
        doc: "doc".to_string(),
        version: "0.1.0".to_string(),
        schema: "{}".to_string(),
        run_as: crate::ActRunAs::Func,
        resources: "[]".to_string(),
        catalog: crate::package::ActPackageCatalog::Core,
        ..Default::default()
    };

    let result = manager.pack().publish(&pack).await;

    assert!(result.is_ok());
    assert!(manager.pack().publish(&pack).await.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_deploy_ok() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let model = Workflow::new()
        .with_id(&utils::longid())
        .with_step(|step| step.with_uses(USES_IRQ, Vars::new().with("key", "test")));

    let result = manager.model().deploy(&model, None).await;

    assert!(result.is_ok());
    assert!(manager.model().get(&model.id, "text").await.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_deploy_many_times() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let model = Workflow::new()
        .with_id(&utils::longid())
        .with_step(|step| step.with_id("step1"));

    let mut result = true;
    for _ in 0..10 {
        let state = manager.model().deploy(&model, None).await;
        result &= state.is_ok();
    }
    assert!(result);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_deploy_no_model_id_error() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let model = Workflow::new().with_step(|step| step.with_id("step1"));

    let result = manager.model().deploy(&model, None).await;
    assert!(result.is_err());
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_deploy_dup_id_error() {
    let engine = Engine::builder().start().await.unwrap();
    let executor = engine.executor(&crate::Principal::unrestricted());
    let model = Workflow::new()
        .with_id(&utils::longid())
        .with_step(|step| step.with_id("step1"))
        .with_step(|step| step.with_id("step1"));

    let result = executor.model().deploy(&model, None).await;
    assert!(result.is_err());
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn engine_executor_start_no_pid() {
    let engine = Engine::builder().start().await.unwrap();
    let executor = engine.executor(&crate::Principal::unrestricted());

    let mid = utils::longid();
    let workflow = Workflow::new()
        .with_id(&mid)
        .with_step(|step| step.with_uses(USES_IRQ, Vars::new().with("key", "test")));
    engine
        .executor(&crate::Principal::unrestricted())
        .model()
        .deploy(&workflow, None)
        .await
        .unwrap();
    let options = Vars::new();
    let result = executor.proc().start(&workflow.id, options).await;
    assert!(result.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn engine_executor_start_with_pid() {
    let engine = Engine::builder().start().await.unwrap();
    let executor = engine.executor(&crate::Principal::unrestricted());

    let mid = utils::longid();
    let workflow = Workflow::new()
        .with_id(&mid)
        .with_step(|step| step.with_uses(USES_IRQ, Vars::new().with("key", "test")));
    engine
        .executor(&crate::Principal::unrestricted())
        .model()
        .deploy(&workflow, None)
        .await
        .unwrap();
    let mut options = Vars::new();
    options.insert("pid".to_string(), "123".into());
    let result = executor.proc().start(&workflow.id, options).await;
    assert!(result.is_ok());

    let start = result.unwrap();

    assert_eq!(start.pid(), "123");
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_executor_start_empty_pid() {
    let engine = Engine::builder().start().await.unwrap();
    let executor = engine.executor(&crate::Principal::unrestricted());

    let mid = utils::longid();
    let workflow = Workflow::new()
        .with_id(&mid)
        .with_step(|step| step.with_uses(USES_IRQ, Vars::new().with("key", "test")));

    engine
        .executor(&crate::Principal::unrestricted())
        .model()
        .deploy(&workflow, None)
        .await
        .unwrap();
    let mut options = Vars::new();
    options.insert("pid".to_string(), "".into());
    let result = executor.proc().start(&workflow.id, options).await;
    assert_eq!(
        result.err().unwrap().to_string(),
        "external process id cannot be empty"
    );
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_executor_start_dup_pid_error() {
    let engine = Engine::builder().start().await.unwrap();
    let executor = engine.executor(&crate::Principal::unrestricted());

    let pid = utils::longid();
    let mid = utils::longid();
    let model = Workflow::new()
        .with_id(&mid)
        .with_step(|step| step.with_uses(USES_IRQ, Vars::new().with("key", "test")));

    engine
        .executor(&crate::Principal::unrestricted())
        .model()
        .deploy(&model, None)
        .await
        .expect("fail to deploy workflow");
    let mut options = Vars::new();
    options.insert("pid".to_string(), json!(pid.to_string()));
    // The aggregate is the pid's existence record: the first start takes it,
    // the second is refused. No row participates in the decision.
    executor
        .proc()
        .start(&model.id, options.clone())
        .await
        .expect("the first start takes the pid");
    let result = executor.proc().start(&model.id, options).await;
    assert!(result.is_err());
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_executor_start_from_yaml() {
    let engine = Engine::builder().start().await.unwrap();
    let executor = engine.executor(&crate::Principal::unrestricted());
    let mid = utils::longid();
    let model = Workflow::new()
        .with_id(&mid)
        .with_step(|step| step.with_uses(USES_IRQ, Vars::new().with("key", "test")))
        .to_yml()
        .unwrap();

    let result = executor
        .proc()
        .start_from_model(&model, "yaml", Vars::new())
        .await;
    assert!(result.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_executor_start_from_json() {
    let engine = Engine::builder().start().await.unwrap();
    let executor = engine.executor(&crate::Principal::unrestricted());
    let mid = utils::longid();
    let model = Workflow::new()
        .with_id(&mid)
        .with_step(|step| step.with_uses(USES_IRQ, Vars::new().with("key", "test")))
        .to_json()
        .unwrap();

    let result = executor
        .proc()
        .start_from_model(&model, "json", Vars::new())
        .await;
    assert!(result.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_executor_start_with_inputs_schema_ok() {
    let engine = Engine::builder().start().await.unwrap();
    let executor = engine.executor(&crate::Principal::unrestricted());
    let mid = utils::longid();
    let workflow = Workflow::new()
        .with_id(&mid)
        .with_inputs(ActSchema::Multiple(vec![Variant::create(
            "a",
            json!("string"),
        )]))
        .with_step(|step| step.with_uses(USES_IRQ, Vars::new().with("key", "test")));
    engine
        .executor(&crate::Principal::unrestricted())
        .model()
        .deploy(&workflow, None)
        .await
        .unwrap();
    let result = executor
        .proc()
        .start(&mid, Vars::new().with("a", "abc"))
        .await;
    assert!(result.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_executor_start_with_inputs_schema_err() {
    let engine = Engine::builder().start().await.unwrap();
    let executor = engine.executor(&crate::Principal::unrestricted());
    let mid = utils::longid();
    let workflow = Workflow::new()
        .with_id(&mid)
        .with_inputs(ActSchema::Multiple(vec![Variant::create(
            "a",
            json!("string"),
        )]))
        .with_step(|step| step.with_uses(USES_IRQ, Vars::new().with("key", "test")));
    engine
        .executor(&crate::Principal::unrestricted())
        .model()
        .deploy(&workflow, None)
        .await
        .unwrap();
    let result = executor
        .proc()
        .start(&mid, Vars::new().with("a", 100))
        .await;
    assert!(result.is_err());
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_executor_start_with_outputs_schema_err() {
    let engine = Engine::builder().start().await.unwrap();
    let executor = engine.executor(&crate::Principal::unrestricted());
    let mid = utils::longid();
    let workflow = Workflow::new()
        .with_id(&mid)
        .with_expose(Variant::new().name("a").r#type(VariantTypes::Number));
    engine
        .executor(&crate::Principal::unrestricted())
        .model()
        .deploy(&workflow, None)
        .await
        .unwrap();

    let (s1, s2) = Signal::new(None).double();
    engine.channel().on_error(move |e| {
        let s2 = s2.clone();
        async move {
            s2.send(e.inputs.get::<String>("message"));
        }
    });
    executor
        .proc()
        .start(&mid, Vars::new().with("a", "abc"))
        .await
        .unwrap();

    let ret = s1.recv().await;
    assert!(ret.is_some());
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_executor_start_from_empty_fmt() {
    let engine = Engine::builder().start().await.unwrap();
    let executor = engine.executor(&crate::Principal::unrestricted());
    let mid = utils::longid();
    let model = Workflow::new()
        .with_id(&mid)
        .with_step(|step| step.with_uses(USES_IRQ, Vars::new().with("key", "test")))
        .to_json()
        .unwrap();

    let result = executor
        .proc()
        .start_from_model(&model, "", Vars::new())
        .await;
    assert!(result.is_err());
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_executor_start_from_error_fmt() {
    let engine = Engine::builder().start().await.unwrap();
    let executor = engine.executor(&crate::Principal::unrestricted());
    let mid = utils::longid();
    let model = Workflow::new()
        .with_id(&mid)
        .with_step(|step| step.with_uses(USES_IRQ, Vars::new().with("key", "test")))
        .to_json()
        .unwrap();

    let result = executor
        .proc()
        .start_from_model(&model, "xml", Vars::new())
        .await;
    assert!(result.is_err());
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_models_get_count() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let mut model = Workflow::new().with_step(|step| step.with_id("step1"));

    for _ in 0..5 {
        model.set_id(&utils::longid());
        manager.model().deploy(&model, None).await.unwrap();
    }

    let result = manager
        .model()
        .list(&Query::new().offset(0).limit(10))
        .await
        .unwrap();
    assert_eq!(result.count, 5);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_models_order() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let mut model = Workflow::new().with_step(|step| step.with_id("step1"));

    for i in 0..5 {
        model.set_id(&utils::longid());
        model.name = format!("model-{}", i + 1);
        manager.model().deploy(&model, None).await.unwrap();
    }

    let result = manager
        .model()
        .list(&Query::new().order("timestamp", Sort::Desc))
        .await
        .unwrap();
    assert_eq!(result.rows.first().unwrap().name, "model-5");
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_models_get_rows() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let mut model = Workflow::new().with_step(|step| step.with_id("step1"));

    for _ in 0..5 {
        model.set_id(&utils::longid());
        manager.model().deploy(&model, None).await.unwrap();
    }

    let result = manager
        .model()
        .list(&Query::new().offset(4).limit(10))
        .await
        .unwrap();
    assert_eq!(result.rows.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_models_query() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let mut model = Workflow::new().with_step(|step| step.with_id("step1"));

    for i in 0..5 {
        model.set_id(&utils::longid());
        model.name = format!("model-{}", i + 1);
        manager.model().deploy(&model, None).await.unwrap();
    }

    let result = manager
        .model()
        .list(&Query::new().filter(Filter::and().expr(Expr::eq("name", "model-3"))))
        .await
        .unwrap();
    assert_eq!(result.rows.len(), 1);
    assert_eq!(result.rows.first().unwrap().name, "model-3");
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_model_get_text() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let mut model = Workflow::new().with_step(|step| step.with_id("step1"));

    model.set_id(&utils::longid());
    manager.model().deploy(&model, None).await.unwrap();

    let result = manager.model().get(&model.id, "text").await.unwrap();
    assert_eq!(result.id, model.id);
    assert!(!result.data.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_model_get_tree() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let mut model = Workflow::new().with_step(|step| step.with_id("step1"));

    model.set_id(&utils::longid());
    manager.model().deploy(&model, None).await.unwrap();

    let result = manager.model().get(&model.id, "tree").await.unwrap();
    assert_eq!(result.id, model.id);
    assert_eq!(
        result.data,
        format!(
            "workflow id:{} name=  next=nil\n└── step id:step1 name=  next=nil\n",
            model.id
        )
    );
}

/// `model:graph` answers the declared workflow, branches and steps without
/// run state, with the same `GraphNode` shape `proc:graph` uses.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_model_graph_lists_declared_nodes() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let model = Workflow::new()
        .with_id("graph-declared")
        .with_name("Graph Declared")
        .with_step(|step| {
            step.with_id("s1")
                .with_name("first")
                .with_var("token", 7)
                .with_branch(|branch| {
                    branch
                        .with_id("b1")
                        .with_name("left")
                        .with_if("true")
                        .with_step(|inner| {
                            inner
                                .with_id("inner")
                                .with_uses("acts.core.msg", Vars::new())
                        })
                })
        })
        .with_step(|step| step.with_id("s2").with_name("second"));
    manager.model().deploy(&model, None).await.unwrap();

    let graph = manager.model().graph(&model.id).await.unwrap();
    assert_eq!(graph.id, "graph-declared");
    assert_eq!(graph.name, "Graph Declared");
    assert_eq!(
        graph
            .nodes
            .iter()
            .map(|node| (node.nid.as_str(), node.kind.as_str()))
            .collect::<Vec<_>>(),
        vec![
            ("$", "workflow"),
            ("s1", "step"),
            ("b1", "branch"),
            ("inner", "step"),
            ("s2", "step"),
        ]
    );
    assert_eq!(
        graph
            .nodes
            .iter()
            .map(|node| node.parent.as_deref())
            .collect::<Vec<_>>(),
        vec![None, Some("$"), Some("s1"), Some("b1"), Some("$")]
    );
    assert_eq!(
        graph
            .nodes
            .iter()
            .map(|node| node.order)
            .collect::<Vec<_>>(),
        vec![0, 1, 2, 3, 4]
    );
    assert_eq!(graph.nodes[1].vars[0].name, "token");
    assert_eq!(graph.nodes[1].vars[0].value, json!(7));
    assert_eq!(graph.nodes[3].uses.as_deref(), Some("acts.core.msg"));
    for node in &graph.nodes {
        assert!(!node.r#virtual);
        assert!(node.tid.is_none());
        assert!(node.parent_tid.is_none());
        assert!(node.state.is_none());
        assert!(node.generation.is_none());
        assert!(node.messages.is_empty());
    }

    // Container inline acts appear as the kernel-materialized virtual nodes
    // with the ids the run's messages will carry.
    let container = Workflow::new()
        .with_id("container-graph")
        .with_step(|step| {
            step.with_id("box").with_uses(
                "acts.core.block",
                Vars::new().with("mode", "sequence").with(
                    "steps",
                    vec![
                        crate::model::Step::new()
                            .with_id("inline")
                            .with_uses("acts.core.msg", Vars::new()),
                    ],
                ),
            )
        });
    manager.model().deploy(&container, None).await.unwrap();
    let graph = manager.model().graph(&container.id).await.unwrap();
    let branch = graph
        .nodes
        .iter()
        .find(|node| node.nid == "box#acts")
        .expect("the materialized container branch");
    assert_eq!(branch.kind, "branch");
    assert!(branch.r#virtual);
    assert_eq!(branch.parent.as_deref(), Some("box"));
    let inline = graph
        .nodes
        .iter()
        .find(|node| node.nid == "inline")
        .expect("the inline act");
    assert_eq!(inline.parent.as_deref(), Some("box#acts"));

    assert!(matches!(
        manager.model().graph("no-such-model").await,
        Err(crate::ActError::NotFound(_))
    ));
    engine.close().await;
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_model_remove() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let mut model = Workflow::new().with_step(|step| step.with_id("step1"));

    model.set_id(&utils::longid());
    manager.model().deploy(&model, None).await.unwrap();

    manager.model().rm(&model.id).await.unwrap();
    assert_eq!(
        manager
            .model()
            .list(&Query::new().offset(0).limit(10))
            .await
            .unwrap()
            .count,
        0
    );
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_model_remove_with_events() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let mut model = Workflow::new()
        .with_trigger(|t| t.with_id("event1").with_kind("manual"))
        .with_trigger(|t| t.with_id("event2").with_kind("manual"))
        .with_step(|step| step.with_id("step1"));

    model.set_id(&utils::longid());
    manager.model().deploy(&model, None).await.unwrap();

    assert_eq!(
        manager
            .evt()
            .list(&Query::new().filter(Filter::and().expr(Expr::eq(consts::MODEL_ID, &model.id))))
            .await
            .unwrap()
            .count,
        2
    );

    manager.model().rm(&model.id).await.unwrap();
    assert_eq!(
        manager
            .model()
            .list(&Query::new().offset(0).limit(10))
            .await
            .unwrap()
            .count,
        0
    );
    assert_eq!(
        manager
            .evt()
            .list(&Query::new().filter(Filter::and().expr(Expr::eq(consts::MODEL_ID, &model.id))))
            .await
            .unwrap()
            .count,
        0
    );
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_tasks_count() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let model = Workflow::new().with_step(|step| {
        step.with_id("step1")
            .with_uses(USES_IRQ, Vars::new().with("key", "act1"))
    });

    let rt = engine.runtime();
    let sig = engine.signal(());
    let s1 = sig.clone();
    engine.channel().on_message(move |e| {
        let s1 = s1.clone();
        async move {
            if e.is_params_key("act1") {
                s1.close()
            }
        }
    });
    let pid = utils::longid();
    let mut vars = Vars::new();
    vars.insert("uid".to_string(), json!("u1"));
    vars.insert("pid".to_string(), json!(pid));

    rt.start(&model, vars).await.unwrap();
    sig.recv().await;
    engine.runtime().flush_writer().await.unwrap();

    let tasks = manager
        .task()
        .list(
            &Query::new()
                .filter(Filter::and().expr(Expr::eq("pid", &pid)))
                .offset(0)
                .limit(10),
        )
        .await
        .unwrap();
    // The kernel folds an act into the step that owns it, so a one-step
    // workflow projects two rows: the root and the step (the legacy read
    // model had a row per step *and* per act).
    assert_eq!(tasks.count, 2);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_tasks_offset_in_range() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let model = Workflow::new().with_step(|step| {
        step.with_id("step1")
            .with_uses(USES_IRQ, Vars::new().with("key", "act1"))
    });

    let rt = engine.runtime();
    let sig = engine.signal(());
    let s1 = sig.clone();
    engine.channel().on_message(move |e| {
        let s1 = s1.clone();
        async move {
            if e.is_params_key("act1") {
                s1.close()
            }
        }
    });
    let pid = utils::longid();
    let mut vars = Vars::new();
    vars.insert("uid".to_string(), json!("u1"));
    vars.insert("pid".to_string(), json!(pid));

    rt.start(&model, vars).await.unwrap();
    sig.recv().await;
    engine.runtime().flush_writer().await.unwrap();

    let tasks = manager
        .task()
        .list(
            &Query::new()
                .filter(Filter::and().expr(Expr::eq("pid", &pid)))
                .offset(1)
                .limit(10),
        )
        .await
        .unwrap();
    assert_eq!(tasks.rows.len(), 1); // 3 means the tasks with workflow step act
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_tasks_offset_out_range() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let model = Workflow::new().with_step(|step| {
        step.with_id("step1")
            .with_uses(USES_IRQ, Vars::new().with("key", "act1"))
    });

    let rt = engine.runtime();
    let sig = engine.signal(());
    let s1 = sig.clone();
    engine.channel().on_message(move |e| {
        let s1 = s1.clone();
        async move {
            if e.is_params_key("act1") {
                s1.close()
            }
        }
    });
    let pid = utils::longid();
    let mut vars = Vars::new();
    vars.insert("uid".to_string(), json!("u1"));
    vars.insert("pid".to_string(), json!(pid));

    rt.start(&model, vars).await.unwrap();
    sig.recv().await;
    engine.runtime().flush_writer().await.unwrap();

    let tasks = manager
        .task()
        .list(
            &Query::new()
                .filter(Filter::and().expr(Expr::eq("pid", &pid)))
                .offset(1000)
                .limit(10),
        )
        .await
        .unwrap();
    assert_eq!(tasks.rows.len(), 0); // 3 means the tasks with workflow step act
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_tasks_query() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let model = Workflow::new().with_step(|step| {
        step.with_id("step1")
            .with_uses(USES_IRQ, Vars::new().with("key", "act1"))
    });

    let rt = engine.runtime();
    let sig = engine.signal(());
    let s1 = sig.clone();
    engine.channel().on_message(move |e| {
        let s1 = s1.clone();
        async move {
            if e.is_params_key("act1") {
                s1.close()
            }
        }
    });
    let pid = utils::longid();
    let mut vars = Vars::new();
    vars.insert("uid".to_string(), json!("u1"));
    vars.insert("pid".to_string(), json!(pid));

    rt.start(&model, vars).await.unwrap();
    sig.recv().await;
    engine.runtime().flush_writer().await.unwrap();

    let tasks = manager
        .task()
        .list(
            &Query::new().filter(
                Filter::and()
                    .expr(Expr::eq("pid", &pid))
                    .expr(Expr::eq("state", "interrupted")),
            ),
        )
        .await
        .unwrap();
    // Newest first: the step is the run's last-projected row (the act folds
    // into it in the kernel read model).
    assert_eq!(tasks.rows.first().unwrap().r#type, "step");
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_tasks_order() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let model = Workflow::new().with_step(|step| {
        step.with_id("step1")
            .with_uses(USES_IRQ, Vars::new().with("key", "act1"))
    });

    let rt = engine.runtime();
    let sig = engine.signal(());
    let s1 = sig.clone();
    engine.channel().on_message(move |e| {
        let s1 = s1.clone();
        async move {
            if e.is_params_key("act1") {
                s1.close()
            }
        }
    });
    let pid = utils::longid();
    let mut vars = Vars::new();
    vars.insert("uid".to_string(), json!("u1"));
    vars.insert("pid".to_string(), json!(pid));
    rt.start(&model, vars).await.unwrap();
    sig.recv().await;
    engine.runtime().flush_writer().await.unwrap();

    let tasks = manager
        .task()
        .list(
            &Query::new()
                .filter(Filter::and().expr(Expr::eq("pid", &pid)))
                .order("timestamp", Sort::Desc),
        )
        .await
        .unwrap();
    // The ordering query returns the run's projected rows. Which of them is
    // *newest* is not asserted: the kernel stamps a row's `timestamp` when the
    // projection first sees it, and two rows of a one-step run can share the
    // millisecond (the legacy read model stamped the task's own creation
    // time). The rows themselves are the contract — root and step, the act
    // folding into its step.
    let mut kinds = tasks
        .rows
        .iter()
        .map(|row| row.r#type.as_str())
        .collect::<Vec<_>>();
    kinds.sort_unstable();
    assert_eq!(kinds, ["step", "workflow"]);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_task_get() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let model = Workflow::new().with_step(|step| {
        step.with_id("step1")
            .with_uses(USES_IRQ, Vars::new().with("key", "act1"))
    });

    let rt = engine.runtime();
    let sig = engine.signal(());
    let s1 = sig.clone();
    engine.channel().on_message(move |e| {
        let s1 = s1.clone();
        async move {
            if e.is_params_key("act1") {
                s1.close()
            }
        }
    });
    let pid = utils::longid();
    let mut vars = Vars::new();
    vars.insert("uid".to_string(), json!("u1"));
    vars.insert("pid".to_string(), json!(pid));

    rt.start(&model, vars).await.unwrap();
    sig.recv().await;
    let tasks = manager
        .task()
        .list(
            &Query::new()
                .filter(Filter::and().expr(Expr::eq("pid", &pid)))
                .offset(0)
                .limit(10),
        )
        .await
        .unwrap();
    let mut result = true;
    for task in tasks.rows.iter() {
        result &= manager.task().get(&pid, &task.id).await.is_ok();
    }
    assert!(result);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_packages_count() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());

    let count = 5;
    for i in 0..count {
        let package = Package {
            id: utils::longid(),
            name: format!("test-{}", i + 1),
            desc: i.to_string(),
            icon: "icon".to_string(),
            doc: "doc".to_string(),
            version: "0.1.0".to_string(),
            schema: "{}".to_string(),
            options: None,
            run_as: crate::ActRunAs::Func,
            resources: "[]".to_string(),
            catalog: crate::package::ActPackageCatalog::Core,
            create_time: utils::time::time_millis(),
            update_time: 0,
            timestamp: utils::time::timestamp(),
            built_in: false,
            content_hash: String::new(),
            v: 0,
        };
        manager.pack().publish(&package).await.unwrap();
    }
    assert_eq!(
        manager
            .pack()
            .list(
                &Query::new()
                    .filter(Filter::and().expr(Expr::eq("built_in", false)))
                    .offset(0)
                    .limit(1000)
            )
            .await
            .unwrap()
            .count,
        count
    );
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_packages_order() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());

    let count = 5;
    for i in 0..count {
        let package = Package {
            id: utils::longid(),
            name: format!("test-{}", i + 1),
            desc: format!("test-{}", i + 1),
            icon: "icon".to_string(),
            doc: "doc".to_string(),
            version: "0.1.0".to_string(),
            schema: "{}".to_string(),
            options: None,
            run_as: crate::ActRunAs::Func,
            resources: "[]".to_string(),
            catalog: crate::package::ActPackageCatalog::Core,
            create_time: utils::time::time_millis(),
            update_time: 0,
            timestamp: utils::time::timestamp(),
            built_in: false,
            content_hash: String::new(),
            v: 0,
        };
        manager.pack().publish(&package).await.unwrap();
    }
    assert_eq!(
        manager
            .pack()
            .list(&Query::new().order("timestamp", Sort::Desc))
            .await
            .unwrap()
            .rows
            .first()
            .unwrap()
            .desc,
        "test-5"
    );
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_packages_query() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());

    let count = 5;
    for i in 0..count {
        let package = Package {
            id: utils::longid(),
            name: format!("test-{}", i + 1),
            desc: format!("test-{}", i + 1),
            icon: "icon".to_string(),
            doc: "doc".to_string(),
            version: "0.1.0".to_string(),
            schema: "{}".to_string(),
            options: None,
            run_as: crate::ActRunAs::Func,
            resources: "[]".to_string(),
            catalog: crate::package::ActPackageCatalog::Core,
            create_time: utils::time::time_millis(),
            update_time: 0,
            timestamp: utils::time::timestamp(),
            built_in: false,
            content_hash: String::new(),
            v: 0,
        };
        manager.pack().publish(&package).await.unwrap();
    }
    let rows = manager
        .pack()
        .list(&Query::new().filter(Filter::and().expr(Expr::eq("desc", "test-3"))))
        .await
        .unwrap()
        .rows;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows.first().unwrap().desc, "test-3");
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_packages_offset_in_range() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());

    let count = 5;
    for i in 0..count {
        let package = Package {
            id: utils::longid(),
            name: format!("test-{}", i + 1),
            desc: i.to_string(),
            icon: "icon".to_string(),
            doc: "doc".to_string(),
            version: "0.1.0".to_string(),
            schema: "{}".to_string(),
            options: None,
            run_as: crate::ActRunAs::Func,
            resources: "[]".to_string(),
            catalog: crate::package::ActPackageCatalog::Core,
            create_time: utils::time::time_millis(),
            update_time: 0,
            timestamp: utils::time::timestamp(),
            built_in: false,
            content_hash: String::new(),
            v: 0,
        };
        manager.pack().publish(&package).await.unwrap();
    }
    assert_eq!(
        manager
            .pack()
            .list(
                &Query::new()
                    .filter(Filter::and().expr(Expr::eq("built_in", false)))
                    .offset(4)
                    .limit(1000)
            )
            .await
            .unwrap()
            .rows
            .len(),
        1
    );
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_packages_offset_out_range() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());

    let count = 5;
    for i in 0..count {
        let package = Package {
            id: utils::longid(),
            name: format!("test-{}", i + 1),
            desc: "desc".to_string(),
            icon: "icon".to_string(),
            doc: "doc".to_string(),
            version: "0.1.0".to_string(),
            schema: "{}".to_string(),
            options: None,
            run_as: crate::ActRunAs::Func,
            resources: "[]".to_string(),
            catalog: crate::package::ActPackageCatalog::Core,
            create_time: utils::time::time_millis(),
            update_time: 0,
            timestamp: utils::time::timestamp(),
            built_in: false,
            content_hash: String::new(),
            v: 0,
        };
        manager.pack().publish(&package).await.unwrap();
    }
    assert_eq!(
        manager
            .pack()
            .list(&Query::new().offset(1000).limit(1000))
            .await
            .unwrap()
            .rows
            .len(),
        0
    );
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_manager_package_rm() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());

    let package = Package {
        id: utils::longid(),
        name: "test name".to_string(),
        desc: "desc".to_string(),
        icon: "icon".to_string(),
        doc: "doc".to_string(),
        version: "0.1.0".to_string(),
        schema: "{}".to_string(),
        options: None,
        run_as: crate::ActRunAs::Func,
        resources: "[]".to_string(),
        catalog: crate::package::ActPackageCatalog::Core,
        create_time: utils::time::time_millis(),
        update_time: 0,
        timestamp: utils::time::timestamp(),
        built_in: false,
        content_hash: String::new(),
        v: 0,
    };
    manager.pack().publish(&package).await.unwrap();
    assert!(manager.pack().rm(&package.id).await.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_executor_start() {
    let engine = Engine::builder().start().await.unwrap();
    let model = Workflow::new()
        .with_id(&utils::longid())
        .with_step(|step| step.with_id("step1"));

    let sig = engine.signal(());
    let s1 = sig.clone();
    engine.channel().on_complete(move |_| {
        let s1 = s1.clone();
        async move {
            s1.close();
        }
    });

    engine
        .executor(&crate::Principal::unrestricted())
        .model()
        .deploy(&model, None)
        .await
        .unwrap();

    let pid = utils::longid();
    let mut vars = Vars::new();
    vars.insert("uid".to_string(), json!("u1"));
    vars.insert("pid".to_string(), json!(pid));

    let result = engine
        .executor(&crate::Principal::unrestricted())
        .proc()
        .start(&model.id, vars)
        .await;
    sig.recv().await;
    assert!(result.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_executor_start_not_found_model() {
    let engine = Engine::builder().start().await.unwrap();
    let sig = engine.signal(());
    let s1 = sig.clone();
    engine.channel().on_complete(move |_| {
        let s1 = s1.clone();
        async move {
            s1.close();
        }
    });

    let pid = utils::longid();
    let mut vars = Vars::new();
    vars.insert("uid".to_string(), json!("u1"));
    vars.insert("pid".to_string(), json!(pid));

    let result = engine
        .executor(&crate::Principal::unrestricted())
        .proc()
        .start("not_exists", vars)
        .await;
    assert!(result.is_err());
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_executor_complete_normal() {
    let engine = Engine::builder().start().await.unwrap();
    let model = Workflow::new().with_step(|step| {
        step.with_id("step1")
            .with_uses(USES_IRQ, Vars::new().with("key", "act1"))
    });

    let rt = engine.runtime();
    let sig = engine.signal(false);
    let s1 = sig.clone();
    let executor = engine.executor(&crate::Principal::unrestricted());
    engine.channel().on_message(move |e| {
        let executor = executor.clone();
        let s1 = s1.clone();
        async move {
            if e.is_params_key("act1") && e.is_state(MessageState::Created) {
                let mut vars = Vars::new();
                vars.insert("uid".to_string(), json!("u1"));
                let ret = executor.act().complete(&e.pid, &e.tid, vars).await;
                s1.send(ret.is_ok());
            }
        }
    });
    let mut vars = Vars::new();
    vars.insert("uid".to_string(), json!("u1"));
    rt.start(&model, vars).await.unwrap();
    let ret = sig.recv().await;
    assert!(ret);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_executor_start_with_outputs_schema_ok() {
    let engine = Engine::builder().start().await.unwrap();
    let executor = engine.executor(&crate::Principal::unrestricted());
    let mid = utils::longid();
    let workflow = Workflow::new()
        .with_id(&mid)
        .with_expose(Variant::new().name("a").r#type(VariantTypes::Number));

    engine
        .executor(&crate::Principal::unrestricted())
        .model()
        .deploy(&workflow, None)
        .await
        .unwrap();

    let (s1, s2) = Signal::new(0).double();
    engine.channel().on_complete(move |e| {
        let s2 = s2.clone();
        async move {
            s2.send(e.outputs.get::<i32>("a").unwrap());
        }
    });
    executor
        .proc()
        .start(&mid, Vars::new().with("a", 100))
        .await
        .unwrap();

    let ret = s1.recv().await;
    assert_eq!(ret, 100);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_trigger_hook_start() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let model = Workflow::new()
        .with_var("ret", 0)
        .with_expose(Variant::create("ret", json!(null)))
        .with_id("trigger-hook")
        .with_trigger(|t| {
            t.with_id("event1")
                .with_kind("hook")
                .with_params_vars(|vars| vars.with("var1", 10))
        })
        .with_step(|step| {
            step.with_id("step1")
                .with_uses(USES_SET, Vars::new().with("ret", 100))
        });

    manager.model().deploy(&model, None).await.unwrap();
    let ret = manager
        .evt()
        .start("trigger-hook:event1", &Vars::new().into())
        .await
        .unwrap();
    assert_eq!(ret.unwrap().get::<i32>("ret").unwrap(), 100);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_executor_push_requires_its_uses() {
    let engine = Engine::builder().start().await.unwrap();
    let model = Workflow::new().with_id("agent_actions").with_step(|step| {
        step.with_id("step1")
            .with_uses(USES_IRQ, Vars::new().with("key", "act1"))
    });
    let executor = engine.executor(&crate::Principal::unrestricted());
    executor.model().deploy(&model, None).await.unwrap();
    let pid = executor
        .proc()
        .start(&model.id, Vars::new().with("uid", "u1"))
        .await
        .unwrap()
        .pid()
        .to_string();

    // A push names the act it creates; without the `uses` it is the legacy
    // caller-correctable refusal, never a silent downgrade.
    let err = executor
        .act()
        .push(&pid, "step1", Vars::new())
        .await
        .expect_err("push without uses");
    assert!(
        err.to_string().contains("cannot find 'uses' in act"),
        "{err}"
    );
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_executor_complete_no_uid() {
    let engine = Engine::builder().start().await.unwrap();
    let model = Workflow::new().with_step(|step| {
        step.with_id("step1")
            .with_uses(USES_IRQ, Vars::new().with("key", "act1"))
    });

    let rt = engine.runtime();
    let sig = engine.signal(false);
    let s1 = sig.clone();
    let executor = engine.executor(&crate::Principal::unrestricted());

    engine.channel().on_message(move |e| {
        let executor = executor.clone();
        let s1 = s1.clone();
        async move {
            if e.is_params_key("act1") && e.is_state(MessageState::Created) {
                let vars = Vars::new();
                let ret = executor.act().complete(&e.pid, &e.tid, vars).await;

                // no uid is still ok in version 0.7.0+
                s1.send(ret.is_ok());
            }
        }
    });
    rt.start(&model, Vars::new()).await.unwrap();
    let ret = sig.recv().await;
    assert!(ret);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_executor_submit() {
    let engine = Engine::builder().start().await.unwrap();
    let model = Workflow::new().with_step(|step| {
        step.with_id("step1")
            .with_uses(USES_IRQ, Vars::new().with("key", "act1"))
    });

    let rt = engine.runtime();
    let sig = engine.signal(false);
    let s1 = sig.clone();
    let executor = engine.executor(&crate::Principal::unrestricted());

    engine.channel().on_message(move |e| {
        let executor = executor.clone();
        let s1 = s1.clone();
        async move {
            if e.is_params_key("act1") && e.is_state(MessageState::Created) {
                let mut vars = Vars::new();
                vars.insert("uid".to_string(), json!("u1"));
                let ret = executor.act().submit(&e.pid, &e.tid, vars).await;
                s1.send(ret.is_ok());
            }
        }
    });
    let mut vars = Vars::new();
    vars.insert("uid".to_string(), json!("u1"));
    rt.start(&model, vars).await.unwrap();
    let ret = sig.recv().await;
    assert!(ret);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_executor_skip() {
    let engine = Engine::builder().start().await.unwrap();
    let model = Workflow::new().with_step(|step| {
        step.with_id("step1")
            .with_uses(USES_IRQ, Vars::new().with("key", "act1"))
    });

    let rt = engine.runtime();
    let sig = engine.signal(false);
    let s1 = sig.clone();
    let executor = engine.executor(&crate::Principal::unrestricted());
    engine.channel().on_message(move |e| {
        let executor = executor.clone();
        let s1 = s1.clone();
        async move {
            if e.params().unwrap().get::<String>("key").as_deref() == Some("act1")
                && e.is_state(MessageState::Created)
            {
                let mut vars = Vars::new();
                vars.insert("uid".to_string(), json!("u1"));
                let ret = executor.act().skip(&e.pid, &e.tid, vars).await;
                s1.send(ret.is_ok());
            }
        }
    });
    let mut vars = Vars::new();
    vars.insert("uid".to_string(), json!("u1"));
    rt.start(&model, vars).await.unwrap();
    let ret = sig.recv().await;
    assert!(ret);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_executor_error() {
    let engine = Engine::builder().start().await.unwrap();
    let model = Workflow::new().with_step(|step| {
        step.with_id("step1")
            .with_uses(USES_IRQ, Vars::new().with("key", "act1"))
    });

    let rt = engine.runtime();
    let sig = engine.signal(false);
    let s1 = sig.clone();
    let executor = engine.executor(&crate::Principal::unrestricted());
    engine.channel().on_message(move |e| {
        let executor = executor.clone();
        let s1 = s1.clone();
        async move {
            if e.params().unwrap().get::<String>("key").as_deref() == Some("act1")
                && e.is_state(MessageState::Created)
            {
                let mut vars = Vars::new();
                vars.insert("uid".to_string(), json!("u1"));
                vars.insert("ecode".to_string(), json!("code_1"));
                let ret = executor.act().fail(&e.pid, &e.tid, vars).await;
                s1.send(ret.is_ok());
            }
        }
    });
    let mut vars = Vars::new();
    vars.insert("uid".to_string(), json!("u1"));
    rt.start(&model, vars).await.unwrap();
    let ret = sig.recv().await;
    assert!(ret);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_executor_abort() {
    let engine = Engine::builder().start().await.unwrap();
    let model = Workflow::new().with_step(|step| {
        step.with_id("step1")
            .with_uses(USES_IRQ, Vars::new().with("key", "act1"))
    });

    let rt = engine.runtime();
    let sig = engine.signal(false);
    let s1 = sig.clone();
    let executor = engine.executor(&crate::Principal::unrestricted());
    engine.channel().on_message(move |e| {
        let executor = executor.clone();
        let s1 = s1.clone();
        async move {
            println!("message: {:?}", e.inner());
            if e.is_params_key("act1") && e.is_state(MessageState::Created) {
                let mut vars = Vars::new();
                vars.insert("uid".to_string(), json!("u1"));
                let ret = executor.act().abort(&e.pid, &e.tid, vars).await;
                s1.send(ret.is_ok());
            }
        }
    });
    let mut vars = Vars::new();
    vars.insert("uid".to_string(), json!("u1"));
    rt.start(&model, vars).await.unwrap();
    let ret = sig.recv().await;
    assert!(ret);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_executor_back() {
    let engine = Engine::builder().start().await.unwrap();
    let model = Workflow::new()
        .with_step(|step| {
            step.with_id("step1")
                .with_uses(USES_IRQ, Vars::new().with("key", "act1"))
        })
        .with_step(|step| {
            step.with_id("step2")
                .with_uses(USES_IRQ, Vars::new().with("key", "act2"))
        });

    let rt = engine.runtime();
    let sig = engine.signal(false);
    let s1 = sig.clone();
    let executor = engine.executor(&crate::Principal::unrestricted());

    let count = Arc::new(Mutex::new(0));
    engine.channel().on_message(move |e| {
        let executor = executor.clone();
        let count = count.clone();
        let s1 = s1.clone();
        async move {
            println!("message: {e:?}");
            if e.is_params_key("act1") && e.is_state(MessageState::Created) {
                let mut vars = Vars::new();
                vars.insert("uid".to_string(), json!("u1"));
                let count = {
                    let mut count = count.lock();
                    *count += 1;
                    *count
                };
                if count == 2 {
                    s1.close();
                }
                executor.act().complete(&e.pid, &e.tid, vars).await.unwrap();
            }

            if e.is_params_key("act2") && e.is_state(MessageState::Created) {
                let mut vars = Vars::new();
                vars.insert("uid".to_string(), json!("u1"));
                vars.insert("to".to_string(), json!("step1"));
                let ret = executor.act().back(&e.pid, &e.tid, vars).await;
                s1.update(|data| *data = ret.is_ok());
            }
        }
    });
    let mut vars = Vars::new();
    vars.insert("uid".to_string(), json!("u1"));
    rt.start(&model, vars).await.unwrap();
    let ret = sig.recv().await;
    assert!(ret);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_executor_cancel() {
    let engine = Engine::builder().start().await.unwrap();
    let model = Workflow::new()
        .with_step(|step| {
            step.with_id("step1")
                .with_uses(USES_IRQ, Vars::new().with("key", "act1"))
        })
        .with_step(|step| {
            step.with_id("step2")
                .with_uses(USES_IRQ, Vars::new().with("key", "act2"))
        });

    let rt = engine.runtime();
    let sig = engine.signal(false);
    let s1 = sig.clone();
    let executor = engine.executor(&crate::Principal::unrestricted());
    let count = Arc::new(Mutex::new(0));
    let tid = Arc::new(Mutex::new("".to_string()));
    engine.channel().on_message(move |e| {
        let executor = executor.clone();
        let count = count.clone();
        let tid = tid.clone();
        let s1 = s1.clone();
        async move {
            println!("message: {:?}", e.inner());
            if e.is_params_key("act1") && e.is_state(MessageState::Created) {
                let mut vars = Vars::new();
                vars.insert("uid".to_string(), json!("u1"));
                let count = {
                    let mut count = count.lock();
                    *count += 1;
                    *count
                };
                if count == 2 {
                    s1.close();
                }
                executor.act().complete(&e.pid, &e.tid, vars).await.unwrap();
                *tid.lock() = e.tid.clone();
            }

            if e.is_params_key("act2") && e.is_state(MessageState::Created) {
                let mut vars = Vars::new();
                vars.insert("uid".to_string(), json!("u1"));
                let tid_val = tid.lock().clone();
                let ret = executor.act().cancel(&e.pid, &tid_val, vars).await;
                s1.update(|data| *data = ret.is_ok());
            }
        }
    });
    let mut vars = Vars::new();
    vars.insert("uid".to_string(), json!("u1"));
    rt.start(&model, vars).await.unwrap();
    let ret = sig.recv().await;
    assert!(ret);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_extender_register_module() {
    let engine = Engine::builder().start().await.unwrap();
    let extender = engine.executor(&crate::Principal::unrestricted());

    let before_count = engine.runtime().env().user_env_count();
    let module = test_module::TestModule;
    extender.ext().register_var(&module, Some("test")).unwrap();
    let count = engine.runtime().env().user_env_count();
    assert_eq!(count, before_count + 1);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_emitter_default() {
    let engine = Engine::builder().start().await.unwrap();
    let emitter = engine.channel();
    let sig = engine.signal::<Vec<Message>>(Vec::new());
    let s = sig.clone();
    emitter.on_message(move |e| {
        let s = s.clone();
        async move {
            s.update(|data| data.push(e.inner().clone()));
            s.close();
        }
    });

    let msg = Message::default();
    engine.runtime().emitter().emit_message(&msg);
    let ret = sig.recv().await;
    assert_eq!(ret.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_emitter_invalid_glob_does_not_panic() {
    let engine = Engine::builder().start().await.unwrap();
    let emitter = engine.channel_with_options(&ChannelOptions {
        r#type: "[".to_string(),
        state: "[".to_string(),
        uses: "[".to_string(),
        ..Default::default()
    });
    emitter.close();
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_emitter_type_match() {
    let engine = Engine::builder().start().await.unwrap();
    let emitter = engine.channel_with_options(&ChannelOptions {
        r#type: "a*".to_string(),
        ..Default::default()
    });
    let sig = engine.signal::<Vec<Message>>(Vec::new());
    let s = sig.clone();
    emitter.on_message(move |e| {
        let s = s.clone();
        async move {
            s.update(|data| data.push(e.inner().clone()));
            s.close();
        }
    });

    let msg = Message {
        r#type: "abc".to_string(),
        ..Message::default()
    };
    engine.runtime().emitter().emit_message(&msg);
    let ret = sig.recv().await;
    assert_eq!(ret.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_emitter_type_not_match() {
    let engine = Engine::builder().start().await.unwrap();
    let emitter = engine.channel_with_options(&ChannelOptions {
        r#type: "a*".to_string(),
        ..Default::default()
    });
    let sig = engine.signal::<Vec<Message>>(Vec::new());
    let s = sig.clone();
    emitter.on_message(move |e| {
        let s = s.clone();
        async move {
            s.update(|data| data.push(e.inner().clone()));
            s.close();
        }
    });

    let msg = Message {
        r#type: "bac".to_string(),
        ..Message::default()
    };
    engine.runtime().emitter().emit_message(&msg);
    let ret = sig.timeout(100).await;
    assert_eq!(ret.len(), 0);
}

/// A caller granted exactly the operations this test performs: the model is
/// deployed as the engine itself, and each run is started by the caller that
/// owns it. The policy is compiled directly — the registry that holds
/// such a user (and the login that produced it) lives behind the `acl`
/// feature.
fn caller(name: &str) -> crate::Principal {
    crate::Principal::from_policy(&crate::UserPolicy {
        name: name.to_string(),
        enabled: true,
        allow: vec!["proc:start".to_string(), "msg:ls".to_string()],
        patterns: vec!["*".to_string()],
        ..Default::default()
    })
    .unwrap()
}

/// Start a deployed model as `caller`. The run carries that caller's
/// authority because the executor sealed it — the subject is the principal's,
/// not something the start options said.
async fn start_owned(engine: &Engine, mid: &str, caller: &crate::Principal) -> String {
    engine
        .executor(caller)
        .proc()
        .start(mid, Vars::new())
        .await
        .unwrap()
        .pid()
        .to_string()
}

/// Two subscribers name the same client id: the subject namespaces the channel
/// key, so the second registration must not replace the first subscriber's
/// handler — both keep receiving, and each sees every process (delivery is
/// decided by the action grants and the channel filters, not by who started
/// the run).
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_channel_namespace_keeps_subscribers_apart() {
    let engine = Engine::builder().start().await.unwrap();
    let u1 = caller("u1");
    let u2 = caller("u2");
    // The model claims a resource name: a restricted caller may only start
    // what its `patterns` grant covers.
    let model = Workflow::new()
        .with_id(&utils::longid())
        .with_rn("channels")
        .with_step(|step| {
            step.with_id("step1")
                .with_uses(USES_IRQ, Vars::new().with("key", "scope-test"))
        });
    // Deployment is the engine's own act here, not a caller's.
    engine
        .executor(&crate::Principal::unrestricted())
        .model()
        .deploy(&model, None)
        .await
        .unwrap();

    /// One test subscriber: its subject, what it collected, and its signal.
    type Subscriber = (&'static str, Arc<Mutex<Vec<Message>>>, Signal<bool>);
    let mut seen: Vec<Subscriber> = Vec::new();
    for subject in ["u1", "u2"] {
        let collected = Arc::new(Mutex::new(Vec::<Message>::new()));
        let notified = engine.signal(false);
        let chan = engine.channel_with_options(&ChannelOptions {
            id: ChannelOptions::subscription_id(subject, "client-1"),
            #[cfg(feature = "delivery")]
            ack: true,
            ..Default::default()
        });
        let (c, n) = (collected.clone(), notified.clone());
        chan.on_message(move |e| {
            let (c, n) = (c.clone(), n.clone());
            async move {
                c.lock().push(e.inner().clone());
                n.send(true);
            }
        });
        seen.push((subject, collected, notified));
    }

    let u1_pid = start_owned(&engine, &model.id, &u1).await;
    let u2_pid = start_owned(&engine, &model.id, &u2).await;

    // Both subscribers are alive — the later registration did not take over
    // the earlier one's channel.
    for (subject, _, notified) in &seen {
        assert!(
            notified.timeout(5_000).await,
            "subscriber {subject} received nothing"
        );
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    // Both runs reach both channels: neither subject's messages are withheld
    // from a subscriber whose filters match them.
    for (subject, collected, _) in &seen {
        let messages = collected.lock().clone();
        assert!(
            messages.iter().any(|m| m.pid == u1_pid),
            "subscriber {subject} never saw u1's run"
        );
        assert!(
            messages.iter().any(|m| m.pid == u2_pid),
            "subscriber {subject} never saw u2's run"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_emitter_state_match() {
    let engine = Engine::builder().start().await.unwrap();
    let emitter = engine.channel_with_options(&ChannelOptions {
        state: "completed".to_string(),
        ..Default::default()
    });
    let sig = engine.signal::<Vec<Message>>(Vec::new());
    let s = sig.clone();
    emitter.on_message(move |e| {
        let s = s.clone();
        async move {
            s.update(|data| data.push(e.inner().clone()));
            s.close();
        }
    });

    let msg = Message {
        state: MessageState::Completed,
        ..Message::default()
    };
    engine.runtime().emitter().emit_message(&msg);
    let ret = sig.recv().await;
    assert_eq!(ret.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_emitter_state_not_match() {
    let engine = Engine::builder().start().await.unwrap();
    let emitter = engine.channel_with_options(&ChannelOptions {
        r#type: "error".to_string(),
        ..Default::default()
    });
    let sig = engine.signal::<Vec<Message>>(Vec::new());
    let s = sig.clone();
    emitter.on_message(move |e| {
        let s = s.clone();
        async move {
            s.update(|data| data.push(e.inner().clone()));
            s.close();
        }
    });

    let msg = Message {
        state: MessageState::Completed,
        ..Message::default()
    };
    engine.runtime().emitter().emit_message(&msg);
    let ret = sig.timeout(100).await;
    assert_eq!(ret.len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_emitter_tag_match() {
    let engine = Engine::builder().start().await.unwrap();
    let emitter = engine.channel_with_options(&ChannelOptions {
        options: Vars::new().with("tag", "tag*"),
        ..Default::default()
    });
    let sig = engine.signal::<Vec<Message>>(Vec::new());
    let s = sig.clone();
    emitter.on_message(move |e| {
        let s = s.clone();
        async move {
            s.update(|data| data.push(e.inner().clone()));
        }
    });

    let msg = Message {
        inputs: Vars::new().with("options", Vars::new().with("tag", "tag1")),
        ..Message::default()
    };
    engine.runtime().emitter().emit_message(&msg);

    let msg = Message {
        inputs: Vars::new().with("options", Vars::new().with("tag", "aaaa")),
        ..Message::default()
    };
    engine.runtime().emitter().emit_message(&msg);

    let ret = sig.timeout(100).await;
    assert_eq!(ret.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_emitter_tag_not_match() {
    let engine = Engine::builder().start().await.unwrap();
    let emitter = engine.channel_with_options(&ChannelOptions {
        options: Vars::new().with("tag", "tag*"),
        ..Default::default()
    });
    let sig = engine.signal::<Vec<Message>>(Vec::new());
    let s = sig.clone();
    emitter.on_message(move |e| {
        let s = s.clone();
        async move {
            s.update(|data| data.push(e.inner().clone()));
            s.close();
        }
    });

    let msg = Message {
        inputs: Vars::new().with("options", Vars::new().with("tag", "aaaa")),
        ..Message::default()
    };
    engine.runtime().emitter().emit_message(&msg);
    let ret = sig.timeout(100).await;
    assert_eq!(ret.len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_emitter_on_message_with_dup_id() {
    let engine = Engine::builder().start().await.unwrap();
    let emitter = engine.channel_with_options(&ChannelOptions {
        id: "dup_id".to_string(),
        ..Default::default()
    });
    let sig = engine.signal::<Vec<Message>>(Vec::new());
    let s = sig.clone();
    emitter.on_message(move |e| {
        let s = s.clone();
        async move {
            s.update(|data| data.push(e.inner().clone()));
            s.close();
        }
    });
    let s2 = sig.clone();
    // engine.runtime().emitter().remove("dup_id");
    let emitter2 = engine.channel_with_options(&ChannelOptions {
        id: "dup_id".to_string(),
        ..Default::default()
    });
    emitter2.on_message(move |e| {
        let s2 = s2.clone();
        async move {
            println!("message: {e:?}");
            s2.update(|data| data.push(e.inner().clone()));
            s2.close();
        }
    });

    let msg = Message {
        inputs: Vars::new().with("options", Vars::new().with("tag", "aaaa")),
        ..Message::default()
    };
    engine.runtime().emitter().emit_message(&msg);
    let ret = sig.recv().await;
    assert_eq!(ret.len(), 1);
}

#[cfg(feature = "delivery")]
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_message_store_with_emit_id() {
    let engine = Engine::builder().start().await.unwrap();
    let emitter = engine.channel_with_options(&ChannelOptions {
        id: "my_emit_id".to_string(),
        ack: true,
        ..Default::default()
    });
    let (s1, s2) = engine.signal::<Message>(Message::default()).double();
    emitter.on_message(move |e| {
        let s1 = s1.clone();
        async move {
            s1.send(e.inner().clone());
        }
    });

    let msg = Message {
        id: "1".to_string(),
        ..Message::default()
    };
    engine.runtime().emitter().emit_message(&msg);
    let ret = s2.recv().await;
    assert_eq!(ret.id, "1");
    // canonical message row is stored once per message id
    assert!(
        engine
            .runtime()
            .store()
            .messages()
            .exists("1")
            .await
            .unwrap()
    );
    // one delivery row per (message × channel), identified by delivery id
    let delivery = engine
        .runtime()
        .store()
        .deliveries()
        .find(&ret.delivery_id.clone().unwrap())
        .await
        .unwrap()
        .expect("delivery row");
    assert_eq!(delivery.msg_id, "1");
    assert_eq!(delivery.chan_id, "my_emit_id");
}

#[cfg(feature = "delivery")]
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_message_store_with_emit_id_and_options() {
    let engine = Engine::builder().start().await.unwrap();
    let emitter = engine.channel_with_options(&ChannelOptions {
        id: "my_emit_id".to_string(),
        options: Vars::new().with("tag", "tag*"),
        ack: true,
        ..Default::default()
    });
    let (s1, s2) = engine.signal::<Message>(Message::default()).double();
    emitter.on_message(move |e| {
        let s1 = s1.clone();
        async move {
            s1.send(e.inner().clone());
        }
    });

    let msg = Message {
        id: utils::longid(),
        inputs: Vars::new().with("options", Vars::new().with("tag", "tagaaaa")),
        ..Message::default()
    };
    engine.runtime().emitter().emit_message(&msg);
    let ret = s2.recv().await;
    assert_eq!(ret.id, msg.id);

    // the delivery row keeps the channel pattern of the matching channel
    let delivery = engine
        .runtime()
        .store()
        .deliveries()
        .find(&ret.delivery_id.clone().unwrap())
        .await
        .unwrap()
        .expect("delivery row");
    let pattern = serde_json::from_str::<Vars>(&delivery.chan_pattern).unwrap();
    assert_eq!(delivery.msg_id, msg.id);
    assert_eq!(delivery.chan_id, "my_emit_id");
    assert_eq!(pattern.get::<String>("tag").unwrap(), "tag*");
    assert!(pattern.get::<bool>("ack").unwrap());
}

/// Read a delivery row, waiting for `status` when the write that reaches it
/// happens outside the point the test can synchronize on. A channel handler
/// signs off from inside itself, and the handover it caused is recorded after
/// the handler returns — so a single read can catch the row in its previous
/// state.
#[cfg(feature = "delivery")]
async fn wait_for_delivery(
    store: &Arc<crate::store::Store>,
    delivery_id: &str,
    status: data::DeliveryStatus,
) -> data::Delivery {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let row = store.deliveries().find(delivery_id).await.unwrap().unwrap();
        if row.status == status || tokio::time::Instant::now() >= deadline {
            return row;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

#[cfg(feature = "delivery")]
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_message_multi_channels_share_message_single_delivery_each() {
    let engine = Engine::builder().start().await.unwrap();

    // two ack channels both match the same emitted message
    let (s1, r1) = engine.signal::<Message>(Message::default()).double();
    let emitter1 = engine.channel_with_options(&ChannelOptions {
        id: "chan_a".to_string(),
        ack: true,
        ..Default::default()
    });
    let s1a = s1.clone();
    emitter1.on_message(move |e| {
        let s1a = s1a.clone();
        async move {
            s1a.send(e.inner().clone());
        }
    });

    let (s2, r2) = engine.signal::<Message>(Message::default()).double();
    let emitter2 = engine.channel_with_options(&ChannelOptions {
        id: "chan_b".to_string(),
        ack: true,
        ..Default::default()
    });
    let s2a = s2.clone();
    emitter2.on_message(move |e| {
        let s2a = s2a.clone();
        async move {
            s2a.send(e.inner().clone());
        }
    });

    let msg = Message {
        id: utils::longid(),
        ..Message::default()
    };
    engine.runtime().emitter().emit_message(&msg);

    let (received_a, received_b) = tokio::join!(r1.recv(), r2.recv());
    assert_eq!(received_a.id, msg.id);
    assert_eq!(received_b.id, msg.id);

    let store = engine.runtime().store();

    // one canonical message row for the event ...
    let messages = store
        .messages()
        .query(&Query::new().filter(Filter::and().expr(Expr::eq("id", msg.id.clone()))))
        .await
        .unwrap();
    assert_eq!(messages.count, 1);

    // ... but two delivery rows — one per channel, each with its own id
    let q = Query::new().filter(Filter::and().expr(Expr::eq("msg_id", msg.id.clone())));
    let deliveries = store.deliveries().query(&q).await.unwrap();
    assert_eq!(deliveries.count, 2);
    let mut chan_ids: Vec<String> = deliveries.rows.iter().map(|d| d.chan_id.clone()).collect();
    chan_ids.sort();
    assert_eq!(chan_ids, vec!["chan_a".to_string(), "chan_b".to_string()]);
    assert_ne!(
        deliveries.rows[0].id, deliveries.rows[1].id,
        "each delivery must have its own delivery id"
    );

    // ack only channel a's delivery — channel b's delivery stays created
    let delivery_a = received_a.delivery_id.clone().unwrap();
    let delivery_b = received_b.delivery_id.clone().unwrap();
    assert_ne!(delivery_a, delivery_b);
    engine
        .executor(&crate::Principal::unrestricted())
        .msg()
        .ack(&delivery_a)
        .await
        .unwrap();

    let row_a = store.deliveries().find(&delivery_a).await.unwrap().unwrap();
    assert_eq!(row_a.status, data::DeliveryStatus::Acked);
    // Channel b received the message but never acked it: its delivery was
    // handed over (`Delivered`) and stays pending. The handover is recorded
    // after the handler returns, and the signal above fires from inside the
    // handler — so wait for the state instead of reading it once.
    let row_b = wait_for_delivery(&store, &delivery_b, data::DeliveryStatus::Delivered).await;
    assert_eq!(row_b.status, data::DeliveryStatus::Delivered);
}

#[cfg(feature = "delivery")]
#[serial]
#[tokio::test(flavor = "multi_thread")]
async fn export_message_not_store_without_match() {
    let engine = Engine::builder().start().await.unwrap();
    let emitter = engine.channel_with_options(&ChannelOptions {
        id: "my_emit_id".to_string(),
        options: Vars::new().with("tag", "tag*"),
        ..Default::default()
    });
    let (s1, s2) = engine.signal::<Message>(Message::default()).double();
    emitter.on_message(move |e| {
        let s1 = s1.clone();
        async move {
            s1.send(e.inner().clone());
        }
    });

    let msg = Message {
        id: utils::longid(),
        inputs: Vars::new().with("options", Vars::new().with("tag", "not_match_tag")),
        ..Message::default()
    };
    engine.runtime().emitter().emit_message(&msg);
    s2.timeout(20).await;
    assert!(
        !engine
            .runtime()
            .store()
            .messages()
            .exists(&msg.id)
            .await
            .unwrap()
    );
}

#[cfg(feature = "delivery")]
#[serial]
#[tokio::test(flavor = "multi_thread")]
async fn export_message_not_store_with_empty_emit_id_and_not_match_option() {
    let engine = Engine::builder().start().await.unwrap();
    let emitter = engine.channel_with_options(&ChannelOptions {
        id: "".to_string(),
        ..Default::default()
    });
    let (s1, s2) = engine.signal::<Message>(Message::default()).double();
    emitter.on_message(move |e| {
        let s1 = s1.clone();
        async move {
            s1.send(e.inner().clone());
        }
    });

    let msg = Message {
        id: "1".to_string(),
        ..Message::default()
    };
    engine.runtime().emitter().emit_message(&msg);
    s2.timeout(20).await;
    assert!(
        !engine
            .runtime()
            .store()
            .messages()
            .exists("1")
            .await
            .unwrap()
    );
}

#[cfg(feature = "delivery")]
#[serial]
#[tokio::test(flavor = "multi_thread")]
async fn export_message_clear_error_messages_by_none() {
    let engine = Engine::builder().start().await.unwrap();
    let delivery = data::Delivery {
        id: utils::longid(),
        msg_id: utils::longid(),
        status: data::DeliveryStatus::Error,
        ..data::Delivery::default()
    };
    engine
        .runtime()
        .store()
        .deliveries()
        .create(&delivery)
        .await
        .unwrap();
    let ret = engine
        .runtime()
        .store()
        .deliveries()
        .find(&delivery.id)
        .await
        .unwrap()
        .expect("delivery row");
    assert_eq!(ret.status, data::DeliveryStatus::Error);
    engine
        .executor(&crate::Principal::unrestricted())
        .msg()
        .clear(None)
        .await
        .unwrap();
    assert!(
        !engine
            .runtime()
            .store()
            .deliveries()
            .exists(&delivery.id)
            .await
            .unwrap()
    );
}

#[cfg(feature = "delivery")]
#[serial]
#[tokio::test(flavor = "multi_thread")]
async fn export_message_clear_error_messages_by_pid() {
    let engine = Engine::builder().start().await.unwrap();
    let pid = utils::longid();
    engine
        .runtime()
        .store()
        .deliveries()
        .create(&data::Delivery {
            id: utils::longid(),
            msg_id: utils::longid(),
            pid: pid.clone(),
            status: data::DeliveryStatus::Error,
            ..data::Delivery::default()
        })
        .await
        .unwrap();

    engine
        .runtime()
        .store()
        .deliveries()
        .create(&data::Delivery {
            id: utils::longid(),
            msg_id: utils::longid(),
            pid: pid.clone(),
            status: data::DeliveryStatus::Error,
            ..data::Delivery::default()
        })
        .await
        .unwrap();
    engine
        .executor(&crate::Principal::unrestricted())
        .msg()
        .clear(Some(pid.clone()))
        .await
        .unwrap();
    let deliveries = engine
        .runtime()
        .store()
        .deliveries()
        .query(
            &Query::new().filter(
                Filter::and()
                    .expr(Expr::eq("pid", pid))
                    .expr(Expr::eq("status", data::DeliveryStatus::Error)),
            ),
        )
        .await
        .unwrap();

    assert_eq!(deliveries.rows.len(), 0);
}

#[cfg(feature = "delivery")]
#[serial]
#[tokio::test(flavor = "multi_thread")]
async fn export_message_resend_error_messages() {
    let engine = Engine::builder().start().await.unwrap();
    let delivery = data::Delivery {
        id: utils::longid(),
        msg_id: utils::longid(),
        status: data::DeliveryStatus::Error,
        ..data::Delivery::default()
    };
    engine
        .runtime()
        .store()
        .deliveries()
        .create(&delivery)
        .await
        .unwrap();
    let ret = engine
        .runtime()
        .store()
        .deliveries()
        .find(&delivery.id)
        .await
        .unwrap()
        .expect("delivery row");
    assert_eq!(ret.status, data::DeliveryStatus::Error);
    engine
        .executor(&crate::Principal::unrestricted())
        .msg()
        .redo_all()
        .await
        .unwrap();

    let ret = engine
        .runtime()
        .store()
        .deliveries()
        .find(&delivery.id)
        .await
        .unwrap()
        .expect("delivery row");
    assert_eq!(ret.status, data::DeliveryStatus::Created);
    assert_eq!(ret.retry_times, 0);
}

mod test_module {
    use crate::{ActUserVar, Vars};

    #[derive(Clone)]
    pub struct TestModule;
    impl ActUserVar for TestModule {
        fn name(&self) -> String {
            "test_env".to_string()
        }

        fn default_data(&self) -> Option<crate::Vars> {
            Some(Vars::new().with("a", 10))
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_emitter_options_multi_key() {
    let engine = Engine::builder().start().await.unwrap();
    let emitter = engine.channel_with_options(&ChannelOptions {
        options: Vars::new().with("tag", "tag*").with("rn", "a:*"),
        ..Default::default()
    });
    let sig = engine.signal::<Vec<Message>>(Vec::new());
    let s = sig.clone();
    emitter.on_message(move |e| {
        let s = s.clone();
        async move {
            s.update(|data| data.push(e.inner().clone()));
        }
    });

    // both keys match
    let msg = Message {
        inputs: Vars::new().with(
            "options",
            Vars::new().with("tag", "tag1").with("rn", "a:b:c"),
        ),
        ..Message::default()
    };
    engine.runtime().emitter().emit_message(&msg);

    // only tag matches, rn doesn't
    let msg = Message {
        inputs: Vars::new().with(
            "options",
            Vars::new().with("tag", "tag2").with("rn", "b:x:y"),
        ),
        ..Message::default()
    };
    engine.runtime().emitter().emit_message(&msg);

    let ret = sig.timeout(100).await;
    assert_eq!(ret.len(), 1);
    let tag = ret[0]
        .options()
        .and_then(|o| o.get::<String>("tag"))
        .unwrap_or_default();
    assert_eq!(tag, "tag1");
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_emitter_options_custom_key() {
    let engine = Engine::builder().start().await.unwrap();
    let emitter = engine.channel_with_options(&ChannelOptions {
        options: Vars::new().with("priority", "high"),
        ..Default::default()
    });
    let sig = engine.signal::<Vec<Message>>(Vec::new());
    let s = sig.clone();
    emitter.on_message(move |e| {
        let s = s.clone();
        async move {
            s.update(|data| data.push(e.inner().clone()));
        }
    });

    let msg = Message {
        inputs: Vars::new().with("options", Vars::new().with("priority", "high")),
        ..Message::default()
    };
    engine.runtime().emitter().emit_message(&msg);

    let msg = Message {
        inputs: Vars::new().with("options", Vars::new().with("priority", "low")),
        ..Message::default()
    };
    engine.runtime().emitter().emit_message(&msg);

    let ret = sig.timeout(100).await;
    assert_eq!(ret.len(), 1);
}
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_emitter_options_missing_key() {
    let engine = Engine::builder().start().await.unwrap();
    let emitter = engine.channel_with_options(&ChannelOptions {
        options: Vars::new().with("nonexistent", "value"),
        ..Default::default()
    });
    let sig = engine.signal::<Vec<Message>>(Vec::new());
    let s = sig.clone();
    emitter.on_message(move |e| {
        let s = s.clone();
        async move {
            s.update(|data| data.push(e.inner().clone()));
        }
    });

    // message has options but no "nonexistent" key
    let msg = Message {
        inputs: Vars::new().with("options", Vars::new().with("tag", "tag1")),
        ..Message::default()
    };
    engine.runtime().emitter().emit_message(&msg);

    let ret = sig.timeout(100).await;
    assert_eq!(ret.len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_trigger_deploy_all_kinds() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let model = Workflow::new()
        .with_id("trigger-model")
        .with_trigger(|t| t.with_id("e-manual").with_kind("manual"))
        .with_trigger(|t| t.with_id("e-chat").with_kind("chat"))
        .with_trigger(|t| t.with_id("e-hook").with_kind("hook"))
        .with_trigger(|t| {
            t.with_id("e-schedule")
                .with_kind("schedule")
                .with_schedule("* * * * * *")
        })
        .with_step(|step| step.with_id("step1"));

    manager.model().deploy(&model, None).await.unwrap();

    let rows = manager
        .evt()
        .list(&Query::new().filter(Filter::and().expr(Expr::eq(consts::MODEL_ID, "trigger-model"))))
        .await
        .unwrap();
    assert_eq!(rows.count, 4);

    let manual = manager.evt().get("trigger-model:e-manual").await.unwrap();
    assert_eq!(manual.kind, "manual");
    let schedule = manager.evt().get("trigger-model:e-schedule").await.unwrap();
    assert_eq!(schedule.kind, "schedule");
    assert!(schedule.next_run > 0, "schedule must be armed on deploy");
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_trigger_redeploy_removes_stale_rows() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let mut model = Workflow::new()
        .with_id("trigger-reconcile")
        .with_trigger(|t| t.with_id("e1").with_kind("manual"))
        .with_trigger(|t| t.with_id("e2").with_kind("manual"))
        .with_step(|step| step.with_id("step1"));

    manager.model().deploy(&model, None).await.unwrap();
    assert_eq!(
        manager
            .evt()
            .get("trigger-reconcile:e2")
            .await
            .unwrap()
            .kind,
        "manual"
    );

    // redeploy without e2 — the stale row must be cleaned up
    model.on = vec![crate::Trigger {
        id: "e1".to_string(),
        kind: "manual".to_string(),
        ..Default::default()
    }];
    manager.model().deploy(&model, None).await.unwrap();

    assert!(manager.evt().get("trigger-reconcile:e2").await.is_err());
    assert!(manager.evt().get("trigger-reconcile:e1").await.is_ok());
}
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_trigger_manual_start() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let model = Workflow::new()
        .with_id("trigger-manual")
        .with_trigger(|t| {
            t.with_id("event1")
                .with_kind("manual")
                .with_params_vars(|vars| vars.with("test", 10))
        })
        .with_step(|step| step.with_id("step1"));

    manager.model().deploy(&model, None).await.unwrap();
    let ret = manager
        .evt()
        .start("trigger-manual:event1", &Vars::new().into())
        .await
        .unwrap();
    assert!(ret.unwrap().get::<String>("pid").is_some());
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_trigger_chat_start() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let model = Workflow::new()
        .with_id("trigger-chat")
        .with_trigger(|t| t.with_id("event1").with_kind("chat"))
        .with_step(|step| step.with_id("step1"));

    manager.model().deploy(&model, None).await.unwrap();
    let ret = manager
        .evt()
        .start("trigger-chat:event1", &"hello".into())
        .await
        .unwrap();
    assert!(ret.unwrap().get::<String>("pid").is_some());
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_trigger_deploy_invalid() {
    let engine = Engine::builder().start().await.unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());

    // dup trigger id
    let workflow = r#"
    id: "trigger-invalid"
    on:
      - id: event1
        kind: manual
      - id: event1
        kind: manual
    steps:
      - id: step1
    "#;
    let workflow = Workflow::from_yml(workflow).unwrap();
    assert!(manager.model().deploy(&workflow, None).await.is_err());

    // empty id
    let workflow = r#"
    id: "trigger-invalid"
    on:
      - kind: manual
    steps:
      - id: step1
    "#;
    let workflow = Workflow::from_yml(workflow).unwrap();
    assert!(manager.model().deploy(&workflow, None).await.is_err());

    // schedule without cron expression
    let workflow = r#"
    id: "trigger-invalid"
    on:
      - id: event1
        kind: schedule
    steps:
      - id: step1
    "#;
    let workflow = Workflow::from_yml(workflow).unwrap();
    assert!(manager.model().deploy(&workflow, None).await.is_err());

    // schedule with an invalid cron expression
    let workflow = r#"
    id: "trigger-invalid"
    on:
      - id: event1
        kind: schedule
        schedule: "not a cron"
    steps:
      - id: step1
    "#;
    let workflow = Workflow::from_yml(workflow).unwrap();
    assert!(manager.model().deploy(&workflow, None).await.is_err());
}
/// a registered `Func`/`Event`-catalog package fired as a custom trigger kind
#[derive(Clone, serde::Deserialize)]
struct TriggerTestPackage;

#[async_trait::async_trait]
impl crate::package::ActPackage for TriggerTestPackage {
    fn new(_config: &crate::Config) -> crate::Result<Self> {
        Ok(Self)
    }
    fn definition() -> crate::package::ActPackageDefinition {
        crate::package::ActPackageDefinition {
            id: "test.trigger.pkg",
            name: "Test Trigger",
            desc: "custom trigger kind test package",
            icon: "",
            doc: "",
            version: "0.1.0",
            schema: json!({}),
            options: None,
            run_as: crate::ActRunAs::Func,
            resources: vec![],
            catalog: crate::package::ActPackageCatalog::Event,
        }
    }
    async fn start(
        &self,
        rt: &dyn crate::ActPackageRuntime,
        params: &serde_json::Value,
        options: &Vars,
    ) -> crate::Result<Option<Vars>> {
        let mid = options
            .get::<String>(consts::MODEL_ID)
            .ok_or(crate::ActError::Runtime(format!(
                "cannot find '{}' in options",
                consts::MODEL_ID
            )))?;
        let model: crate::ModelInfo = rt
            .store()
            .models()
            .find(&mid)
            .await?
            .ok_or_else(|| crate::ActError::NotFound(format!("cannot find models by '{mid}'")))?
            .into();
        let workflow = model.workflow()?;
        let start_params = serde_json::from_value::<Vars>(params.clone()).map_err(|e| {
            crate::ActError::Package(format!("invalid trigger package params: {e}"))
        })?;
        let pid = rt.start(&workflow, start_params).await?;
        Ok(Some(Vars::new().with(consts::PROCESS_ID, pid)))
    }
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_trigger_custom_kind_package() {
    let engine = Engine::builder()
        .add_package::<TriggerTestPackage>()
        .start()
        .await
        .unwrap();
    let manager = engine.executor(&crate::Principal::unrestricted());
    let model = Workflow::new()
        .with_id("trigger-custom")
        .with_trigger(|t| t.with_id("event1").with_kind("test.trigger.pkg"))
        .with_step(|step| step.with_id("step1"));
    manager.model().deploy(&model, None).await.unwrap();

    let evt = manager.evt().get("trigger-custom:event1").await.unwrap();
    assert_eq!(evt.kind, "test.trigger.pkg");

    let ret = manager
        .evt()
        .start("trigger-custom:event1", &json!({"var1": 10}))
        .await
        .unwrap();
    assert!(ret.unwrap().get::<String>("pid").is_some());
}

// ---------------------------------------------------------------------------
// A9 — durable run handles
// ---------------------------------------------------------------------------

/// A run that finishes before any subscription can still be waited on: the
/// handle takes its answer from the aggregate, so the check-subscribe race is
/// not a race at all.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn run_handle_waits_for_a_short_run_started_with_no_subscriber() {
    let engine = Engine::builder().start().await.unwrap();
    let executor = engine.executor(&crate::Principal::unrestricted());
    let mid = utils::longid();
    let model = Workflow::new()
        .with_id(&mid)
        .with_step(|step| step.with_id("done"));
    executor.model().deploy(&model, None).await.unwrap();

    let run = executor.proc().start(&mid, Vars::new()).await.unwrap();
    assert!(!run.pid().is_empty());

    let outcome = tokio::time::timeout(std::time::Duration::from_secs(10), run.wait())
        .await
        .expect("a durable wait must not depend on a channel subscription")
        .unwrap();
    assert_eq!(outcome, crate::RunOutcome::Completed);
    engine.close().await;
}

/// An already-settled run answers `wait` immediately, and a rebuilt handle
/// (the same pid, no start) gives the same answer.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn run_handle_returns_the_terminal_outcome_of_a_finished_run() {
    let engine = Engine::builder().start().await.unwrap();
    let executor = engine.executor(&crate::Principal::unrestricted());
    let mid = utils::longid();
    let model = Workflow::new()
        .with_id(&mid)
        .with_step(|step| step.with_id("done"));
    executor.model().deploy(&model, None).await.unwrap();

    let done = engine.signal(());
    let signal = done.clone();
    engine.channel().on_complete(move |_| {
        let signal = signal.clone();
        async move { signal.close() }
    });

    let run = executor.proc().start(&mid, Vars::new()).await.unwrap();
    let pid = run.pid().to_string();
    tokio::time::timeout(std::time::Duration::from_secs(10), done.recv())
        .await
        .expect("the run completes");

    assert_eq!(
        run.wait().await.unwrap(),
        crate::RunOutcome::Completed,
        "the started handle answers from the settled aggregate"
    );
    assert_eq!(
        executor.proc().handle(&pid).unwrap().wait().await.unwrap(),
        crate::RunOutcome::Completed,
        "the same pid rebuilds the same answer"
    );
    engine.close().await;
}

/// A failed root's durable error facts are what `wait` reports — the same
/// `error.code`/`error.message` the lifecycle directive carries.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn run_handle_reports_a_failed_root_error_facts() {
    let engine = Engine::builder().start().await.unwrap();
    let executor = engine.executor(&crate::Principal::unrestricted());
    let mid = utils::longid();
    let model = Workflow::new().with_id(&mid).with_step(|step| {
        step.with_id("s1")
            .with_uses(USES_IRQ, Vars::new().with("key", "act1"))
    });
    executor.model().deploy(&model, None).await.unwrap();

    let created = engine.signal(String::new());
    let signal = created.clone();
    engine.channel().on_message(move |e| {
        let signal = signal.clone();
        async move {
            if e.is_params_key("act1") && e.is_state(MessageState::Created) {
                signal.send(e.tid.clone());
            }
        }
    });

    let run = executor.proc().start(&mid, Vars::new()).await.unwrap();
    let tid = tokio::time::timeout(std::time::Duration::from_secs(10), created.recv())
        .await
        .expect("the act is created");

    executor
        .act()
        .fail(
            run.pid(),
            &tid,
            Vars::new().with("ecode", "E1").with("message", "boom"),
        )
        .await
        .unwrap();

    let outcome = tokio::time::timeout(std::time::Duration::from_secs(10), run.wait())
        .await
        .expect("the failed run settles")
        .unwrap();
    assert_eq!(
        outcome,
        crate::RunOutcome::Errored {
            code: "E1".into(),
            message: "boom".into(),
        }
    );
    engine.close().await;
}

/// A non-completed, non-failed terminal root is `Terminated`.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn run_handle_reports_a_terminated_root() {
    let engine = Engine::builder().start().await.unwrap();
    let executor = engine.executor(&crate::Principal::unrestricted());
    let mid = utils::longid();
    let model = Workflow::new().with_id(&mid).with_step(|step| {
        step.with_id("s1")
            .with_uses(USES_IRQ, Vars::new().with("key", "act1"))
    });
    executor.model().deploy(&model, None).await.unwrap();

    let created = engine.signal(String::new());
    let signal = created.clone();
    engine.channel().on_message(move |e| {
        let signal = signal.clone();
        async move {
            if e.is_params_key("act1") && e.is_state(MessageState::Created) {
                signal.send(e.tid.clone());
            }
        }
    });

    let run = executor.proc().start(&mid, Vars::new()).await.unwrap();
    let tid = tokio::time::timeout(std::time::Duration::from_secs(10), created.recv())
        .await
        .expect("the act is created");
    executor
        .act()
        .abort(run.pid(), &tid, Vars::new())
        .await
        .unwrap();

    let outcome = tokio::time::timeout(std::time::Duration::from_secs(10), run.wait())
        .await
        .expect("the aborted run settles")
        .unwrap();
    assert_eq!(outcome, crate::RunOutcome::Terminated);
    engine.close().await;
}

/// The handle survives a restart: a run waiting on an act is closed with the
/// old engine, reopened over the same store, and its handle — rebuilt from the
/// pid alone — stays pending until the act is completed through the new
/// engine.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn run_handle_waits_across_a_restart_on_the_same_pid() {
    let store: Arc<dyn crate::KvStore> = Arc::new(crate::store::KvMemoryStore::new());
    let engine = Engine::builder()
        .set_store(store.clone())
        .start()
        .await
        .unwrap();
    let executor = engine.executor(&crate::Principal::unrestricted());
    let mid = utils::longid();
    let model = Workflow::new().with_id(&mid).with_step(|step| {
        step.with_id("s1")
            .with_uses(USES_IRQ, Vars::new().with("key", "act1"))
    });
    executor.model().deploy(&model, None).await.unwrap();

    let created = engine.signal(String::new());
    let signal = created.clone();
    engine.channel().on_message(move |e| {
        let signal = signal.clone();
        async move {
            if e.is_params_key("act1") && e.is_state(MessageState::Created) {
                signal.send(e.tid.clone());
            }
        }
    });

    let run = executor.proc().start(&mid, Vars::new()).await.unwrap();
    let pid = run.pid().to_string();
    let tid = tokio::time::timeout(std::time::Duration::from_secs(10), created.recv())
        .await
        .expect("the act is created");

    // Crash/restart over the same store. The new engine has no in-memory
    // subscription for this run; the handle is rebuilt from the pid alone.
    engine.close().await;
    let engine = Engine::builder().set_store(store).start().await.unwrap();
    let executor = engine.executor(&crate::Principal::unrestricted());
    let run = executor.proc().handle(&pid).unwrap();

    let mut waiting = {
        let run = run.clone();
        tokio::spawn(async move { run.wait().await })
    };
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut waiting)
            .await
            .is_err(),
        "the recovered run is still waiting on its act, not settled"
    );

    executor
        .act()
        .complete(&pid, &tid, Vars::new())
        .await
        .unwrap();
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(10), waiting)
        .await
        .expect("the recovered run settles")
        .unwrap()
        .unwrap();
    assert_eq!(outcome, crate::RunOutcome::Completed);
    engine.close().await;
}

/// A handle for a pid with no durable record is refused at `wait`, not at
/// construction: rebuilding a handle is just naming the run.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn run_handle_for_an_absent_pid_reports_it_gone() {
    let engine = Engine::builder().start().await.unwrap();
    let executor = engine.executor(&crate::Principal::unrestricted());
    let run = executor.proc().handle("never-started").unwrap();
    let error = run.wait().await.unwrap_err();
    assert!(
        error.to_string().contains("not present"),
        "expected a gone-run error, got: {error}"
    );
    engine.close().await;
}

/// The run's outputs are the explicit `exposes` contract: nothing declared
/// exports nothing (the decision data stays in the scope chain and on the
/// run's `inputs` trace), a declared variant is projected into the settle
/// message's `outputs`.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn export_workflow_settle_outputs_follow_exposes() {
    for (expose, expect) in [
        (None, json!({})),
        (Some("answer"), json!({ "answer": "dev box" })),
    ] {
        let engine = Engine::builder().start().await.unwrap();
        let executor = engine.executor(&crate::Principal::unrestricted());
        let mid = utils::longid();
        let mut workflow = Workflow::new()
            .with_id(&mid)
            .with_step(|step| step.with_uses(USES_IRQ, Vars::new()));
        if let Some(name) = expose {
            workflow = workflow.with_expose(Variant::new().name(name));
        }
        engine
            .executor(&crate::Principal::unrestricted())
            .model()
            .deploy(&workflow, None)
            .await
            .unwrap();

        let (tx, rx) = std::sync::mpsc::channel::<Message>();
        engine.channel().on_message(move |e| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(e.inner().clone());
            }
        });
        let pid = executor
            .proc()
            .start(&workflow.id, Vars::new())
            .await
            .unwrap()
            .pid()
            .to_string();

        let mut tid = String::new();
        while tid.is_empty() {
            let message = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            if message.r#type == "step" && message.state == MessageState::Created {
                tid = message.tid.clone();
            }
        }
        executor
            .act()
            .complete(&pid, &tid, Vars::new().with("answer", "dev box"))
            .await
            .unwrap();

        // The root's own record (`outputs` = this commit's writes) delivers
        // before the lifecycle sink's `on_proc` message, which projects the
        // declared `exposes` — keep draining and take the non-empty surface
        // the projection carries.
        let mut outputs = json!({});
        let mut deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            match rx.recv_timeout(std::time::Duration::from_millis(300)) {
                Ok(message)
                    if message.r#type == "workflow" && message.state == MessageState::Completed =>
                {
                    let value = message.outputs.to_value();
                    if value.as_object().is_some_and(|map| !map.is_empty()) {
                        outputs = value;
                    }
                    deadline = deadline
                        .min(std::time::Instant::now() + std::time::Duration::from_millis(1200));
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        assert_eq!(outputs, expect, "expose={expose:?}");
        engine.close().await;
    }
}
