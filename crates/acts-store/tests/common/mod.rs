macro_rules! gen_store_tests {
    ($init:expr) => {
        use serde_json::json;
        use serial_test::serial;
        use std::collections::HashSet;
        use acts::data::{Delivery, DeliveryStatus, Message, Model, Package, Proc, Task, TaskVars};
        use acts::query::{Expr, ExprOp, Filter, Query, Sort};
        use acts::{MessageState, Workflow};

        use nanoid::nanoid;
        use std::time::{SystemTime, UNIX_EPOCH};

        const ALPHABETS: [char; 62] = [
            '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i',
            'j', 'k', 'l', 'm', 'n', 'o', 'p', 'q', 'r', 's', 't', 'u', 'v', 'w', 'x', 'y', 'z', 'A', 'B',
            'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L', 'M', 'N', 'O', 'P', 'Q', 'R', 'S', 'T', 'U',
            'V', 'W', 'X', 'Y', 'Z',
        ];

        fn shortid() -> String {
            nanoid!(8, &ALPHABETS)
        }

        fn longid() -> String {
            nanoid!(21, &ALPHABETS)
        }

        fn timestamp() -> i64 {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_micros() as i64)
                .unwrap_or(0)
        }

        /// Composite `pid + tid` row id helper mirroring acts' internal
        /// `utils::Id`: concatenation with no separator; an empty `tid`
        /// yields just `pid`.
        #[derive(Clone, Copy)]
        struct CompId<'a> {
            pid: &'a str,
            tid: &'a str,
        }

        impl<'a> CompId<'a> {
            fn id(&self) -> String {
                if self.tid.is_empty() {
                    self.pid.to_string()
                } else {
                    format!("{}{}", self.pid, self.tid)
                }
            }
        }

        fn comp_id<'a>(pid: &'a str, tid: &'a str) -> CompId<'a> {
            CompId { pid, tid }
        }

        /// One backend instance per test; `None` when the backend is
        /// unreachable, so the calling test returns early (skips).
        async fn store() -> Option<std::sync::Arc<acts::Store>> {
            // Created inside the calling test's own tokio runtime. nats/redis/
            // sqlx spawn their connection tasks on the runtime that is current
            // at `open()`, so an instance shared across `#[tokio::test]`s (each
            // with its own runtime) would have its connection torn down with the
            // first test that created it — every test is hermetic (unique keys),
            // so a fresh store is equivalent and keeps each backend's tasks on a
            // live runtime.
            $init.await
        }

        fn create_workflow() -> Workflow {
            Workflow::new()
                .with_id("m1")
                .with_step(|step| step.with_id("step1"))
        }

        fn create_proc(id: &str, state: &str, model: &Workflow) -> Proc {
            Proc {
                id: id.to_string(),
                name: model.name.clone(),
                mid: model.id.clone(),
                state: state.to_string(),
                start_time: 0,
                end_time: 0,
                timestamp: timestamp(),
                model: model.to_json().unwrap(),
                env: "{}".to_string(),
                err: None,
                removable: false,
                v: 0,
                source_revision: String::new(),
            }
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_load_by_limit() {
            let Some(store) = store().await else { return; };

            let prefix = shortid();
            let name = shortid();
            for _ in 0..100 {
                let id = format!("{}_{}", prefix, longid());
                let workflow = create_workflow();
                let mut proc = create_proc(&id, "none", &workflow);
                proc.name = name.clone();
                store.procs().create(&proc).await.expect("create process");
            }

            let q = Query::new()
                .filter(Filter::and().expr(Expr::eq("name", name)))
                .limit(10000);
            let procs = store.procs().query(&q).await.unwrap();
            let procs = procs
                .rows
                .iter()
                .filter(|it| it.id.starts_with(&prefix))
                .collect::<Vec<_>>();
            assert_eq!(procs.len(), 100);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_load_by_state() {
            let Some(store) = store().await else { return; };

            let prefix = shortid();
            let name = shortid();
            for _ in 0..100 {
                let id = format!("{}_{}", prefix, longid());
                let workflow = create_workflow();
                let mut proc = create_proc(&id, "running", &workflow);
                proc.name = name.clone();
                store.procs().create(&proc).await.expect("create process");
            }

            for _ in 0..100 {
                let id = format!("{}_{}", prefix, longid());
                let workflow = create_workflow();
                let mut proc = create_proc(&id, "pending", &workflow);
                proc.name = name.clone();
                store.procs().create(&proc).await.expect("create process");
            }

            for _ in 0..100 {
                let id = format!("{}_{}", prefix, longid());
                let workflow = create_workflow();
                let mut proc = create_proc(&id, "completed", &workflow);
                proc.name = name.clone();
                store.procs().create(&proc).await.expect("create process");
            }

            let q = Query::new()
                .filter(
                    Filter::and().expr(Expr::eq("name", name)).push(
                        Filter::or()
                            .expr(Expr::eq("state", "running"))
                            .expr(Expr::eq("state", "pending")),
                    ),
                )
                .limit(10000);
            let procs = store.procs().query(&q).await.unwrap();
            let procs = procs
                .rows
                .iter()
                .filter(|it| it.id.starts_with(&prefix))
                .collect::<Vec<_>>();
            assert_eq!(procs.len(), 200);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_model_deploy_ok() {
            let Some(store) = store().await else { return; };
            let workflow = create_workflow();
            let ok = store.deploy(&workflow, None).await.unwrap();
            assert!(ok);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_models() {
            let Some(store) = store().await else { return; };

            let mut workflow = create_workflow();
            workflow.id = longid();
            store.deploy(&workflow, None).await.unwrap();

            workflow.id = longid();
            store.deploy(&workflow, None).await.unwrap();

            let q = Query::new().limit(2);
            let models = store.models().query(&q).await.unwrap();

            assert_eq!(models.rows.len(), 2);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_model_get() {
            let Some(store) = store().await else { return; };
            let mut workflow = create_workflow();
            workflow.id = longid();
            store.deploy(&workflow, None).await.unwrap();

            let model = store.models().find(&workflow.id).await.unwrap().unwrap();
            assert_eq!(model.id, workflow.id);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_model_query_by_id() {
            let Some(store) = store().await else { return; };
            let model = Model {
                id: longid(),
                name: "test".to_string(),
                desc: "test desc".to_string(),
                ver: "0.1.0".to_string(),
                size: 1245,
                create_time: 3333,
                update_time: 0,
                data: "{}".to_string(),
                view: None,
                timestamp: 0,
                v: 0,
            };
            store.models().create(&model).await.expect("create model");
            let q = Query::new().filter(Filter::and().expr(Expr::eq("id", model.id)));
            let ret = store.messages().query(&q).await;
            assert!(ret.is_ok());
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_model_query_by_offset_count() {
            let Some(store) = store().await else { return; };
            let create_time = 100;
            let name = shortid();
            for _ in 0..10 {
                let model = Model {
                    id: longid(),
                    name: name.clone(),
                    desc: "test desc".to_string(),
                    ver: "0.1.0".to_string(),
                    size: 1245,
                    create_time,
                    update_time: 0,
                    data: "{}".to_string(),
                    view: None,
                    timestamp: timestamp(),
                    v: 0,
                };
                store.models().create(&model).await.expect("create model");
            }

            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("name", name.clone()))
                        .expr(Expr::eq("create_time", create_time)),
                )
                .offset(0)
                .limit(5);
            let ret = store.models().query(&q).await.unwrap();
            assert_eq!(ret.count, 10);
            assert_eq!(ret.rows.len(), 5);

            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("name", name.clone()))
                        .expr(Expr::eq("create_time", create_time)),
                )
                .offset(9)
                .limit(5);
            let ret = store.models().query(&q).await.unwrap();
            assert_eq!(ret.count, 10);
            assert_eq!(ret.rows.len(), 1);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_model_query_by_cond_and() {
            let Some(store) = store().await else { return; };
            let create_time = 200;
            let name = shortid();
            for _ in 0..10 {
                let model = Model {
                    id: longid(),
                    name: name.clone(),
                    desc: "test desc".to_string(),
                    ver: "0.1.0".to_string(),
                    size: 1234,
                    create_time,
                    update_time: 0,
                    data: "{}".to_string(),
                    view: None,
                    timestamp: timestamp(),
                    v: 0,
                };
                store.models().create(&model).await.expect("create model");
            }

            let q = Query::new().offset(0).limit(10).filter(
                Filter::and()
                    .expr(Expr::eq("name", name.clone()))
                    .expr(Expr::eq("create_time", create_time))
                    .expr(Expr::eq("size", 1234)),
            );
            let ret = store.models().query(&q).await.unwrap();
            assert_eq!(ret.count, 10);

            let q = Query::new().offset(0).limit(10).filter(
                Filter::and()
                    .expr(Expr::eq("name", name.clone()))
                    .expr(Expr::eq("create_time", create_time))
                    .expr(Expr::eq("size", 1000)),
            );
            let ret = store.models().query(&q).await.unwrap();
            assert_eq!(ret.count, 0);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_model_query_by_cond_or() {
            let Some(store) = store().await else { return; };
            let create_time = 300;
            let name = shortid();
            for _ in 0..10 {
                let model = Model {
                    id: longid(),
                    name: name.clone(),
                    desc: "test desc".to_string(),
                    ver: "0.1.0".to_string(),
                    size: 1234,
                    create_time,
                    update_time: 0,
                    data: "{}".to_string(),
                    view: None,
                    timestamp: timestamp(),
                    v: 0,
                };
                store.models().create(&model).await.expect("create model");
            }
            for _ in 0..10 {
                let model = Model {
                    id: longid(),
                    name: name.clone(),
                    desc: "test desc".to_string(),
                    ver: "0.1.0".to_string(),
                    size: 2000,
                    create_time,
                    update_time: 0,
                    data: "{}".to_string(),
                    view: None,
                    timestamp: timestamp(),
                    v: 0,
                };
                store.models().create(&model).await.expect("create model");
            }

            let q = Query::new().offset(0).limit(100).filter(
                Filter::and()
                    .expr(Expr::eq("name", name))
                    .expr(Expr::eq("create_time", create_time))
                    .push(
                        Filter::or()
                            .expr(Expr::eq("size", 1234))
                            .expr(Expr::eq("size", 2000)),
                    ),
            );
            let ret = store.models().query(&q).await.unwrap();
            assert_eq!(ret.count, 20);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_model_query_by_order() {
            let Some(store) = store().await else { return; };
            let create_time = 400;
            let name = shortid();
            for _ in 0..10 {
                let model = Model {
                    id: longid(),
                    name: name.clone(),
                    desc: "test desc".to_string(),
                    ver: "0.1.0".to_string(),
                    size: 2000,
                    create_time,
                    update_time: 0,
                    data: "{}".to_string(),
                    view: None,
                    timestamp: timestamp(),
                    v: 0,
                };
                store.models().create(&model).await.expect("create model");
            }

            let q = Query::new()
                .offset(0)
                .limit(100)
                .filter(
                    Filter::and()
                        .expr(Expr::eq("name", name.clone()))
                        .expr(Expr::eq("create_time", create_time)),
                )
                .order("timestamp", Sort::Asc);
            let ret = store.models().query(&q).await.unwrap();
            assert_eq!(ret.rows.last().unwrap().name, name.clone());

            let q = Query::new()
                .offset(0)
                .limit(100)
                .filter(
                    Filter::and()
                        .expr(Expr::eq("name", name.clone()))
                        .expr(Expr::eq("create_time", create_time)),
                )
                .order("timestamp", Sort::Desc);
            let ret = store.models().query(&q).await.unwrap();
            assert_eq!(ret.rows.last().unwrap().name, name.clone());
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_model_remove() {
            let Some(store) = store().await else { return; };

            let id = longid();
            let mut workflow = create_workflow();
            workflow.id = id.clone();
            store.deploy(&workflow, None).await.unwrap();

            let model = store.models().find(&id).await.unwrap();
            assert!(model.is_some());

            store.models().delete(&id).await.unwrap();
            let model = store.models().find(&id).await.unwrap();
            assert!(model.is_none());
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_model_deploy_id_error() {
            let Some(store) = store().await else { return; };
            let mut workflow = create_workflow();
            workflow.id = "".to_string();
            let result = store.deploy(&workflow, None).await;

            assert!(result.is_err());
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_proc_create() {
            let Some(store) = store().await else { return; };
            let id = longid();
            let workflow = create_workflow();
            let proc = create_proc(&id, "none", &workflow);

            store.procs().create(&proc).await.expect("create process");

            let q = Query::new().limit(1);
            let procs = store.procs().query(&q).await.unwrap();
            assert_eq!(procs.rows.len(), 1);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_proc_find() {
            let Some(store) = store().await else { return; };

            let id = longid();
            let workflow = create_workflow();
            let proc = create_proc(&id, "none", &workflow);
            store.procs().create(&proc).await.expect("create process");
            let info = store.procs().find(&id).await.unwrap().unwrap();
            assert_eq!(proc.id, info.id);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_proc_query_by_id() {
            let Some(store) = store().await else { return; };

            let mid = longid();
            let proc = Proc {
                id: shortid(),
                name: "test".to_string(),
                mid: mid.clone(),
                state: "running".to_string(),
                start_time: 0,
                end_time: 0,
                timestamp: timestamp(),
                model: "{}".to_string(),
                env: "{}".to_string(),
                err: None,
                removable: false,
                v: 0,
                source_revision: String::new(),
            };

            store.procs().create(&proc).await.expect("create process");
            let q = Query::new().filter(Filter::and().expr(Expr::eq("id", proc.id)));
            let ret = store.procs().query(&q).await;
            assert!(ret.is_ok());
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_proc_query_by_offset_count() {
            let Some(store) = store().await else { return; };
            let mid = longid();
            for i in 0..10 {
                let proc = Proc {
                    id: shortid(),
                    name: format!("test-{}", i + 1),
                    mid: mid.clone(),
                    state: "running".to_string(),
                    start_time: 0,
                    end_time: 0,
                    timestamp: timestamp(),
                    model: "{}".to_string(),
                    env: "{}".to_string(),
                    err: None,
                    removable: false,
                    v: 0,
                    source_revision: String::new(),
                };
                store.procs().create(&proc).await.expect("create process");
            }

            let q = Query::new()
                .filter(Filter::and().expr(Expr::eq("mid", mid.clone())))
                .offset(0)
                .limit(5);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 10);
            assert_eq!(ret.rows.len(), 5);

            let q = Query::new()
                .filter(Filter::and().expr(Expr::eq("mid", mid.clone())))
                .offset(9)
                .limit(5);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 10);
            assert_eq!(ret.rows.len(), 1);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_proc_query_by_cond_and() {
            let Some(store) = store().await else { return; };
            let mid = longid();
            for i in 0..10 {
                let proc = Proc {
                    id: shortid(),
                    name: format!("test-{}", i + 1),
                    mid: mid.clone(),
                    state: "running".to_string(),
                    start_time: 0,
                    end_time: 0,
                    timestamp: timestamp(),
                    model: "{}".to_string(),
                    env: "{}".to_string(),
                    err: None,
                    removable: false,
                    v: 0,
                    source_revision: String::new(),
                };
                store.procs().create(&proc).await.expect("create process");
            }

            let q = Query::new().offset(0).limit(10).filter(
                Filter::and()
                    .expr(Expr::eq("mid", mid.clone()))
                    .expr(Expr::eq("state", "running")),
            );
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 10);

            let q = Query::new().offset(0).limit(10).filter(
                Filter::and()
                    .expr(Expr::eq("mid", mid.clone()))
                    .expr(Expr::eq("state", "created")),
            );
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 0);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_proc_query_by_cond_or() {
            let Some(store) = store().await else { return; };
            let mid = longid();
            for i in 0..10 {
                let proc = Proc {
                    id: shortid(),
                    name: format!("test-{}", i + 1),
                    mid: mid.clone(),
                    state: "running".to_string(),
                    start_time: 0,
                    end_time: 0,
                    timestamp: timestamp(),
                    model: "{}".to_string(),
                    env: "{}".to_string(),
                    err: None,
                    removable: false,
                    v: 0,
                    source_revision: String::new(),
                };
                store.procs().create(&proc).await.expect("create process");
            }

            for i in 0..10 {
                let proc = Proc {
                    id: shortid(),
                    name: format!("test-{}", i + 1),
                    mid: mid.clone(),
                    state: "completed".to_string(),
                    start_time: 0,
                    end_time: 0,
                    timestamp: timestamp(),
                    model: "{}".to_string(),
                    env: "{}".to_string(),
                    err: None,
                    removable: false,
                    v: 0,
                    source_revision: String::new(),
                };
                store.procs().create(&proc).await.expect("create process");
            }

            let q = Query::new().offset(0).limit(100).filter(
                Filter::and().expr(Expr::eq("mid", mid.clone())).push(
                    Filter::or()
                        .expr(Expr::eq("state", "running"))
                        .expr(Expr::eq("state", "completed")),
                ),
            );

            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 20);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_proc_query_by_order() {
            let Some(store) = store().await else { return; };
            let mid = longid();
            for i in 0..10 {
                let proc = Proc {
                    id: shortid(),
                    name: format!("test-{}", i + 1),
                    mid: mid.clone(),
                    state: "completed".to_string(),
                    start_time: 0,
                    end_time: 0,
                    timestamp: timestamp(),
                    model: "{}".to_string(),
                    env: "{}".to_string(),
                    err: None,
                    removable: false,
                    v: 0,
                    source_revision: String::new(),
                };
                store.procs().create(&proc).await.expect("create process");
            }

            let q = Query::new()
                .offset(0)
                .limit(100)
                .filter(Filter::and().expr(Expr::eq("mid", mid.clone())))
                .order("timestamp", Sort::Asc);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.rows.last().unwrap().name, "test-10");

            let q = Query::new()
                .offset(0)
                .limit(100)
                .filter(Filter::and().expr(Expr::eq("mid", mid.clone())))
                .order("timestamp", Sort::Desc);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.rows.last().unwrap().name, "test-1");
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_proc_update() {
            let Some(store) = store().await else { return; };

            let id = longid();
            let workflow = create_workflow();
            let mut proc = create_proc(&id, "none", &workflow);

            store.procs().create(&proc).await.expect("create process");

            proc.state = "running".to_string();
            store.procs().upsert(&proc).await.expect("update process");

            let p = store.procs().find(&proc.id).await.unwrap().unwrap();
            assert_eq!(p.id, proc.id);
            assert_eq!(p.state, "running".to_string());
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_proc_remove() {
            let Some(store) = store().await else { return; };

            let id = longid();
            let workflow = create_workflow();
            let proc = create_proc(&id, "none", &workflow);

            store.procs().create(&proc).await.expect("create process");

            let proc = store.procs().find(&id).await.unwrap();
            assert!(proc.is_some());

            store.procs().delete(&id).await.unwrap();
            let proc = store.procs().find(&id).await.unwrap();
            assert!(proc.is_none());
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_task_create() {
            let Some(store) = store().await else { return; };

            let pid = longid();
            let tid = shortid();
            let nid = shortid();
            let task = Task {
                id: format!("{pid}{tid}"),
                name: "test".to_string(),
                prev: None,
                next: vec![],
                parent: None,
                kind: "step".to_string(),
                pid: pid.clone(),
                tid: tid.clone(),
                node_data: nid,
                state: "none".to_string(),
                start_time: 0,
                end_time: 0,
                timestamp: 0,
                err: None,
                v: 0,
                source_revision: String::new(),
            };

            store.tasks().create(&task).await.expect("create task");

            let id = comp_id(&pid, &tid);
            let ret = store.tasks().find(&id.id()).await.unwrap();
            assert!(ret.is_some());
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_task_query_by_id() {
            let Some(store) = store().await else { return; };

            let pid = longid();
            let tid = shortid();
            let task = Task {
                id: format!("{pid}{tid}"),
                name: "test".to_string(),
                prev: None,
                next: vec![],
                parent: None,
                kind: "step".to_string(),
                pid: pid.clone(),
                tid: tid.clone(),
                node_data: "{}".to_string(),
                state: "none".to_string(),
                start_time: 0,
                end_time: 0,
                timestamp: 0,
                err: None,
                v: 0,
                source_revision: String::new(),
            };

            store.tasks().create(&task).await.expect("create task");

            let id = comp_id(&pid, &tid);
            let q = Query::new().filter(Filter::and().expr(Expr::eq("id", id.id())));
            let ret = store.messages().query(&q).await;
            assert!(ret.is_ok());
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_task_query_by_offset_count() {
            let Some(store) = store().await else { return; };
            let pid = longid();
            for i in 0..10 {
                let tid = shortid();
                let task = Task {
                    id: shortid(),
                    name: format!("test-{}", i + 1),
                    prev: None,
                    next: vec![],
                    parent: None,
                    kind: "step".to_string(),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    node_data: "{}".to_string(),
                    state: "none".to_string(),
                    start_time: 0,
                    end_time: 0,
                    timestamp: 0,
                    err: None,
                    v: 0,
                    source_revision: String::new(),
                };
                store.tasks().create(&task).await.expect("create task");
            }

            let q = Query::new()
                .filter(Filter::and().expr(Expr::eq("pid", pid.clone())))
                .offset(0)
                .limit(5);
            let ret = store.tasks().query(&q).await.unwrap();
            assert_eq!(ret.count, 10);
            assert_eq!(ret.rows.len(), 5);

            let q = Query::new()
                .filter(Filter::and().expr(Expr::eq("pid", pid.clone())))
                .offset(9)
                .limit(5);
            let ret = store.tasks().query(&q).await.unwrap();
            assert_eq!(ret.count, 10);
            assert_eq!(ret.rows.len(), 1);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_task_query_by_cond_and() {
            let Some(store) = store().await else { return; };
            let pid = longid();
            for i in 0..10 {
                let tid = shortid();
                let task = Task {
                    id: shortid(),
                    name: format!("test-{}", i + 1),
                    prev: None,
                    next: vec![],
                    parent: None,
                    kind: "step".to_string(),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    node_data: "{}".to_string(),
                    state: "none".to_string(),
                    start_time: 0,
                    end_time: 0,
                    timestamp: 0,
                    err: None,
                    v: 0,
                    source_revision: String::new(),
                };
                store.tasks().create(&task).await.expect("create task");
            }

            let q = Query::new().offset(0).limit(10).filter(
                Filter::and()
                    .expr(Expr::eq("pid", pid.clone()))
                    .expr(Expr::eq("state", "none")),
            );
            let ret = store.tasks().query(&q).await.unwrap();
            assert_eq!(ret.count, 10);

            let q = Query::new().offset(0).limit(10).filter(
                Filter::and()
                    .expr(Expr::eq("pid", pid.clone()))
                    .expr(Expr::eq("state", "created")),
            );
            let ret = store.tasks().query(&q).await.unwrap();
            assert_eq!(ret.count, 0);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_task_query_by_cond_or() {
            let Some(store) = store().await else { return; };
            let pid = longid();
            for i in 0..10 {
                let tid = shortid();
                let task = Task {
                    id: shortid(),
                    name: format!("test-{}", i + 1),
                    prev: None,
                    next: vec![],
                    parent: None,
                    kind: "step".to_string(),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    node_data: "{}".to_string(),
                    state: "none".to_string(),
                    start_time: 0,
                    end_time: 0,
                    timestamp: 0,
                    err: None,
                    v: 0,
                    source_revision: String::new(),
                };
                store.tasks().create(&task).await.expect("create task");
            }

            for i in 0..10 {
                let tid = shortid();
                let task = Task {
                    id: shortid(),
                    name: format!("test-{}", i + 1),
                    prev: None,
                    next: vec![],
                    parent: None,
                    kind: "step".to_string(),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    node_data: "{}".to_string(),
                    state: "interrupted".to_string(),
                    start_time: 0,
                    end_time: 0,
                    timestamp: 0,
                    err: None,
                    v: 0,
                    source_revision: String::new(),
                };
                store.tasks().create(&task).await.expect("create task");
            }

            let q = Query::new().offset(0).limit(100).filter(
                Filter::and().expr(Expr::eq("pid", pid.clone())).push(
                    Filter::or()
                        .expr(Expr::eq("state", "interrupted".to_string()))
                        .expr(Expr::eq("state", "none".to_string())),
                ),
            );
            let ret = store.tasks().query(&q).await.unwrap();
            assert_eq!(ret.count, 20);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_task_query_by_order() {
            let Some(store) = store().await else { return; };
            let pid = longid();
            for i in 0..10 {
                let tid = shortid();
                let task = Task {
                    id: shortid(),
                    name: format!("test-{}", i + 1),
                    prev: None,
                    next: vec![],
                    parent: None,
                    kind: "step".to_string(),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    node_data: "{}".to_string(),
                    state: "none".to_string(),
                    start_time: 0,
                    end_time: 0,
                    timestamp: timestamp(),
                    err: None,
                    v: 0,
                    source_revision: String::new(),
                };
                store.tasks().create(&task).await.expect("create task");
            }

            let q = Query::new()
                .offset(0)
                .limit(100)
                .filter(Filter::and().expr(Expr::eq("pid", pid.clone())))
                .order("timestamp", Sort::Asc);
            let ret = store.tasks().query(&q).await.unwrap();
            assert_eq!(ret.rows.last().unwrap().name, "test-10");

            let q = Query::new()
                .offset(0)
                .limit(100)
                .filter(Filter::and().expr(Expr::eq("pid", pid.clone())))
                .order("timestamp", Sort::Desc);
            let ret = store.tasks().query(&q).await.unwrap();
            assert_eq!(ret.rows.last().unwrap().name, "test-1");
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_task_update() {
            let Some(store) = store().await else { return; };

            let pid = longid();
            let tid = shortid();
            let nid = shortid();
            let task = Task {
                id: format!("{pid}{tid}"),
                name: "test".to_string(),
                prev: None,
                next: vec![],
                parent: None,
                kind: "step".to_string(),
                pid: pid.clone(),
                tid: tid.clone(),
                node_data: nid,
                state: "none".to_string(),
                start_time: 0,
                end_time: 0,
                timestamp: 0,
                err: None,
                v: 0,
                source_revision: String::new(),
            };

            store.tasks().create(&task).await.expect("create task");

            let id = comp_id(&pid, &tid);
            let mut task = store.tasks().find(&id.id()).await.unwrap().unwrap();
            task.state = "running".to_string();
            store.tasks().upsert(&task).await.unwrap();

            let task2 = store.tasks().find(&id.id()).await.unwrap().unwrap();
            assert_eq!(task.state, task2.state);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_task_remove() {
            let Some(store) = store().await else { return; };

            let pid = longid();
            let tid = shortid();
            let nid = shortid();
            let task = Task {
                id: format!("{pid}{tid}"),
                name: "test".to_string(),
                prev: None,
                next: vec![],
                parent: None,
                kind: "step".to_string(),
                pid: pid.clone(),
                tid: tid.clone(),
                node_data: nid,
                state: "none".to_string(),
                start_time: 0,
                end_time: 0,
                timestamp: 0,
                err: None,
                v: 0,
                source_revision: String::new(),
            };

            store.tasks().create(&task).await.expect("create task");
            store
                .tasks()
                .delete(&task.id)
                .await
                .expect("remove process");

            let ret = store.tasks().find(&task.id).await.unwrap();
            assert!(ret.is_none());
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_message_create() {
            let Some(store) = store().await else { return; };

            let pid = longid();
            let tid = shortid();
            let msg = Message {
                id: format!("{pid}{tid}"),
                name: "test".to_string(),
                pid: pid.clone(),
                tid: tid.clone(),
                nid: shortid(),
                mid: shortid(),
                state: MessageState::Created,
                start_time: 0,
                end_time: 0,
                r#type: "step".to_string(),
                uses: Some("package".to_string()),
                inputs: json!({}).to_string(),
                outputs: json!({}).to_string(),
                create_time: 0,
                timestamp: 0,
                v: 0,
                ..Default::default()
                        };

            store.messages().create(&msg).await.expect("create message");

            let id = comp_id(&pid, &tid);
            let ret = store.messages().find(&id.id()).await.unwrap();
            assert!(ret.is_some());
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_message_query_by_id() {
            let Some(store) = store().await else { return; };

            let pid = longid();
            let tid = shortid();
            let msg = Message {
                id: format!("{pid}{tid}"),
                name: "test".to_string(),
                pid: pid.clone(),
                tid: tid.clone(),
                nid: shortid(),
                mid: shortid(),
                state: MessageState::Created,
                start_time: 0,
                end_time: 0,
                r#type: "step".to_string(),
                uses: Some("package".to_string()),
                inputs: json!({}).to_string(),
                outputs: json!({}).to_string(),
                create_time: 0,
                timestamp: 0,
                v: 0,
                ..Default::default()
                        };

            store.messages().create(&msg).await.unwrap();

            let id = comp_id(&pid, &tid);
            let q = Query::new().filter(Filter::and().expr(Expr::eq("id", id.id())));
            let ret = store.messages().query(&q).await;
            assert!(ret.is_ok());
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_message_query_by_offset_count() {
            let Some(store) = store().await else { return; };

            let pid = longid();
            let tid = shortid();

            for _ in 0..100 {
                let msg = Message {
                    id: shortid(),
                    name: "test".to_string(),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    nid: shortid(),
                    mid: shortid(),
                    state: MessageState::Created,
                    start_time: 0,
                    end_time: 0,
                    r#type: "step".to_string(),
                    uses: Some("package".to_string()),
                    inputs: json!({}).to_string(),
                    outputs: json!({}).to_string(),
                    create_time: 0,
                    timestamp: 0,
                    v: 0,
                    ..Default::default()
                                };
                store.messages().create(&msg).await.unwrap();
            }

            let q = Query::new()
                .offset(0)
                .limit(10)
                .filter(Filter::and().expr(Expr::eq("pid", pid.clone())));
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 100);
            assert_eq!(ret.rows.len(), 10);

            let q = Query::new()
                .offset(95)
                .limit(10)
                .filter(Filter::and().expr(Expr::eq("pid", pid.clone())));
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 100);
            assert_eq!(ret.rows.len(), 5);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_message_query_by_cond_and() {
            let Some(store) = store().await else { return; };

            let pid = longid();
            let tid = shortid();

            for _ in 0..100 {
                let msg = Message {
                    id: shortid(),
                    name: "test".to_string(),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    nid: shortid(),
                    mid: shortid(),
                    state: MessageState::Created,
                    start_time: 0,
                    end_time: 0,
                    r#type: "step".to_string(),
                    uses: Some("package".to_string()),
                    inputs: json!({}).to_string(),
                    outputs: json!({}).to_string(),
                    create_time: 0,
                    timestamp: 0,
                    v: 0,
                    ..Default::default()
                                };
                store.messages().create(&msg).await.unwrap();
            }

            let q = Query::new().offset(0).limit(10).filter(
                Filter::and()
                    .expr(Expr::eq("pid", pid.clone()))
                    .expr(Expr::eq("type", "step")),
            );
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 100);

            let q = Query::new().offset(0).limit(10).filter(
                Filter::and()
                    .expr(Expr::eq("pid", pid.clone()))
                    .expr(Expr::eq("type", "workflow")),
            );
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 0);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_message_query_by_cond_or() {
            let Some(store) = store().await else { return; };

            let pid = longid();
            let tid = shortid();

            for _ in 0..10 {
                let msg = Message {
                    id: shortid(),
                    name: "test".to_string(),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    nid: shortid(),
                    mid: shortid(),
                    state: MessageState::Created,
                    start_time: 0,
                    end_time: 0,
                    r#type: "step".to_string(),
                    uses: Some("package".to_string()),
                    inputs: json!({}).to_string(),
                    outputs: json!({}).to_string(),
                    create_time: 0,
                    timestamp: 0,
                    v: 0,
                    ..Default::default()
                                };
                store.messages().create(&msg).await.unwrap();
            }

            for _ in 0..10 {
                let msg = Message {
                    id: shortid(),
                    name: "test".to_string(),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    nid: shortid(),
                    mid: shortid(),
                    state: MessageState::Completed,
                    start_time: 0,
                    end_time: 0,
                    r#type: "step".to_string(),
                    uses: Some("package".to_string()),
                    inputs: json!({}).to_string(),
                    outputs: json!({}).to_string(),
                    create_time: 0,
                    timestamp: 0,
                    v: 0,
                    ..Default::default()
                                };
                store.messages().create(&msg).await.unwrap();
            }

            let q = Query::new().offset(0).limit(100).filter(
                Filter::and().expr(Expr::eq("pid", pid.clone())).push(
                    Filter::or()
                        .expr(Expr::eq("state", "created"))
                        .expr(Expr::eq("state", "completed")),
                ),
            );
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 20);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_message_query_by_order() {
            let Some(store) = store().await else { return; };

            let pid = longid();
            let tid = shortid();

            for i in 0..100 {
                let msg = Message {
                    id: shortid(),
                    name: format!("test-{}", i + 1),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    nid: shortid(),
                    mid: shortid(),
                    state: MessageState::Created,
                    start_time: 0,
                    end_time: 0,
                    r#type: "step".to_string(),
                    uses: Some("package".to_string()),
                    inputs: json!({}).to_string(),
                    outputs: json!({}).to_string(),
                    create_time: 0,
                    timestamp: timestamp(),
                    v: 0,
                    ..Default::default()
                                };
                store.messages().create(&msg).await.unwrap();
            }

            let q = Query::new()
                .offset(0)
                .limit(100)
                .filter(Filter::and().expr(Expr::eq("pid", pid.clone())))
                .order("timestamp", Sort::Asc);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.rows.last().unwrap().name, "test-100");

            let q = Query::new()
                .offset(0)
                .limit(100)
                .filter(Filter::and().expr(Expr::eq("pid", pid.clone())))
                .order("timestamp", Sort::Desc);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.rows.last().unwrap().name, "test-1");
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_message_update() {
            let Some(store) = store().await else { return; };

            let pid = longid();
            let tid = shortid();
            let msg = Message {
                id: format!("{pid}{tid}"),
                name: "test".to_string(),
                pid: pid.clone(),
                tid: tid.clone(),
                nid: shortid(),
                mid: shortid(),
                state: MessageState::Created,
                start_time: 0,
                end_time: 0,
                r#type: "step".to_string(),
                uses: Some("package".to_string()),
                inputs: json!({}).to_string(),
                outputs: json!({}).to_string(),
                create_time: 0,
                timestamp: 0,
                v: 0,
                ..Default::default()
                        };

            store.messages().create(&msg).await.unwrap();

            let id = comp_id(&pid, &tid);
            let mut msg = store.messages().find(&id.id()).await.unwrap().unwrap();
            msg.state = MessageState::Completed;
            msg.name = "updated".to_string();
            store.messages().upsert(&msg).await.unwrap();

            let msg2 = store.messages().find(&id.id()).await.unwrap().unwrap();
            assert_eq!(msg2.state, MessageState::Completed);
            assert_eq!(msg2.name, "updated");
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_message_remove() {
            let Some(store) = store().await else { return; };

            let pid = longid();
            let tid = shortid();
            let msg = Message {
                id: format!("{pid}{tid}"),
                name: "test".to_string(),
                pid: pid.clone(),
                tid: tid.clone(),
                nid: shortid(),
                mid: shortid(),
                state: MessageState::Created,
                start_time: 0,
                end_time: 0,
                r#type: "step".to_string(),
                uses: Some("package".to_string()),
                inputs: json!({}).to_string(),
                outputs: json!({}).to_string(),
                create_time: 0,
                timestamp: 0,
                v: 0,
                ..Default::default()
                        };

            store.messages().create(&msg).await.unwrap();
            store.messages().delete(&msg.id).await.unwrap();

            let ret = store.messages().find(&msg.id).await.unwrap();
            assert!(ret.is_none());
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_package_create() {
            let Some(store) = store().await else { return; };

            let id = longid();
            let package = Package {
                id,
                name: "name".to_string(),
                desc: "desc".to_string(),
                icon: "icon".to_string(),
                doc: "doc".to_string(),
                version: "0.1.0".to_string(),
                schema: "{}".to_string(),
                options: None,
                run_as: acts::ActRunAs::Func,
                resources: "[]".to_string(),
                catalog: acts::ActPackageCatalog::Core,
                create_time: 0,
                update_time: 0,
                timestamp: 0,
                built_in: false,
                content_hash: String::new(),
                v: 0,
            };

            store.packages().create(&package).await.unwrap();
            let ret = store.packages().find(&package.id).await.unwrap();
            assert!(ret.is_some());
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_package_query_by_id() {
            let Some(store) = store().await else { return; };

            let id = longid();
            let package = Package {
                id,
                name: "test name".to_string(),
                desc: "desc".to_string(),
                icon: "icon".to_string(),
                doc: "doc".to_string(),
                version: "0.1.0".to_string(),
                schema: "{}".to_string(),
                options: None,
                run_as: acts::ActRunAs::Func,
                resources: "[]".to_string(),
                catalog: acts::ActPackageCatalog::Core,
                create_time: 0,
                update_time: 0,
                timestamp: 0,
                built_in: false,
                content_hash: String::new(),
                v: 0,
            };
            store.packages().create(&package).await.unwrap();
            let q = Query::new().filter(Filter::and().expr(Expr::eq("id", package.id)));
            let ret = store.packages().query(&q).await;
            assert!(ret.is_ok());
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_package_query_by_offset_count() {
            let Some(store) = store().await else { return; };
            let name = shortid();
            for _i in 0..10 {
                let package = Package {
                    id: shortid(),
                    name: name.clone(),
                    desc: "desc".to_string(),
                    icon: "icon".to_string(),
                    doc: "doc".to_string(),
                    version: "0.1.0".to_string(),
                    schema: "{}".to_string(),
                    options: None,
                    run_as: acts::ActRunAs::Func,
                    resources: "[]".to_string(),
                    catalog: acts::ActPackageCatalog::Core,
                    create_time: 100,
                    update_time: 0,
                    timestamp: 0,
                    built_in: false,
                    content_hash: String::new(),
                    v: 0,
                };
                store.packages().create(&package).await.unwrap();
            }

            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("name", name.clone()))
                        .expr(Expr::eq("create_time", 100)),
                )
                .offset(0)
                .limit(5);
            let ret = store.packages().query(&q).await.unwrap();
            assert_eq!(ret.count, 10);
            assert_eq!(ret.rows.len(), 5);

            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("name", name.clone()))
                        .expr(Expr::eq("create_time", 100)),
                )
                .offset(9)
                .limit(5);
            let ret = store.packages().query(&q).await.unwrap();
            assert_eq!(ret.count, 10);
            assert_eq!(ret.rows.len(), 1);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_package_query_by_cond_and() {
            let Some(store) = store().await else { return; };
            let name = shortid();
            for _ in 0..10 {
                let package = Package {
                    id: shortid(),
                    name: name.clone(),
                    desc: "desc".to_string(),
                    icon: "icon".to_string(),
                    doc: "doc".to_string(),
                    version: "0.1.0".to_string(),
                    schema: "{}".to_string(),
                    options: None,
                    run_as: acts::ActRunAs::Func,
                    resources: "[]".to_string(),
                    catalog: acts::ActPackageCatalog::Core,
                    create_time: 200,
                    update_time: 100,
                    timestamp: 0,
                    built_in: false,
                    content_hash: String::new(),
                    v: 0,
                };
                store.packages().create(&package).await.unwrap();
            }

            let q = Query::new().offset(0).limit(10).filter(
                Filter::and()
                    .expr(Expr::eq("name", name.clone()))
                    .expr(Expr::eq("built_in", false))
                    .expr(Expr::eq("create_time", 200))
                    .expr(Expr::eq("update_time", 100)),
            );
            let ret = store.packages().query(&q).await.unwrap();
            assert_eq!(ret.count, 10);

            let q = Query::new().offset(0).limit(10).filter(
                Filter::and()
                    .expr(Expr::eq("name", name.clone()))
                    .expr(Expr::eq("built_in", false))
                    .expr(Expr::eq("create_time", 200))
                    .expr(Expr::eq("update_time", 200)),
            );
            let ret = store.packages().query(&q).await.unwrap();
            assert_eq!(ret.count, 0);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_package_query_by_cond_or() {
            let Some(store) = store().await else { return; };
            let name = shortid();
            for _ in 0..10 {
                let package = Package {
                    id: shortid(),
                    name: name.clone(),
                    desc: "desc".to_string(),
                    icon: "icon".to_string(),
                    doc: "doc".to_string(),
                    version: "0.1.0".to_string(),
                    schema: "{}".to_string(),
                    options: None,
                    run_as: acts::ActRunAs::Func,
                    resources: "[]".to_string(),
                    catalog: acts::ActPackageCatalog::Core,
                    create_time: 300,
                    update_time: 0,
                    timestamp: 0,
                    built_in: false,
                    content_hash: String::new(),
                    v: 0,
                };
                store.packages().create(&package).await.unwrap();
            }

            for _ in 0..10 {
                let package = Package {
                    id: shortid(),
                    name: name.clone(),
                    desc: "desc".to_string(),
                    icon: "icon".to_string(),
                    doc: "doc".to_string(),
                    version: "0.2.0".to_string(),
                    schema: "{}".to_string(),
                    options: None,
                    run_as: acts::ActRunAs::Func,
                    resources: "[]".to_string(),
                    catalog: acts::ActPackageCatalog::Core,
                    create_time: 300,
                    update_time: 0,
                    timestamp: 0,
                    built_in: false,
                    content_hash: String::new(),
                    v: 0,
                };
                store.packages().create(&package).await.unwrap();
            }

            let q = Query::new().offset(0).limit(100).filter(
                Filter::and()
                    .expr(Expr::eq("name", name.clone()))
                    .expr(Expr::eq("create_time", 300))
                    .push(
                        Filter::or()
                            .expr(Expr::eq("version", "0.1.0"))
                            .expr(Expr::eq("version", "0.2.0")),
                    ),
            );
            let ret = store.packages().query(&q).await.unwrap();
            assert_eq!(ret.count, 20);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_package_query_by_order() {
            let Some(store) = store().await else { return; };
            let name = shortid();
            for i in 0..10 {
                let package = Package {
                    id: shortid(),
                    name: name.clone(),
                    desc: format!("test-{}", i + 1),
                    icon: "icon".to_string(),
                    doc: "doc".to_string(),
                    version: "0.1.0".to_string(),
                    schema: "{}".to_string(),
                    options: None,
                    run_as: acts::ActRunAs::Func,
                    resources: "[]".to_string(),
                    catalog: acts::ActPackageCatalog::Core,
                    create_time: 400,
                    update_time: 0,
                    timestamp: timestamp(),
                    built_in: false,
                    content_hash: String::new(),
                    v: 0,
                };
                store.packages().create(&package).await.unwrap();
            }

            let q = Query::new()
                .offset(0)
                .limit(100)
                .filter(
                    Filter::and()
                        .expr(Expr::eq("name", name.clone()))
                        .expr(Expr::eq("built_in", false))
                        .expr(Expr::eq("create_time", 400)),
                )
                .order("timestamp", Sort::Asc);
            let ret = store.packages().query(&q).await.unwrap();
            assert_eq!(ret.rows.last().unwrap().desc, "test-10");

            let q = Query::new()
                .offset(0)
                .limit(100)
                .filter(
                    Filter::and()
                        .expr(Expr::eq("name", name.clone()))
                        .expr(Expr::eq("built_in", false))
                        .expr(Expr::eq("create_time", 400)),
                )
                .order("timestamp", Sort::Desc);
            let ret = store.packages().query(&q).await.unwrap();
            assert_eq!(ret.rows.last().unwrap().desc, "test-1");
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_package_update() {
            let Some(store) = store().await else { return; };

            let id = longid();
            let package = Package {
                id,
                name: "test name".to_string(),
                desc: "desc".to_string(),
                icon: "icon".to_string(),
                doc: "doc".to_string(),
                version: "0.1.0".to_string(),
                schema: "{}".to_string(),
                options: None,
                run_as: acts::ActRunAs::Func,
                resources: "[]".to_string(),
                catalog: acts::ActPackageCatalog::Core,
                create_time: 0,
                update_time: 0,
                timestamp: 0,
                built_in: false,
                content_hash: String::new(),
                v: 0,
            };
            store.packages().create(&package).await.unwrap();
            let mut p = store.packages().find(&package.id).await.unwrap().unwrap();
            p.desc = "my desc".to_string();
            p.version = "0.2.0".to_string();
            store.packages().upsert(&p).await.unwrap();

            let p2 = store.packages().find(&package.id).await.unwrap().unwrap();
            assert_eq!(p2.desc, "my desc");
            assert_eq!(p2.version, "0.2.0");
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_package_remove() {
            let Some(store) = store().await else { return; };

            let id = longid();
            let package = Package {
                id,
                name: "test name".to_string(),
                desc: "desc".to_string(),
                icon: "icon".to_string(),
                doc: "doc".to_string(),
                version: "0.1.0".to_string(),
                schema: "{}".to_string(),
                options: None,
                run_as: acts::ActRunAs::Func,
                resources: "[]".to_string(),
                catalog: acts::ActPackageCatalog::Core,
                create_time: 0,
                update_time: 0,
                timestamp: 0,
                built_in: false,
                content_hash: String::new(),
                v: 0,
            };
            store.packages().create(&package).await.unwrap();
            store.packages().delete(&package.id).await.unwrap();

            let ret = store.packages().find(&package.id).await.unwrap();
            assert!(ret.is_none());
        }

        // ========== upcast version migration tests ==========

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_upcast_model_version() {
            let Some(store) = store().await else { return; };
            let model = Model {
                id: shortid(),
                name: "upcast-model".to_string(),
                desc: "desc".to_string(),
                ver: "0.1.0".to_string(),
                size: 1245,
                create_time: 0,
                update_time: 0,
                data: "{}".to_string(),
                view: None,
                timestamp: 0,
                v: 0,
            };
            store.models().create(&model).await.expect("create model");

            // find goes through upcast
            let found = store.models().find(&model.id).await.unwrap().unwrap();
            assert_eq!(found.id, model.id);
            assert_eq!(found.v, 0);

            // query goes through upcast
            let q = Query::new()
                .filter(Filter::and().expr(Expr::eq("id", model.id.clone())))
                .limit(1);
            let page = store.models().query(&q).await.unwrap();
            assert_eq!(page.rows.len(), 1);
            assert_eq!(page.rows[0].v, 0);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_task_vars_create_and_find() {
            let Some(store) = store().await else { return; };
            let pid = longid();
            let vars = TaskVars {
                id: comp_id(&pid, "t1").id(),
                pid: pid.clone(),
                tid: "t1".to_string(),
                data: json!({"a": 1, "name": "x"}).to_string(),
                sealed: json!({"profile": {"scope": "workflow"}}).to_string(),
                v: 0,
                source_revision: String::new(),
            };
            store.vars().create(&vars).await.expect("create task vars");

            let found = store.vars().find(&vars.id).await.unwrap().unwrap();
            assert_eq!(found.id, vars.id);
            assert_eq!(found.pid, pid);
            assert_eq!(found.tid, "t1");
            assert_eq!(found.data, vars.data);
            assert_eq!(found.sealed, vars.sealed);
            assert_eq!(found.v, 0);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_task_vars_query_by_pid() {
            let Some(store) = store().await else { return; };
            let pid = longid();
            for tid in ["t1", "t2", "t3"] {
                let vars = TaskVars {
                    id: comp_id(&pid, tid).id(),
                    pid: pid.clone(),
                    tid: tid.to_string(),
                    data: json!({"tid": tid}).to_string(),
                    sealed: String::new(),
                    v: 0,
                    source_revision: String::new(),
                };
                store.vars().create(&vars).await.expect("create task vars");
            }
            // another process's rows must not leak into the pid query
            let other_pid = longid();
            let other = TaskVars {
                id: comp_id(&other_pid, "tx").id(),
                pid: other_pid.clone(),
                tid: "tx".to_string(),
                data: "{}".to_string(),
                sealed: String::new(),
                v: 0,
                source_revision: String::new(),
            };
            store.vars().create(&other).await.expect("create task vars");

            let q = Query::new().filter(Filter::and().expr(Expr::eq("pid", pid.clone())));
            let page = store.vars().query(&q).await.unwrap();
            assert_eq!(page.rows.len(), 3, "pid-scoped scan returns only this process's rows");
            assert!(page.rows.iter().all(|r| r.pid == pid));

            // tid is a secondary index
            let q = Query::new().filter(
                Filter::and()
                    .expr(Expr::eq("pid", pid.clone()))
                    .expr(Expr::eq("tid", "t2".to_string())),
            );
            let page = store.vars().query(&q).await.unwrap();
            assert_eq!(page.rows.len(), 1);
            assert_eq!(page.rows[0].tid, "t2");
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_task_vars_update() {
            let Some(store) = store().await else { return; };
            let pid = longid();
            let vars = TaskVars {
                id: comp_id(&pid, "t1").id(),
                pid: pid.clone(),
                tid: "t1".to_string(),
                data: json!({"a": 1}).to_string(),
                sealed: String::new(),
                v: 0,
                source_revision: String::new(),
            };
            store.vars().create(&vars).await.expect("create task vars");

            let mut updated = vars.clone();
            updated.data = json!({"a": 2, "b": 3}).to_string();
            updated.sealed = json!({"s": 1}).to_string();
            store.vars().upsert(&updated).await.expect("update task vars");

            let found = store.vars().find(&vars.id).await.unwrap().unwrap();
            assert_eq!(found.data, updated.data);
            assert_eq!(found.sealed, updated.sealed);

            // update must not duplicate the row
            let q = Query::new()
                .filter(Filter::and().expr(Expr::eq("id", vars.id.clone())))
                .limit(10);
            let page = store.vars().query(&q).await.unwrap();
            assert_eq!(page.rows.len(), 1);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_task_vars_remove() {
            let Some(store) = store().await else { return; };
            let pid = longid();
            let vars = TaskVars {
                id: comp_id(&pid, "t1").id(),
                pid: pid.clone(),
                tid: "t1".to_string(),
                data: json!({"a": 1}).to_string(),
                sealed: String::new(),
                v: 0,
                source_revision: String::new(),
            };
            store.vars().create(&vars).await.expect("create task vars");

            assert!(store.vars().delete(&vars.id).await.unwrap());
            assert!(store.vars().find(&vars.id).await.unwrap().is_none());

            let q = Query::new()
                .filter(Filter::and().expr(Expr::eq("pid", pid.clone())))
                .limit(10);
            let page = store.vars().query(&q).await.unwrap();
            assert_eq!(page.rows.len(), 0, "index rows are removed with the data row");
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_upcast_task_vars_version() {
            let Some(store) = store().await else { return; };
            let pid = longid();
            let vars = TaskVars {
                id: comp_id(&pid, "t1").id(),
                pid: pid.clone(),
                tid: "t1".to_string(),
                data: json!({"a": 1}).to_string(),
                sealed: String::new(),
                v: 0,
                source_revision: String::new(),
            };
            store.vars().create(&vars).await.expect("create task vars");

            // find goes through upcast
            let found = store.vars().find(&vars.id).await.unwrap().unwrap();
            assert_eq!(found.id, vars.id);
            assert_eq!(found.v, 0);

            // query goes through upcast
            let q = Query::new()
                .filter(Filter::and().expr(Expr::eq("id", vars.id.clone())))
                .limit(1);
            let page = store.vars().query(&q).await.unwrap();
            assert_eq!(page.rows.len(), 1);
            assert_eq!(page.rows[0].v, 0);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_upcast_proc_version() {
            let Some(store) = store().await else { return; };
            let proc = Proc {
                id: shortid(),
                name: "upcast-proc".to_string(),
                mid: longid(),
                state: "running".to_string(),
                start_time: 0,
                end_time: 0,
                timestamp: timestamp(),
                model: "{}".to_string(),
                env: "{}".to_string(),
                err: None,
                removable: false,
                v: 0,
                source_revision: String::new(),
            };
            store.procs().create(&proc).await.expect("create proc");

            // find goes through upcast
            let found = store.procs().find(&proc.id).await.unwrap().unwrap();
            assert_eq!(found.id, proc.id);
            assert_eq!(found.v, 0);

            // query goes through upcast
            let q = Query::new()
                .filter(Filter::and().expr(Expr::eq("id", proc.id.clone())))
                .limit(1);
            let page = store.procs().query(&q).await.unwrap();
            assert_eq!(page.rows.len(), 1);
            assert_eq!(page.rows[0].v, 0);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_upcast_task_version() {
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();
            let task = Task {
                id: shortid(),
                name: "upcast-task".to_string(),
                prev: None,
                next: vec![],
                parent: None,
                kind: "step".to_string(),
                pid: pid.clone(),
                tid: tid.clone(),
                node_data: "{}".to_string(),
                state: "none".to_string(),
                start_time: 0,
                end_time: 0,
                timestamp: timestamp(),
                err: None,
                v: 0,
                source_revision: String::new(),
            };
            store.tasks().create(&task).await.expect("create task");

            // find goes through upcast
            let found = store.tasks().find(&task.id).await.unwrap().unwrap();
            assert_eq!(found.id, task.id);
            assert_eq!(found.v, 0);

            // query goes through upcast
            let q = Query::new()
                .filter(Filter::and().expr(Expr::eq("id", task.id.clone())))
                .limit(1);
            let page = store.tasks().query(&q).await.unwrap();
            assert_eq!(page.rows.len(), 1);
            assert_eq!(page.rows[0].v, 0);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_upcast_message_version() {
            let Some(store) = store().await else { return; };
            let msg = Message {
                id: shortid(),
                name: "upcast-msg".to_string(),
                pid: longid(),
                tid: shortid(),
                nid: shortid(),
                mid: shortid(),
                state: MessageState::Created,
                start_time: 0,
                end_time: 0,
                r#type: "step".to_string(),
                uses: Some("package".to_string()),
                inputs: json!({}).to_string(),
                outputs: json!({}).to_string(),
                create_time: 0,
                timestamp: 0,
                v: 0,
                ..Default::default()
                        };
            store.messages().create(&msg).await.expect("create message");

            // find goes through upcast
            let found = store.messages().find(&msg.id).await.unwrap().unwrap();
            assert_eq!(found.id, msg.id);
            assert_eq!(found.v, 3);

            // query goes through upcast
            let q = Query::new()
                .filter(Filter::and().expr(Expr::eq("id", msg.id.clone())))
                .limit(1);
            let page = store.messages().query(&q).await.unwrap();
            assert_eq!(page.rows.len(), 1);
            assert_eq!(page.rows[0].v, 3);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_upcast_package_version() {
            let Some(store) = store().await else { return; };
            let package = Package {
                id: longid(),
                name: "upcast-pkg".to_string(),
                desc: "desc".to_string(),
                icon: "icon".to_string(),
                doc: "doc".to_string(),
                version: "0.1.0".to_string(),
                schema: "{}".to_string(),
                options: None,
                run_as: acts::ActRunAs::Func,
                resources: "[]".to_string(),
                catalog: acts::ActPackageCatalog::Core,
                create_time: 0,
                update_time: 0,
                timestamp: 0,
                built_in: false,
                content_hash: String::new(),
                v: 0,
            };
            store
                .packages()
                .create(&package)
                .await
                .expect("create package");

            // find goes through upcast
            let found = store.packages().find(&package.id).await.unwrap().unwrap();
            assert_eq!(found.id, package.id);
            assert_eq!(found.v, 0);

            // query goes through upcast
            let q = Query::new()
                .filter(Filter::and().expr(Expr::eq("id", package.id.clone())))
                .limit(1);
            let page = store.packages().query(&q).await.unwrap();
            assert_eq!(page.rows.len(), 1);
            assert_eq!(page.rows[0].v, 0);
        }

        // ========== order_by indexed-field matching tests ==========

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_order_by_matches_indexed_field_asc() {
            // When order_by field matches an indexed field, the scan direction
            // should be determined by that field's direction (not .first()).
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();

            // Create messages with different status values (indexed field on Message)
            let statuses = [
                DeliveryStatus::Completed, // 2
                DeliveryStatus::Created,   // 0
                DeliveryStatus::Acked,     // 1
                DeliveryStatus::Error,     // 3
            ];
            for &status in &statuses {
                for _ in 0..5 {
                    let msg = Delivery {
                        id: shortid(),
                        msg_id: shortid(),
                        pid: pid.clone(),
                        tid: tid.clone(),
                        chan_id: "test1".to_string(),
                        chan_pattern: "*:*:*:*".to_string(),
                        status,
                        retry_times: 0,
                        create_time: 0,
                        update_time: 0,
                        timestamp: 0,
                        v: 0,
                        ..Default::default()
                                        };
                    store.deliveries().create(&msg).await.unwrap();
                }
            }

            // Order by status ascending (indexed field) — should scan forward
            let q = Query::new()
                .filter(Filter::and().expr(Expr::eq("pid", pid.clone())))
                .order("status", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.deliveries().query(&q).await.unwrap();
            assert_eq!(ret.count, 20);
            for i in 1..ret.rows.len() {
                let prev: i64 = ret.rows[i - 1].status.into();
                let curr: i64 = ret.rows[i].status.into();
                assert!(
                    prev <= curr,
                    "expected ascending status: prev={prev} curr={curr} at index {i}"
                );
            }
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_order_by_matches_indexed_field_desc() {
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();

            let statuses = [
                DeliveryStatus::Created,   // 0
                DeliveryStatus::Acked,     // 1
                DeliveryStatus::Completed, // 2
                DeliveryStatus::Error,     // 3
            ];
            for &status in &statuses {
                for _ in 0..5 {
                    let msg = Delivery {
                        id: shortid(),
                        msg_id: shortid(),
                        pid: pid.clone(),
                        tid: tid.clone(),
                        chan_id: "test1".to_string(),
                        chan_pattern: "*:*:*:*".to_string(),
                        status,
                        retry_times: 0,
                        create_time: 0,
                        update_time: 0,
                        timestamp: 0,
                        v: 0,
                        ..Default::default()
                                        };
                    store.deliveries().create(&msg).await.unwrap();
                }
            }

            // Order by status descending — is_rev should be true
            let q = Query::new()
                .filter(Filter::and().expr(Expr::eq("pid", pid.clone())))
                .order("status", Sort::Desc)
                .offset(0)
                .limit(100);
            let ret = store.deliveries().query(&q).await.unwrap();
            assert_eq!(ret.count, 20);
            for i in 1..ret.rows.len() {
                let prev: i64 = ret.rows[i - 1].status.into();
                let curr: i64 = ret.rows[i].status.into();
                assert!(
                    prev >= curr,
                    "expected descending status: prev={prev} curr={curr} at index {i}"
                );
            }
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_order_by_multi_fields_indexed_match() {
            // When order_by has multiple entries and a non-first one matches
            // an indexed field, the scan direction is taken from the first
            // matching indexed field, not from the first order_by entry.
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();

            for i in 0..20 {
                let status = if i < 5 {
                    DeliveryStatus::Created
                } else if i < 10 {
                    DeliveryStatus::Acked
                } else if i < 15 {
                    DeliveryStatus::Completed
                } else {
                    DeliveryStatus::Error
                };
                let msg = Delivery {
                    id: shortid(),
                    msg_id: shortid(),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    chan_id: "test1".to_string(),
                    chan_pattern: "*:*:*:*".to_string(),
                    status,
                    retry_times: 0,
                    create_time: 0,
                    update_time: 0,
                    timestamp: 0,
                    v: 0,
                    ..Default::default()
                                };
                store.deliveries().create(&msg).await.unwrap();
            }

            // name is NOT indexed, status IS indexed.
            // The fix should match "status" (indexed) not "update_time" (unindexed).
            let q = Query::new()
                .filter(Filter::and().expr(Expr::eq("pid", pid.clone())))
                .order("update_time", Sort::Asc) // NOT indexed — should be skipped
                .order("status", Sort::Asc) // IS indexed — should determine is_rev
                .offset(0)
                .limit(100);
            let ret = store.deliveries().query(&q).await.unwrap();
            assert_eq!(ret.count, 20);
            for i in 1..ret.rows.len() {
                let prev: i64 = ret.rows[i - 1].status.into();
                let curr: i64 = ret.rows[i].status.into();
                assert!(
                    prev <= curr,
                    "expected ascending status (multi-field): prev={prev} curr={curr} at index {i}"
                );
            }
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_pagination_with_indexed_order_by() {
            // Verify that pagination metadata (count, page sizes) is correct
            // when order_by uses an indexed field.
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();

            // Insert 20 messages with status 0..3, 5 of each
            for &status in &[
                DeliveryStatus::Created,
                DeliveryStatus::Acked,
                DeliveryStatus::Completed,
                DeliveryStatus::Error,
            ] {
                for _ in 0..5 {
                    let msg = Delivery {
                        id: shortid(),
                        msg_id: shortid(),
                        pid: pid.clone(),
                        tid: tid.clone(),
                        chan_id: "test1".to_string(),
                        chan_pattern: "*:*:*:*".to_string(),
                        status,
                        retry_times: 0,
                        create_time: 0,
                        update_time: 0,
                        timestamp: 0,
                        v: 0,
                        ..Default::default()
                                        };
                    store.deliveries().create(&msg).await.unwrap();
                }
            }

            // Ascending: verify within-page ordering and pagination metadata.
            let mut seen_ids = HashSet::new();
            {
                let q = Query::new()
                    .filter(Filter::and().expr(Expr::eq("pid", pid.clone())))
                    .order("status", Sort::Asc)
                    .offset(0)
                    .limit(7);
                let page = store.deliveries().query(&q).await.unwrap();
                assert_eq!(page.count, 20);
                assert_eq!(page.rows.len(), 7);
                assert_eq!(page.page_size, 7);
                assert_eq!(page.page_num, 1);
                assert_eq!(page.page_count, 3); // 20 / 7 = 3 pages
                // Within-page ordering must be ascending
                for i in 1..page.rows.len() {
                    let prev: i64 = page.rows[i - 1].status.into();
                    let curr: i64 = page.rows[i].status.into();
                    assert!(prev <= curr, "asc within page: prev={prev} curr={curr}");
                }
                for row in &page.rows {
                    seen_ids.insert(row.id.clone());
                }
            }

            // Second page (offset=7, limit=7)
            {
                let q = Query::new()
                    .filter(Filter::and().expr(Expr::eq("pid", pid.clone())))
                    .order("status", Sort::Asc)
                    .offset(7)
                    .limit(7);
                let page = store.deliveries().query(&q).await.unwrap();
                assert_eq!(page.count, 20);
                assert_eq!(page.rows.len(), 7);
                assert_eq!(page.page_num, 2);
                for row in &page.rows {
                    assert!(
                        seen_ids.insert(row.id.clone()),
                        "duplicate id across pages: {}",
                        row.id
                    );
                }
                for i in 1..page.rows.len() {
                    let prev: i64 = page.rows[i - 1].status.into();
                    let curr: i64 = page.rows[i].status.into();
                    assert!(prev <= curr, "asc within page 2: prev={prev} curr={curr}");
                }
            }

            // Third page (offset=14, limit=7 → only 6 left)
            {
                let q = Query::new()
                    .filter(Filter::and().expr(Expr::eq("pid", pid.clone())))
                    .order("status", Sort::Asc)
                    .offset(14)
                    .limit(7);
                let page = store.deliveries().query(&q).await.unwrap();
                assert_eq!(page.count, 20);
                assert_eq!(page.rows.len(), 6);
                assert_eq!(page.page_num, 3);
                for row in &page.rows {
                    assert!(
                        seen_ids.insert(row.id.clone()),
                        "duplicate id across pages: {}",
                        row.id
                    );
                }
            }
            // All 20 unique IDs collected
            assert_eq!(seen_ids.len(), 20);

            // Descending: verify within-page ordering
            {
                let q = Query::new()
                    .filter(Filter::and().expr(Expr::eq("pid", pid.clone())))
                    .order("status", Sort::Desc)
                    .offset(0)
                    .limit(7);
                let page = store.deliveries().query(&q).await.unwrap();
                assert_eq!(page.count, 20);
                assert_eq!(page.rows.len(), 7);
                for i in 1..page.rows.len() {
                    let prev: i64 = page.rows[i - 1].status.into();
                    let curr: i64 = page.rows[i].status.into();
                    assert!(prev >= curr, "desc within page: prev={prev} curr={curr}");
                }
            }
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_order_by_pages_are_global_slices() {
            // Regression: order_by used to run AFTER pagination, so a page was
            // an arbitrary id-sorted batch re-ordered in isolation. Pages must
            // now be consecutive slices of the globally sorted result.
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();
            for &status in &[
                DeliveryStatus::Created,
                DeliveryStatus::Acked,
                DeliveryStatus::Completed,
                DeliveryStatus::Error,
            ] {
                for _ in 0..5 {
                    let msg = Delivery {
                        id: shortid(),
                        msg_id: shortid(),
                        pid: pid.clone(),
                        tid: tid.clone(),
                        chan_id: "test1".to_string(),
                        chan_pattern: "*:*:*:*".to_string(),
                        status,
                        retry_times: 0,
                        create_time: 0,
                        update_time: 0,
                        timestamp: 0,
                        v: 0,
                        ..Default::default()
                                        };
                    store.deliveries().create(&msg).await.unwrap();
                }
            }
            let base = Query::new().filter(Filter::and().expr(Expr::eq("pid", pid.clone())));
            for order in [Sort::Asc, Sort::Desc] {
                let full: Vec<String> = store
                    .deliveries()
                    .query(&base.clone().order("status", order.clone()).limit(100))
                    .await
                    .unwrap()
                    .rows
                    .iter()
                    .map(|m| m.id.clone())
                    .collect();
                assert_eq!(full.len(), 20);
                let mut seen = HashSet::new();
                for (idx, offset) in [0usize, 7, 14].into_iter().enumerate() {
                    let page = store
                        .deliveries()
                        .query(
                            &base
                                .clone()
                                .order("status", order.clone())
                                .limit(7)
                                .offset(offset),
                        )
                        .await
                        .unwrap();
                    let expect = &full[offset..full.len().min(offset + 7)];
                    let got: Vec<String> = page.rows.iter().map(|m| m.id.clone()).collect();
                    assert_eq!(
                        got,
                        expect,
                        "{order:?} page {idx} must equal the global rows [{offset}..{})",
                        offset + 7
                    );
                    for id in got {
                        assert!(seen.insert(id), "duplicate id across pages");
                    }
                }
                assert_eq!(seen.len(), 20, "{order:?} pages cover the whole set");
            }
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_indexed_integer_filter() {
            // Verify that filtering by integer indexed fields works correctly
            // (tests zero-padded index key construction and scan_key matching).
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();

            let timestamps: Vec<i64> = vec![500, 1, 100, 5, 50, 10];
            for &ts in &timestamps {
                let msg = Message {
                    id: shortid(),
                    name: format!("ts-{}", ts),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    nid: shortid(),
                    mid: shortid(),
                    state: MessageState::Created,
                    start_time: 0,
                    end_time: 0,
                    r#type: "step".to_string(),
                    uses: Some("package".to_string()),
                    inputs: json!({}).to_string(),
                    outputs: json!({}).to_string(),
                    create_time: 0,
                    timestamp: ts,
                    v: 0,
                    ..Default::default()
                                };
                store.messages().create(&msg).await.unwrap();
            }

            // Filter by timestamp=1 (tests zero-padded scan key "00000000000000000001")
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::eq("timestamp", 1)),
                )
                .order("timestamp", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].timestamp, 1);
            assert_eq!(ret.rows[0].name, "ts-1");

            // Filter by timestamp=100 (three digits — tests padding handles mixed widths)
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::eq("timestamp", 100)),
                )
                .order("timestamp", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].timestamp, 100);

            // Filter by timestamp=500 (three digits)
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::eq("timestamp", 500)),
                )
                .order("timestamp", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].timestamp, 500);

            // Filter by status=Created (indexed integer field, value=0).
            // Since the split, status lives on the separated deliveries
            // collection: seed six deliveries (status=Created) for this pid.
            for _ in 0..6 {
                let msg = Delivery {
                    id: shortid(),
                    msg_id: shortid(),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    chan_id: "test1".to_string(),
                    chan_pattern: "*:*:*:*".to_string(),
                    status: DeliveryStatus::Created,
                    retry_times: 0,
                    create_time: 0,
                    update_time: 0,
                    timestamp: 0,
                    v: 0,
                    ..Default::default()
                                };
                store.deliveries().create(&msg).await.unwrap();
            }
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::eq("status", DeliveryStatus::Created as i32)),
                )
                .offset(0)
                .limit(100);
            let ret = store.deliveries().query(&q).await.unwrap();
            assert_eq!(ret.count, 6);
            // Double-check: filter for a status that no delivery has
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::eq("status", DeliveryStatus::Error as i32)),
                )
                .offset(0)
                .limit(100);
            let ret = store.deliveries().query(&q).await.unwrap();
            assert_eq!(ret.count, 0);
        }

        // ========== Between / In / Range query tests ==========

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_between_on_indexed_integer_field() {
            // Between on timestamp (indexed integer field) — inclusive range scan
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();

            // Insert messages with timestamps 100, 200, 300, 400, 500
            let timestamps: Vec<i64> = vec![100, 200, 300, 400, 500];
            for &ts in &timestamps {
                let msg = Message {
                    id: shortid(),
                    name: format!("ts-{}", ts),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    nid: shortid(),
                    mid: shortid(),
                    state: MessageState::Created,
                    start_time: 0,
                    end_time: 0,
                    r#type: "step".to_string(),
                    uses: Some("package".to_string()),
                    inputs: json!({}).to_string(),
                    outputs: json!({}).to_string(),
                    create_time: 0,
                    timestamp: ts,
                    v: 0,
                    ..Default::default()
                                };
                store.messages().create(&msg).await.unwrap();
            }

            // Between 150 and 450 (inclusive) — should match 200, 300, 400
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::between("timestamp", 150, 450)),
                )
                .order("timestamp", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 3);
            assert_eq!(ret.rows[0].timestamp, 200);
            assert_eq!(ret.rows[1].timestamp, 300);
            assert_eq!(ret.rows[2].timestamp, 400);

            // Inclusive Between keeps the exact upper boundary (100 and 200)
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::between("timestamp", 100, 200)),
                )
                .order("timestamp", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 2);
            assert_eq!(ret.rows[0].timestamp, 100);
            assert_eq!(ret.rows[1].timestamp, 200);

            // Degenerate inclusive range still matches the exact value
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::between("timestamp", 100, 100)),
                )
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].timestamp, 100);

            // Range that covers all data
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::between("timestamp", 0, 999)),
                )
                .order("timestamp", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 5);

            // Range that matches nothing (above all values)
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::between("timestamp", 600, 900)),
                )
                .order("timestamp", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 0);

            // Range that matches nothing (below all values)
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::between("timestamp", 1, 50)),
                )
                .order("timestamp", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 0);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_between_on_indexed_string_field() {
            // Between on state (indexed string field on Proc)
            // Use unique state values to avoid collisions with data from other tests
            let Some(store) = store().await else { return; };
            let workflow = create_workflow();
            let prefix = shortid();
            let states: Vec<String> = vec![
                format!("{}-between-a", prefix),
                format!("{}-between-b", prefix),
                format!("{}-between-c", prefix),
                format!("{}-between-d", prefix),
                format!("{}-between-e", prefix),
            ];
            for state in &states {
                let mut proc = create_proc(&shortid(), "none", &workflow);
                proc.state = state.clone();
                store.procs().create(&proc).await.expect("create proc");
            }

            // Between on a string field with inclusive bounds (all five states
            // are within [<prefix>-between-a, <prefix>-between-f]); string
            // range scans are served by the full data-scan fallback path
            let q = Query::new()
                .filter(Filter::and().expr(Expr::between(
                    "state",
                    format!("{}-between-a", prefix),
                    format!("{}-between-f", prefix),
                )))
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 5, "all five states must match");
            let mut got: Vec<String> = ret.rows.iter().map(|p| p.state.clone()).collect();
            got.sort();
            assert_eq!(got, states);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_eq_isolates_hyphenated_string_value() {
            // Eq on an indexed string must not reach stored values that extend
            // the query value with a hyphen ("-" is KEY_SEP and is escaped in
            // the value encoding)
            let Some(store) = store().await else { return; };
            let workflow = create_workflow();
            let base = format!("st-{}", shortid());

            for (i, state) in [base.clone(), format!("{}-v2", base), "other-x".to_string()]
                .into_iter()
                .enumerate()
            {
                let mut proc = create_proc(&format!("p{}", i), "none", &workflow);
                proc.state = state;
                store.procs().create(&proc).await.expect("create proc");
            }

            let q = Query::new()
                .filter(Filter::and().expr(Expr::eq("state", base.clone())))
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1, "hyphen-extension value must not match Eq");
            assert_eq!(ret.rows[0].state, base);

            let q = Query::new()
                .filter(Filter::and().expr(Expr::eq("state", format!("{}-v2", base))))
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].state, format!("{}-v2", base));
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_in_on_indexed_integer_field() {
            // In on status (indexed integer field on Message)
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();

            let statuses = vec![
                DeliveryStatus::Created,
                DeliveryStatus::Acked,
                DeliveryStatus::Completed,
                DeliveryStatus::Error,
            ];
            for &status in &statuses {
                for _ in 0..5 {
                    let msg = Delivery {
                        id: shortid(),
                        msg_id: shortid(),
                        pid: pid.clone(),
                        tid: tid.clone(),
                        chan_id: "test1".to_string(),
                        chan_pattern: "*:*:*:*".to_string(),
                        status,
                        retry_times: 0,
                        create_time: 0,
                        update_time: 0,
                        timestamp: 0,
                        v: 0,
                        ..Default::default()
                                        };
                    store.deliveries().create(&msg).await.unwrap();
                }
            }

            // In with two statuses: Created(0) and Completed(2)
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::r#in(
                            "status",
                            vec![
                                DeliveryStatus::Created as i32,
                                DeliveryStatus::Completed as i32,
                            ],
                        )),
                )
                .order("status", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.deliveries().query(&q).await.unwrap();
            assert_eq!(ret.count, 10); // 5 Created + 5 Completed

            // Verify all results have the correct status
            for row in &ret.rows {
                assert!(
                    row.status == DeliveryStatus::Created
                        || row.status == DeliveryStatus::Completed
                );
            }

            // In with single value
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::r#in("status", vec![DeliveryStatus::Error as i32])),
                )
                .offset(0)
                .limit(100);
            let ret = store.deliveries().query(&q).await.unwrap();
            assert_eq!(ret.count, 5); // 5 Error

            // In with no matching values
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::r#in("status", vec![99i32, 100i32])),
                )
                .offset(0)
                .limit(100);
            let ret = store.deliveries().query(&q).await.unwrap();
            assert_eq!(ret.count, 0);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_in_on_indexed_string_field() {
            // In on state (indexed string field on Proc)
            // Use unique state values to avoid collisions with data from other tests
            let Some(store) = store().await else { return; };
            let workflow = create_workflow();
            let prefix = shortid();
            let states = vec![
                format!("{}-in-a", prefix),
                format!("{}-in-b", prefix),
                format!("{}-in-c", prefix),
                format!("{}-in-d", prefix),
                format!("{}-in-e", prefix),
            ];
            for state in &states {
                for _ in 0..5 {
                    let mut proc = create_proc(&shortid(), "none", &workflow);
                    proc.state = state.clone();
                    store.procs().create(&proc).await.expect("create proc");
                }
            }

            // In with two states
            let q = Query::new()
                .filter(Filter::and().expr(Expr::r#in(
                    "state",
                    vec![format!("{}-in-a", prefix), format!("{}-in-b", prefix)],
                )))
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 10); // 5 a + 5 b
            for row in &ret.rows {
                assert!(
                    row.state == format!("{}-in-a", prefix)
                        || row.state == format!("{}-in-b", prefix)
                );
            }
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_between_on_non_indexed_field() {
            // Between on name (NOT an indexed field) — tests the fallback path
            // that scans all data and filters in-memory via Expr::op()
            let Some(store) = store().await else { return; };
            let workflow = Workflow::new()
                .with_id(&shortid())
                .with_step(|step| step.with_id("step1"));

            // Create procs with names that sort predictably
            let names = vec!["aaa", "bbb", "ccc", "ddd", "eee"];
            for name in &names {
                let mut proc = create_proc(&shortid(), "none", &workflow);
                proc.name = name.to_string();
                store.procs().create(&proc).await.expect("create proc");
            }

            // Between "bbb" and "ddd" (inclusive), scoped by unique mid
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::between("name", "bbb", "ddd")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 3); // bbb, ccc, ddd
            let result_names: Vec<&str> = ret.rows.iter().map(|r| r.name.as_str()).collect();
            assert!(result_names.contains(&"bbb"));
            assert!(result_names.contains(&"ccc"));
            assert!(result_names.contains(&"ddd"));
            assert!(!result_names.contains(&"aaa"));
            assert!(!result_names.contains(&"eee"));
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_in_on_non_indexed_field() {
            // In on name (NOT an indexed field) — tests fallback path
            let Some(store) = store().await else { return; };
            let workflow = Workflow::new()
                .with_id(&shortid())
                .with_step(|step| step.with_id("step1"));

            let names = vec!["alpha", "beta", "gamma", "delta", "epsilon"];
            for name in &names {
                let mut proc = create_proc(&shortid(), "none", &workflow);
                proc.name = name.to_string();
                store.procs().create(&proc).await.expect("create proc");
            }

            // In with three names
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::r#in("name", vec!["alpha", "gamma", "epsilon"])),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 3);
            let result_names: Vec<&str> = ret.rows.iter().map(|r| r.name.as_str()).collect();
            assert!(result_names.contains(&"alpha"));
            assert!(result_names.contains(&"gamma"));
            assert!(result_names.contains(&"epsilon"));

            // In with no matches
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::r#in("name", vec!["nonexistent", "missing"])),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 0);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_between_with_order_by_desc() {
            // Between on indexed field with descending order
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();

            let timestamps: Vec<i64> = vec![100, 200, 300, 400, 500];
            for &ts in &timestamps {
                let msg = Message {
                    id: shortid(),
                    name: format!("desc-{}", ts),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    nid: shortid(),
                    mid: shortid(),
                    state: MessageState::Created,
                    start_time: 0,
                    end_time: 0,
                    r#type: "step".to_string(),
                    uses: Some("package".to_string()),
                    inputs: json!({}).to_string(),
                    outputs: json!({}).to_string(),
                    create_time: 0,
                    timestamp: ts,
                    v: 0,
                    ..Default::default()
                                };
                store.messages().create(&msg).await.unwrap();
            }

            // Between descending order
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::between("timestamp", 150, 450)),
                )
                .order("timestamp", Sort::Desc)
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 3); // 200, 300, 400
            assert_eq!(ret.rows[0].timestamp, 400);
            assert_eq!(ret.rows[1].timestamp, 300);
            assert_eq!(ret.rows[2].timestamp, 200);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_in_with_pagination() {
            // In query with pagination — verify page_count, offset, uniqueness
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();

            for i in 0..20 {
                let status = match i % 4 {
                    0 => DeliveryStatus::Created,
                    1 => DeliveryStatus::Acked,
                    2 => DeliveryStatus::Completed,
                    _ => DeliveryStatus::Error,
                };
                let msg = Delivery {
                    id: shortid(),
                    msg_id: shortid(),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    chan_id: "test1".to_string(),
                    chan_pattern: "*:*:*:*".to_string(),
                    status,
                    retry_times: 0,
                    create_time: 0,
                    update_time: 0,
                    timestamp: 0,
                    v: 0,
                    ..Default::default()
                                };
                store.deliveries().create(&msg).await.unwrap();
            }

            // In with Created(0) and Acked(1) → 10 records
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::r#in(
                            "status",
                            vec![DeliveryStatus::Created as i32, DeliveryStatus::Acked as i32],
                        )),
                )
                .order("status", Sort::Asc)
                .offset(0)
                .limit(7);
            let page1 = store.deliveries().query(&q).await.unwrap();
            assert_eq!(page1.count, 10);
            assert_eq!(page1.rows.len(), 7);
            assert_eq!(page1.page_size, 7);
            assert_eq!(page1.page_num, 1);
            assert_eq!(page1.page_count, 2); // ceil(10/7) = 2

            // Verify within-page ordering
            for i in 1..page1.rows.len() {
                let prev: i64 = page1.rows[i - 1].status.into();
                let curr: i64 = page1.rows[i].status.into();
                assert!(prev <= curr, "asc In page 1: prev={prev} curr={curr}");
            }

            let mut seen = std::collections::HashSet::new();
            for row in &page1.rows {
                seen.insert(row.id.clone());
            }

            // Second page
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::r#in(
                            "status",
                            vec![DeliveryStatus::Created as i32, DeliveryStatus::Acked as i32],
                        )),
                )
                .order("status", Sort::Asc)
                .offset(7)
                .limit(7);
            let page2 = store.deliveries().query(&q).await.unwrap();
            assert_eq!(page2.count, 10);
            assert_eq!(page2.rows.len(), 3); // 3 remaining
            assert_eq!(page2.page_num, 2);
            for row in &page2.rows {
                assert!(seen.insert(row.id.clone()), "duplicate: {}", row.id);
            }
            assert_eq!(seen.len(), 10); // all unique
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_between_and_other_cond() {
            // Combine Between with other conditions in AND/OR
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();

            for &(rt, status) in &[
                (0, DeliveryStatus::Created),
                (1, DeliveryStatus::Created),
                (2, DeliveryStatus::Acked),
                (3, DeliveryStatus::Acked),
                (4, DeliveryStatus::Completed),
            ] {
                let msg = Delivery {
                    id: shortid(),
                    msg_id: shortid(),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    chan_id: "test1".to_string(),
                    chan_pattern: "*:*:*:*".to_string(),
                    status,
                    retry_times: rt,
                    create_time: 0,
                    update_time: 0,
                    timestamp: 0,
                    v: 0,
                    ..Default::default()
                                };
                store.deliveries().create(&msg).await.unwrap();
            }

            // Between retry_times AND status=Created
            // Range 1-3 = {rt 1,2,3}. AND status=Created → only rt=1 matches.
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::between("retry_times", 1, 3))
                        .expr(Expr::eq("status", DeliveryStatus::Created as i32)),
                )
                .order("retry_times", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.deliveries().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].retry_times, 1);

            // Between retry_times OR status=Completed
            // Range 1-3 = {rt 1,2,3}. OR status=Completed → {1,2,3,4} = 4
            let q = Query::new()
                .filter(
                    Filter::and().expr(Expr::eq("pid", pid.clone())).push(
                        Filter::or()
                            .expr(Expr::between("retry_times", 1, 3))
                            .expr(Expr::eq("status", DeliveryStatus::Completed as i32)),
                    ),
                )
                .order("retry_times", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.deliveries().query(&q).await.unwrap();
            assert_eq!(ret.count, 4);
            let rt_values: Vec<i32> = ret.rows.iter().map(|r| r.retry_times).collect();
            assert!(rt_values.contains(&1));
            assert!(rt_values.contains(&2));
            assert!(rt_values.contains(&3));
            assert!(rt_values.contains(&4));
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_between_and_in_combined() {
            // Combine Between and In in OR on non-indexed field (name)
            let Some(store) = store().await else { return; };
            let workflow = create_workflow();

            // Create procs with sorted names a1..a5
            let names = vec!["a1", "a2", "a3", "a4", "a5"];
            for name in &names {
                let mut proc = create_proc(&shortid(), "none", &workflow);
                proc.name = name.to_string();
                store.procs().create(&proc).await.expect("create proc");
            }

            // Between("a1","a2") OR In(["a4","a5"]) → {a1,a2,a4,a5}
            let q = Query::new()
                .filter(
                    Filter::or()
                        .expr(Expr::between("name", "a1", "a2"))
                        .expr(Expr::r#in("name", vec!["a4", "a5"])),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert!(ret.count >= 4);
            let result_names: Vec<&str> = ret.rows.iter().map(|r| r.name.as_str()).collect();
            assert!(result_names.contains(&"a1"));
            assert!(result_names.contains(&"a2"));
            assert!(result_names.contains(&"a4"));
            assert!(result_names.contains(&"a5"));
        }

        // ========== query parameter / operator validation tests ==========

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_limit_zero_rejected() {
            // limit=0 must be rejected before any scan happens
            let Some(store) = store().await else { return; };

            let q = Query::new().limit(0);
            let err = store.procs().query(&q).await.unwrap_err();
            assert!(
                err.to_string().contains("limit must be greater than 0"),
                "unexpected error: {}",
                err
            );
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_in_empty_rejected() {
            // In with an empty array or a non-array value is rejected on indexed fields
            let Some(store) = store().await else { return; };

            for value in [json!([]), json!("not-an-array")] {
                let expr = Expr {
                    key: "state".to_string(),
                    value,
                    op: ExprOp::In,
                };
                let q = Query::new().filter(Filter::and().expr(expr));
                let err = store.procs().query(&q).await.unwrap_err();
                assert!(
                    err.to_string()
                        .contains("In operator requires a non-empty array"),
                    "unexpected error: {}",
                    err
                );
            }
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_between_invalid_rejected() {
            // Between requires an array of exactly two values on indexed fields
            let Some(store) = store().await else { return; };

            for value in [json!([]), json!([1]), json!("not-an-array")] {
                let expr = Expr {
                    key: "state".to_string(),
                    value,
                    op: ExprOp::Between,
                };
                let q = Query::new().filter(Filter::and().expr(expr));
                let err = store.procs().query(&q).await.unwrap_err();
                assert!(
                    err.to_string()
                        .contains("Between operator requires an array of two values"),
                    "unexpected error: {}",
                    err
                );
            }
        }

        // ========== NE tests ==========

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_ne_on_indexed_integer_field() {
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();

            let statuses = vec![
                DeliveryStatus::Created,
                DeliveryStatus::Acked,
                DeliveryStatus::Completed,
                DeliveryStatus::Error,
            ];
            for &status in &statuses {
                for _ in 0..5 {
                    let msg = Delivery {
                        id: shortid(),
                        msg_id: shortid(),
                        pid: pid.clone(),
                        tid: tid.clone(),
                        chan_id: "test1".to_string(),
                        chan_pattern: "*:*:*:*".to_string(),
                        status,
                        retry_times: 0,
                        create_time: 0,
                        update_time: 0,
                        timestamp: 0,
                        v: 0,
                        ..Default::default()
                                        };
                    store.deliveries().create(&msg).await.unwrap();
                }
            }

            // NE(status, Created) → 15 results (Acked + Completed + Error)
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::ne("status", DeliveryStatus::Created as i32)),
                )
                .offset(0)
                .limit(100);
            let ret = store.deliveries().query(&q).await.unwrap();
            assert_eq!(ret.count, 15);
            for row in &ret.rows {
                assert_ne!(row.status, DeliveryStatus::Created);
            }

            // NE(status, 99) → all 20 results
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::ne("status", 99i32)),
                )
                .offset(0)
                .limit(100);
            let ret = store.deliveries().query(&q).await.unwrap();
            assert_eq!(ret.count, 20);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_ne_on_indexed_string_field() {
            let Some(store) = store().await else { return; };
            let workflow = Workflow::new()
                .with_id(&shortid())
                .with_step(|step| step.with_id("step1"));
            let prefix = shortid();

            let states = vec![
                format!("{}-ne-s1", prefix),
                format!("{}-ne-s2", prefix),
                format!("{}-ne-s3", prefix),
            ];
            for state in &states {
                for _ in 0..5 {
                    let mut proc = create_proc(&shortid(), "none", &workflow);
                    proc.state = state.clone();
                    store.procs().create(&proc).await.expect("create proc");
                }
            }

            // NE(state, s1) → 10 results (s2 + s3)
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::ne("state", format!("{}-ne-s1", prefix))),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 10);
            for row in &ret.rows {
                assert_ne!(row.state, format!("{}-ne-s1", prefix));
            }
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_ne_on_non_indexed_field() {
            let Some(store) = store().await else { return; };
            let workflow = Workflow::new()
                .with_id(&shortid())
                .with_step(|step| step.with_id("step1"));

            let names = vec!["aaa-ne", "bbb-ne", "ccc-ne", "ddd-ne"];
            for name in &names {
                let mut proc = create_proc(&shortid(), "none", &workflow);
                proc.name = name.to_string();
                store.procs().create(&proc).await.expect("create proc");
            }

            // NE(name, "aaa-ne") → 3 results
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::ne("name", "aaa-ne")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 3);
            for row in &ret.rows {
                assert_ne!(row.name, "aaa-ne");
            }
        }

        // ========== GT tests ==========

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_single_sided_exact_value_boundary() {
            // Stored values collide with the comparison bound — Gt/Ge/Lt/Le
            // must be exact at `value == bound` on the indexed scan path.
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();

            let timestamps: Vec<i64> = vec![100, 200, 300];
            for &ts in &timestamps {
                let msg = Message {
                    id: shortid(),
                    name: format!("boundary-{}", ts),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    nid: shortid(),
                    mid: shortid(),
                    state: MessageState::Created,
                    start_time: 0,
                    end_time: 0,
                    r#type: "step".to_string(),
                    uses: Some("package".to_string()),
                    inputs: json!({}).to_string(),
                    outputs: json!({}).to_string(),
                    create_time: 0,
                    timestamp: ts,
                    v: 0,
                    ..Default::default()
                                };
                store.messages().create(&msg).await.unwrap();
            }

            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::gt("timestamp", 100)),
                )
                .order("timestamp", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            let got: Vec<i64> = ret.rows.iter().map(|m| m.timestamp).collect();
            assert_eq!(got, vec![200, 300]);
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::ge("timestamp", 200)),
                )
                .order("timestamp", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            let got: Vec<i64> = ret.rows.iter().map(|m| m.timestamp).collect();
            assert_eq!(got, vec![200, 300]);
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::lt("timestamp", 200)),
                )
                .order("timestamp", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            let got: Vec<i64> = ret.rows.iter().map(|m| m.timestamp).collect();
            assert_eq!(got, vec![100]);
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::le("timestamp", 200)),
                )
                .order("timestamp", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            let got: Vec<i64> = ret.rows.iter().map(|m| m.timestamp).collect();
            assert_eq!(got, vec![100, 200]);
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::lt("timestamp", 100)),
                )
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 0);
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::ge("timestamp", 300)),
                )
                .order("timestamp", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            let got: Vec<i64> = ret.rows.iter().map(|m| m.timestamp).collect();
            assert_eq!(got, vec![300]);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_gt_on_indexed_integer_field() {
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();

            let timestamps: Vec<i64> = vec![100, 200, 300, 400, 500];
            for &ts in &timestamps {
                let msg = Message {
                    id: shortid(),
                    name: format!("gt-{}", ts),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    nid: shortid(),
                    mid: shortid(),
                    state: MessageState::Created,
                    start_time: 0,
                    end_time: 0,
                    r#type: "step".to_string(),
                    uses: Some("package".to_string()),
                    inputs: json!({}).to_string(),
                    outputs: json!({}).to_string(),
                    create_time: 0,
                    timestamp: ts,
                    v: 0,
                    ..Default::default()
                                };
                store.messages().create(&msg).await.unwrap();
            }

            // GT(timestamp, 250) → 300, 400, 500
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::gt("timestamp", 250)),
                )
                .order("timestamp", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 3);
            assert_eq!(ret.rows[0].timestamp, 300);
            assert_eq!(ret.rows[1].timestamp, 400);
            assert_eq!(ret.rows[2].timestamp, 500);

            // GT(timestamp, 600) → empty
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::gt("timestamp", 600)),
                )
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 0);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_gt_on_non_indexed_field() {
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();

            let retry_times_vals: Vec<i32> = vec![0, 1, 2, 3, 4];
            for &rt in &retry_times_vals {
                for _ in 0..3 {
                    let msg = Delivery {
                        id: shortid(),
                        msg_id: shortid(),
                        pid: pid.clone(),
                        tid: tid.clone(),
                        chan_id: "test1".to_string(),
                        chan_pattern: "*:*:*:*".to_string(),
                        status: DeliveryStatus::Created,
                        retry_times: rt,
                        create_time: 0,
                        update_time: 0,
                        timestamp: 0,
                        v: 0,
                        ..Default::default()
                                        };
                    store.deliveries().create(&msg).await.unwrap();
                }
            }

            // GT(retry_times, 2) → retry_times 3,4 (6 results)
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::gt("retry_times", 2)),
                )
                .order("retry_times", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.deliveries().query(&q).await.unwrap();
            assert_eq!(ret.count, 6);
            for row in &ret.rows {
                assert!(row.retry_times > 2);
            }

            // GT(retry_times, 10) → empty
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::gt("retry_times", 10)),
                )
                .offset(0)
                .limit(100);
            let ret = store.deliveries().query(&q).await.unwrap();
            assert_eq!(ret.count, 0);
        }

        // ========== GE tests ==========

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_ge_on_indexed_integer_field() {
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();

            let timestamps: Vec<i64> = vec![100, 200, 300, 400, 500];
            for &ts in &timestamps {
                let msg = Message {
                    id: shortid(),
                    name: format!("ge-{}", ts),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    nid: shortid(),
                    mid: shortid(),
                    state: MessageState::Created,
                    start_time: 0,
                    end_time: 0,
                    r#type: "step".to_string(),
                    uses: Some("package".to_string()),
                    inputs: json!({}).to_string(),
                    outputs: json!({}).to_string(),
                    create_time: 0,
                    timestamp: ts,
                    v: 0,
                    ..Default::default()
                                };
                store.messages().create(&msg).await.unwrap();
            }

            // GE(timestamp, 300) → 300, 400, 500
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::ge("timestamp", 300)),
                )
                .order("timestamp", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 3);
            assert_eq!(ret.rows[0].timestamp, 300);
            assert_eq!(ret.rows[1].timestamp, 400);
            assert_eq!(ret.rows[2].timestamp, 500);

            // GE(timestamp, 600) → empty
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::ge("timestamp", 600)),
                )
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 0);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_ge_on_non_indexed_field() {
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();

            let retry_times_vals: Vec<i32> = vec![0, 1, 2, 3, 4];
            for &rt in &retry_times_vals {
                for _ in 0..3 {
                    let msg = Delivery {
                        id: shortid(),
                        msg_id: shortid(),
                        pid: pid.clone(),
                        tid: tid.clone(),
                        chan_id: "test1".to_string(),
                        chan_pattern: "*:*:*:*".to_string(),
                        status: DeliveryStatus::Created,
                        retry_times: rt,
                        create_time: 0,
                        update_time: 0,
                        timestamp: 0,
                        v: 0,
                        ..Default::default()
                                        };
                    store.deliveries().create(&msg).await.unwrap();
                }
            }

            // GE(retry_times, 2) → retry_times 2,3,4 (9 results)
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::ge("retry_times", 2)),
                )
                .order("retry_times", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.deliveries().query(&q).await.unwrap();
            assert_eq!(ret.count, 9);
            for row in &ret.rows {
                assert!(row.retry_times >= 2);
            }

            // GE(retry_times, 10) → empty
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::ge("retry_times", 10)),
                )
                .offset(0)
                .limit(100);
            let ret = store.deliveries().query(&q).await.unwrap();
            assert_eq!(ret.count, 0);
        }

        // ========== LT tests ==========

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_lt_on_indexed_integer_field() {
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();

            let timestamps: Vec<i64> = vec![100, 200, 300, 400, 500];
            for &ts in &timestamps {
                let msg = Message {
                    id: shortid(),
                    name: format!("lt-{}", ts),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    nid: shortid(),
                    mid: shortid(),
                    state: MessageState::Created,
                    start_time: 0,
                    end_time: 0,
                    r#type: "step".to_string(),
                    uses: Some("package".to_string()),
                    inputs: json!({}).to_string(),
                    outputs: json!({}).to_string(),
                    create_time: 0,
                    timestamp: ts,
                    v: 0,
                    ..Default::default()
                                };
                store.messages().create(&msg).await.unwrap();
            }

            // LT(timestamp, 350) → 100, 200, 300
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::lt("timestamp", 350)),
                )
                .order("timestamp", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 3);
            assert_eq!(ret.rows[0].timestamp, 100);
            assert_eq!(ret.rows[1].timestamp, 200);
            assert_eq!(ret.rows[2].timestamp, 300);

            // LT(timestamp, 50) → empty
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::lt("timestamp", 50)),
                )
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 0);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_lt_on_non_indexed_field() {
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();

            let retry_times_vals: Vec<i32> = vec![0, 1, 2, 3, 4];
            for &rt in &retry_times_vals {
                for _ in 0..3 {
                    let msg = Delivery {
                        id: shortid(),
                        msg_id: shortid(),
                        pid: pid.clone(),
                        tid: tid.clone(),
                        chan_id: "test1".to_string(),
                        chan_pattern: "*:*:*:*".to_string(),
                        status: DeliveryStatus::Created,
                        retry_times: rt,
                        create_time: 0,
                        update_time: 0,
                        timestamp: 0,
                        v: 0,
                        ..Default::default()
                                        };
                    store.deliveries().create(&msg).await.unwrap();
                }
            }

            // LT(retry_times, 2) → retry_times 0,1 (6 results)
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::lt("retry_times", 2)),
                )
                .order("retry_times", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.deliveries().query(&q).await.unwrap();
            assert_eq!(ret.count, 6);
            for row in &ret.rows {
                assert!(row.retry_times < 2);
            }

            // LT(retry_times, 0) → empty
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::lt("retry_times", 0)),
                )
                .offset(0)
                .limit(100);
            let ret = store.deliveries().query(&q).await.unwrap();
            assert_eq!(ret.count, 0);
        }

        // ========== LE tests ==========

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_le_on_indexed_integer_field() {
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();

            let timestamps: Vec<i64> = vec![100, 200, 300, 400, 500];
            for &ts in &timestamps {
                let msg = Message {
                    id: shortid(),
                    name: format!("le-{}", ts),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    nid: shortid(),
                    mid: shortid(),
                    state: MessageState::Created,
                    start_time: 0,
                    end_time: 0,
                    r#type: "step".to_string(),
                    uses: Some("package".to_string()),
                    inputs: json!({}).to_string(),
                    outputs: json!({}).to_string(),
                    create_time: 0,
                    timestamp: ts,
                    v: 0,
                    ..Default::default()
                                };
                store.messages().create(&msg).await.unwrap();
            }

            // LE(timestamp, 250) → 100, 200
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::le("timestamp", 250)),
                )
                .order("timestamp", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 2);
            assert_eq!(ret.rows[0].timestamp, 100);
            assert_eq!(ret.rows[1].timestamp, 200);

            // LE(timestamp, 50) → empty
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::le("timestamp", 50)),
                )
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 0);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_le_on_non_indexed_field() {
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();

            let retry_times_vals: Vec<i32> = vec![0, 1, 2, 3, 4];
            for &rt in &retry_times_vals {
                for _ in 0..3 {
                    let msg = Delivery {
                        id: shortid(),
                        msg_id: shortid(),
                        pid: pid.clone(),
                        tid: tid.clone(),
                        chan_id: "test1".to_string(),
                        chan_pattern: "*:*:*:*".to_string(),
                        status: DeliveryStatus::Created,
                        retry_times: rt,
                        create_time: 0,
                        update_time: 0,
                        timestamp: 0,
                        v: 0,
                        ..Default::default()
                                        };
                    store.deliveries().create(&msg).await.unwrap();
                }
            }

            // LE(retry_times, 2) → retry_times 0,1,2 (9 results)
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::le("retry_times", 2)),
                )
                .order("retry_times", Sort::Asc)
                .offset(0)
                .limit(100);
            let ret = store.deliveries().query(&q).await.unwrap();
            assert_eq!(ret.count, 9);
            for row in &ret.rows {
                assert!(row.retry_times <= 2);
            }

            // LE(retry_times, -1) → empty
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::le("retry_times", -1)),
                )
                .offset(0)
                .limit(100);
            let ret = store.deliveries().query(&q).await.unwrap();
            assert_eq!(ret.count, 0);
        }

        // ========== Match tests ==========

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_match_on_indexed_string_field() {
            // Match is substring (contains) semantics and is never served by
            // the index prefix scan — it runs the full-data fallback path even
            // when the field is indexed.
            let Some(store) = store().await else { return; };
            let workflow = Workflow::new()
                .with_id(&shortid())
                .with_step(|step| step.with_id("step1"));
            let prefix = shortid();

            let states = vec![
                format!("{}-m-a1", prefix),
                format!("{}-m-a2", prefix),
                format!("{}-m-b1", prefix),
            ];
            for state in &states {
                for _ in 0..3 {
                    let mut proc = create_proc(&shortid(), "none", &workflow);
                    proc.state = state.clone();
                    store.procs().create(&proc).await.expect("create proc");
                }
            }

            // Match(state, exact "{p}-m-a1") → 3 entries
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::matches("state", &format!("{}-m-a1", prefix))),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 3);
            for row in &ret.rows {
                assert_eq!(row.state, format!("{}-m-a1", prefix));
            }
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_match_on_non_indexed_field() {
            // Match on name (non-indexed field) uses contains
            let Some(store) = store().await else { return; };
            let workflow = Workflow::new()
                .with_id(&shortid())
                .with_step(|step| step.with_id("step1"));

            let names = vec!["hello-world", "hello-mars", "goodbye-pluto"];
            for name in &names {
                let mut proc = create_proc(&shortid(), "none", &workflow);
                proc.name = name.to_string();
                store.procs().create(&proc).await.expect("create proc");
            }

            // Match(name, "hello") → hello-world, hello-mars
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::matches("name", "hello")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 2);
            let names_found: Vec<&str> = ret.rows.iter().map(|r| r.name.as_str()).collect();
            assert!(names_found.contains(&"hello-world"));
            assert!(names_found.contains(&"hello-mars"));

            // Match(name, "pluto") → goodbye-pluto
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::matches("name", "pluto")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].name, "goodbye-pluto");
        }

        // ========== GT + order by desc ==========

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_gt_with_order_by_desc() {
            let Some(store) = store().await else { return; };
            let pid = longid();
            let tid = shortid();

            let timestamps: Vec<i64> = vec![100, 200, 300, 400, 500];
            for &ts in &timestamps {
                let msg = Message {
                    id: shortid(),
                    name: format!("gtdesc-{}", ts),
                    pid: pid.clone(),
                    tid: tid.clone(),
                    nid: shortid(),
                    mid: shortid(),
                    state: MessageState::Created,
                    start_time: 0,
                    end_time: 0,
                    r#type: "step".to_string(),
                    uses: Some("package".to_string()),
                    inputs: json!({}).to_string(),
                    outputs: json!({}).to_string(),
                    create_time: 0,
                    timestamp: ts,
                    v: 0,
                    ..Default::default()
                                };
                store.messages().create(&msg).await.unwrap();
            }

            // GT(timestamp, 250) with desc order → 500, 400, 300
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("pid", pid.clone()))
                        .expr(Expr::gt("timestamp", 250)),
                )
                .order("timestamp", Sort::Desc)
                .offset(0)
                .limit(100);
            let ret = store.messages().query(&q).await.unwrap();
            assert_eq!(ret.count, 3);
            assert_eq!(ret.rows[0].timestamp, 500);
            assert_eq!(ret.rows[1].timestamp, 400);
            assert_eq!(ret.rows[2].timestamp, 300);
        }

        // ========== Special character tests (_, %, |) ==========
        // These characters have special meaning in SQL LIKE patterns
        // (_ matches any single char, % matches any sequence).
        // The postgres store's escape_like must handle them correctly.

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_special_chars_on_indexed_field() {
            // Test that special characters (%, |, \, _) are correctly handled as
            // literals in indexed field queries via the universal encode_key_str
            // mechanism. All four characters are tested on the indexed "state" field.
            let Some(store) = store().await else { return; };
            let workflow = Workflow::new()
                .with_id(&shortid())
                .with_step(|step| step.with_id("step1"));

            // Create procs with special characters in state (indexed field)
            let states = vec![
                "state_a_plain",
                "state_b_pipe|val",
                "state_c_pct%val",
                "state_d_bsl\\val",
                "state_e_und_val",
                "state_f_multi_%\\|",
            ];
            for state in &states {
                let mut proc = create_proc(&shortid(), "none", &workflow);
                proc.state = state.to_string();
                store.procs().create(&proc).await.expect("create proc");
            }

            // EQ on value containing |
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::eq("state", "state_b_pipe|val")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].state, "state_b_pipe|val");

            // EQ on value containing %
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::eq("state", "state_c_pct%val")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].state, "state_c_pct%val");

            // EQ on value containing \
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::eq("state", "state_d_bsl\\val")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].state, "state_d_bsl\\val");

            // EQ on value containing _
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::eq("state", "state_e_und_val")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].state, "state_e_und_val");

            // EQ on value containing multiple special chars (%, \, |)
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::eq("state", "state_f_multi_%\\|")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].state, "state_f_multi_%\\|");

            // NE on value containing | — should exclude only that one
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::ne("state", "state_b_pipe|val")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 5); // all 6 except state_b_pipe|val
            for row in &ret.rows {
                assert_ne!(row.state, "state_b_pipe|val");
            }

            // NE on value containing % — should exclude only that one
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::ne("state", "state_c_pct%val")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 5); // all 6 except state_c_pct%val
            for row in &ret.rows {
                assert_ne!(row.state, "state_c_pct%val");
            }

            // NE on value containing \ — should exclude only that one
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::ne("state", "state_d_bsl\\val")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 5); // all 6 except state_d_bsl\val
            for row in &ret.rows {
                assert_ne!(row.state, "state_d_bsl\\val");
            }

            // NE on a plain value — ensures filter still works
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::ne("state", "state_a_plain")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 5); // all 6 except state_a_plain
            for row in &ret.rows {
                assert_ne!(row.state, "state_a_plain");
            }
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_special_chars_on_non_indexed_field() {
            let Some(store) = store().await else { return; };
            let workflow = Workflow::new()
                .with_id(&shortid())
                .with_step(|step| step.with_id("step1"));

            // Create procs with special characters in name (non-indexed field)
            let names = vec![
                "name_a",
                "name_b",
                "name_c|pipe",
                "name_d%pct",
                "name_e_und",
                "name_f\\bsl",
            ];
            for name in &names {
                let mut proc = create_proc(&shortid(), "none", &workflow);
                proc.name = name.to_string();
                store.procs().create(&proc).await.expect("create proc");
            }

            // EQ on value containing |
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::eq("name", "name_c|pipe")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].name, "name_c|pipe");

            // EQ on value containing %
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::eq("name", "name_d%pct")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].name, "name_d%pct");

            // EQ on value containing _
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::eq("name", "name_e_und")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].name, "name_e_und");

            // NE on value containing %
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::ne("name", "name_d%pct")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 5);
            for row in &ret.rows {
                assert_ne!(row.name, "name_d%pct");
            }

            // NE on value containing _
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::ne("name", "name_e_und")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 5);
            for row in &ret.rows {
                assert_ne!(row.name, "name_e_und");
            }

            // NE on value containing |
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::ne("name", "name_c|pipe")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 5);
            for row in &ret.rows {
                assert_ne!(row.name, "name_c|pipe");
            }
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn store_query_match_with_special_chars() {
            let Some(store) = store().await else { return; };
            let workflow = Workflow::new()
                .with_id(&shortid())
                .with_step(|step| step.with_id("step1"));

            // Create procs with special character names (non-indexed)
            let names = vec!["hello_world", "50%off", "a|b|c", "normal_name%extra"];
            for name in &names {
                let mut proc = create_proc(&shortid(), "none", &workflow);
                proc.name = name.to_string();
                store.procs().create(&proc).await.expect("create proc");
            }

            // Match on non-indexed field containing _ (literal match, not wildcard)
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::matches("name", "hello_world")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].name, "hello_world");

            // Match on non-indexed field containing %
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::matches("name", "50%off")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].name, "50%off");

            // Match on non-indexed field containing |
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::matches("name", "a|b|c")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].name, "a|b|c");

            // Match substring with special chars: "world" inside "hello_world"
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::matches("name", "world")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].name, "hello_world");

            // Match substring: "%off" inside "50%off"
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::matches("name", "%off")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].name, "50%off");

            // Match substring with _ (match the literal underscore, not a single-char wildcard)
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::matches("name", "o_wo")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].name, "hello_world");

            // Create procs with special chars in state (indexed) for Match on indexed.
            // %, |, \, and _ are now all safe via encode_key_str.
            let states = vec![
                "match_alpha_x",
                "match_beta|pct",
                "match_gamma%bsl",
                "match_delta\\und",
            ];
            for state in &states {
                let mut proc = create_proc(&shortid(), "none", &workflow);
                proc.state = state.to_string();
                store.procs().create(&proc).await.expect("create proc");
            }

            // Match on indexed field containing | (exact value match)
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::matches("state", "match_beta|pct")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].state, "match_beta|pct");

            // Match on indexed field containing % (exact value match)
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::matches("state", "match_gamma%bsl")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].state, "match_gamma%bsl");

            // Match on indexed field containing \ (exact value match)
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::matches("state", "match_delta\\und")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].state, "match_delta\\und");

            // Match on indexed field containing _ (exact value match)
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::matches("state", "match_alpha_x")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].state, "match_alpha_x");

            // Match substring on indexed field: "alpha" inside "match_alpha_x"
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::matches("state", "alpha")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].state, "match_alpha_x");

            // Match substring: "|" inside "match_beta|pct"
            let q = Query::new()
                .filter(
                    Filter::and()
                        .expr(Expr::eq("mid", workflow.id.clone()))
                        .expr(Expr::matches("state", "|")),
                )
                .offset(0)
                .limit(100);
            let ret = store.procs().query(&q).await.unwrap();
            assert_eq!(ret.count, 1);
            assert_eq!(ret.rows[0].state, "match_beta|pct");
        }
    };
}

/// Guarded-batch contract for one backend: the guard read and the ops it
/// decided on are ONE atomic unit on the wire, so a stale guard applies
/// nothing, and two writers racing the same guard cannot both win it.
///
/// `$two_handles` must yield two `Arc<dyn KvStore>` over one database — two
/// connections where the backend has them, or the same handle for an embedded
/// store (its transactions still race each other independently). The engine's
/// exclusive database lease is built on exactly this primitive, so a backend
/// whose `batch` accepts guards has to pass this.
///
#[allow(unused_macros)] // shared by several integration-test crates; each uses a subset
macro_rules! gen_guarded_batch_tests {
    ($two_handles:expr) => {
        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn guarded_batch_is_atomic() {
            use acts::{KvStore, StoreBatchOp, StoreGuard};

            let (first, second): (std::sync::Arc<dyn KvStore>, std::sync::Arc<dyn KvStore>) =
                $two_handles;

            let id = shortid();
            let key = format!("guard-{id}-row");
            let other = format!("guard-{id}-side");
            let fresh = format!("guard-{id}-fresh");
            first.put(&key, b"v1".to_vec()).await.unwrap();

            // The guard holds: the ops apply, together.
            let applied = first
                .batch(
                    &[
                        StoreBatchOp::Put {
                            key: key.clone(),
                            value: b"v2".to_vec(),
                        },
                        StoreBatchOp::Put {
                            key: other.clone(),
                            value: b"index".to_vec(),
                        },
                    ],
                    &[StoreGuard::holds(&key, b"v1".to_vec())],
                )
                .await
                .unwrap();
            assert!(applied);
            assert_eq!(first.one(&key).await.unwrap(), Some(b"v2".to_vec()));
            assert_eq!(first.one(&other).await.unwrap(), Some(b"index".to_vec()));

            // The guard is stale (the row moved since it was read): nothing
            // applies — not even the ops whose keys nobody touched.
            let conflict = first
                .batch(
                    &[
                        StoreBatchOp::Put {
                            key: key.clone(),
                            value: b"stale".to_vec(),
                        },
                        StoreBatchOp::Put {
                            key: other.clone(),
                            value: b"stale-index".to_vec(),
                        },
                    ],
                    &[StoreGuard::holds(&key, b"v1".to_vec())],
                )
                .await
                .unwrap();
            assert!(!conflict);
            assert_eq!(first.one(&key).await.unwrap(), Some(b"v2".to_vec()));
            assert_eq!(first.one(&other).await.unwrap(), Some(b"index".to_vec()));

            // Absence is a guard of its own: one creator wins, the next is
            // refused.
            let created = first
                .batch(
                    &[StoreBatchOp::Put {
                        key: fresh.clone(),
                        value: b"first".to_vec(),
                    }],
                    &[StoreGuard::absent(&fresh)],
                )
                .await
                .unwrap();
            assert!(created);
            let taken = first
                .batch(
                    &[StoreBatchOp::Put {
                        key: fresh.clone(),
                        value: b"second".to_vec(),
                    }],
                    &[StoreGuard::absent(&fresh)],
                )
                .await
                .unwrap();
            assert!(!taken);
            assert_eq!(first.one(&fresh).await.unwrap(), Some(b"first".to_vec()));

            // A delete guarded by the row it removes.
            let removed = first
                .batch(
                    &[StoreBatchOp::Delete { key: key.clone() }],
                    &[StoreGuard::holds(&key, b"v2".to_vec())],
                )
                .await
                .unwrap();
            assert!(removed);
            assert_eq!(first.one(&key).await.unwrap(), None);

            // Two writers race the same absent guard from separate handles:
            // the compare-and-swap admits exactly one of them, whichever
            // connection the backend puts them on.
            let race = format!("guard-{id}-race");
            let (left_key, right_key) = (race.clone(), race.clone());
            let left_handle = first.clone();
            let left = tokio::spawn(async move {
                left_handle
                    .batch(
                        &[StoreBatchOp::Put {
                            key: left_key.clone(),
                            value: b"a".to_vec(),
                        }],
                        &[StoreGuard::absent(&left_key)],
                    )
                    .await
                    .unwrap()
            });
            let right_handle = second.clone();
            let right = tokio::spawn(async move {
                right_handle
                    .batch(
                        &[StoreBatchOp::Put {
                            key: right_key.clone(),
                            value: b"b".to_vec(),
                        }],
                        &[StoreGuard::absent(&right_key)],
                    )
                    .await
                    .unwrap()
            });
            let (left, right) = (left.await.unwrap(), right.await.unwrap());
            assert_eq!(
                [left, right].iter().filter(|applied| **applied).count(),
                1,
                "exactly one contender may win an absent guard: {left:?}/{right:?}"
            );
            assert!(
                matches!(
                    first.one(&race).await.unwrap().as_deref(),
                    Some(b"a") | Some(b"b")
                ),
                "the winner's value is stored"
            );
        }
    };
}

/// Raw [`KvStore`](acts::KvStore) behavior shared by every external backend.
///
/// The `gen_store_tests!` suites drive the store through the collection layer,
/// which only reaches a subset of the trait surface. These tests exercise the
/// trait directly so each backend's own key encoding, batching, scanning and
/// error mapping is covered: `$init` must produce a fresh
/// `Arc<dyn acts::KvStore>` per call.
#[allow(unused_macros)]
macro_rules! gen_kv_tests {
    ($init:expr) => {
        fn kv_uid() -> String {
            nanoid::nanoid!(12)
        }

        /// Scan through the trait with the given operation and return the
        /// matching `(key, value)` rows in backend order.
        async fn kv_scan(
            store: &dyn acts::KvStore,
            key: &str,
            prefix: &str,
            op: acts::ScanOperation,
            is_rev: bool,
        ) -> Vec<(String, Vec<u8>)> {
            store
                .scan_prefix(key, acts::ScanOptions::new(op, prefix.to_string(), is_rev))
                .await
                .unwrap()
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn kv_single_key_roundtrip_and_many() {
            use acts::KvStore;
            let store = ($init).await;

            let base = format!("kv-{}-", kv_uid());
            let a = format!("{base}a");
            let b = format!("{base}b");
            let missing = format!("{base}missing");

            assert_eq!(store.one(&a).await.unwrap(), None);
            store.put(&a, b"a1".to_vec()).await.unwrap();
            store.put(&b, b"b1".to_vec()).await.unwrap();
            // a second put overwrites instead of failing on the primary key
            store.put(&a, b"a2".to_vec()).await.unwrap();
            assert_eq!(store.one(&a).await.unwrap(), Some(b"a2".to_vec()));

            // `many` preserves the caller's order and reports misses as None.
            assert!(store.many(&[]).await.unwrap().is_empty());
            let values = store
                .many(&[a.clone(), missing.clone(), b.clone()])
                .await
                .unwrap();
            assert_eq!(
                values,
                vec![Some(b"a2".to_vec()), None, Some(b"b1".to_vec())]
            );

            store.delete(&a).await.unwrap();
            // deleting an absent key is a no-op, not an error
            store.delete(&a).await.unwrap();
            assert_eq!(store.one(&a).await.unwrap(), None);
            store.delete(&b).await.unwrap();
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn kv_many_reads_past_the_chunk_limit() {
            use acts::{KvStore, StoreBatchOp};
            let store = ($init).await;

            let base = format!("kv-chunk-{}-", kv_uid());
            let keys: Vec<String> = (0..600).map(|i| format!("{base}{i:04}")).collect();
            let ops: Vec<StoreBatchOp> = keys
                .iter()
                .enumerate()
                .map(|(i, key)| StoreBatchOp::Put {
                    key: key.clone(),
                    value: format!("v{i}").into_bytes(),
                })
                .collect();
            assert!(store.batch(&ops, &[]).await.unwrap());

            // More than one chunk (500) on the backends that chunk the IN list,
            // requested in reverse so the result cannot come back sorted by
            // the query by accident.
            let lookup: Vec<String> = keys.iter().rev().cloned().collect();
            let values = store.many(&lookup).await.unwrap();
            assert_eq!(values.len(), keys.len());
            for (row, value) in values.iter().enumerate() {
                let original = keys.len() - 1 - row;
                assert_eq!(value, &Some(format!("v{original}").into_bytes()));
            }
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn kv_guardless_batch_applies_every_op() {
            use acts::{KvStore, StoreBatchOp};
            let store = ($init).await;

            let base = format!("kv-batch-{}-", kv_uid());
            let (a, b, c, d) = (
                format!("{base}a"),
                format!("{base}b"),
                format!("{base}c"),
                format!("{base}d"),
            );

            // An empty batch is a successful no-op.
            assert!(store.batch(&[], &[]).await.unwrap());

            // Guardless single-op batches take the put/delete fast path.
            assert!(
                store
                    .batch(
                        &[StoreBatchOp::Put {
                            key: a.clone(),
                            value: b"a1".to_vec(),
                        }],
                        &[]
                    )
                    .await
                    .unwrap()
            );
            assert!(
                store
                    .batch(
                        &[StoreBatchOp::Put {
                            key: b.clone(),
                            value: b"b1".to_vec(),
                        }],
                        &[]
                    )
                    .await
                    .unwrap()
            );
            assert!(
                store
                    .batch(
                        &[StoreBatchOp::Put {
                            key: c.clone(),
                            value: b"c1".to_vec(),
                        }],
                        &[]
                    )
                    .await
                    .unwrap()
            );

            // A multi-op batch: overwrite, delete and create in one unit.
            assert!(
                store
                    .batch(
                        &[
                            StoreBatchOp::Put {
                                key: a.clone(),
                                value: b"a2".to_vec(),
                            },
                            StoreBatchOp::Delete { key: b.clone() },
                            StoreBatchOp::Put {
                                key: d.clone(),
                                value: b"d1".to_vec(),
                            },
                        ],
                        &[]
                    )
                    .await
                    .unwrap()
            );
            assert_eq!(store.one(&a).await.unwrap(), Some(b"a2".to_vec()));
            assert_eq!(store.one(&b).await.unwrap(), None);
            assert_eq!(store.one(&c).await.unwrap(), Some(b"c1".to_vec()));
            assert_eq!(store.one(&d).await.unwrap(), Some(b"d1".to_vec()));

            // Guardless single-op delete fast path.
            assert!(
                store
                    .batch(&[StoreBatchOp::Delete { key: c.clone() }], &[])
                    .await
                    .unwrap()
            );
            assert_eq!(store.one(&c).await.unwrap(), None);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn kv_batch_checks_every_guard_before_writing() {
            use acts::{KvStore, StoreBatchOp, StoreGuard};
            let store = ($init).await;

            let base = format!("kv-guards-{}-", kv_uid());
            let (k1, k2) = (format!("{base}k1"), format!("{base}k2"));
            let target = format!("{base}target");
            let refused_target = format!("{base}refused");
            store.put(&k1, b"v1".to_vec()).await.unwrap();
            store.put(&k2, b"v2".to_vec()).await.unwrap();
            store.put(&target, b"before".to_vec()).await.unwrap();

            // Every guard holds: the whole batch applies.
            assert!(
                store
                    .batch(
                        &[
                            StoreBatchOp::Put {
                                key: target.clone(),
                                value: b"after".to_vec(),
                            },
                            StoreBatchOp::Put {
                                key: format!("{base}side"),
                                value: b"side".to_vec(),
                            },
                        ],
                        &[
                            StoreGuard::holds(&k1, b"v1".to_vec()),
                            StoreGuard::holds(&k2, b"v2".to_vec()),
                        ]
                    )
                    .await
                    .unwrap()
            );
            assert_eq!(store.one(&target).await.unwrap(), Some(b"after".to_vec()));

            // The second guard is stale: no op applies, including the delete
            // of a row whose own guard was satisfied.
            assert!(
                !store
                    .batch(
                        &[
                            StoreBatchOp::Delete {
                                key: target.clone()
                            },
                            StoreBatchOp::Put {
                                key: refused_target.clone(),
                                value: b"nope".to_vec(),
                            },
                        ],
                        &[
                            StoreGuard::holds(&k1, b"v1".to_vec()),
                            StoreGuard::holds(&k2, b"stale".to_vec()),
                        ]
                    )
                    .await
                    .unwrap()
            );
            assert_eq!(store.one(&target).await.unwrap(), Some(b"after".to_vec()));
            assert_eq!(store.one(&refused_target).await.unwrap(), None);

            // An absent guard refuses a key that exists, and an expected value
            // refuses a key that is missing.
            assert!(
                !store
                    .batch(
                        &[StoreBatchOp::Put {
                            key: k1.clone(),
                            value: b"overwritten".to_vec(),
                        }],
                        &[StoreGuard::absent(&k1)]
                    )
                    .await
                    .unwrap()
            );
            assert_eq!(store.one(&k1).await.unwrap(), Some(b"v1".to_vec()));
            assert!(
                !store
                    .batch(
                        &[StoreBatchOp::Put {
                            key: format!("{base}ghost"),
                            value: b"ghost".to_vec(),
                        }],
                        &[StoreGuard::holds(
                            &format!("{base}ghost"),
                            b"ghost".to_vec(),
                        )]
                    )
                    .await
                    .unwrap()
            );
            assert_eq!(store.one(&format!("{base}ghost")).await.unwrap(), None);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn kv_scan_covers_every_operation() {
            use acts::{KvStore, ScanOperation};
            let store = ($init).await;

            let id = kv_uid();
            let prefix = format!("kv-scan-{id}-tasks-state-");
            for (i, name) in ["a", "b", "c", "d"].iter().enumerate() {
                store
                    .put(&format!("{prefix}{name}"), vec![i as u8])
                    .await
                    .unwrap();
            }
            // A row outside the scan prefix must never leak in.
            store
                .put(&format!("kv-scan-{id}-other-a"), vec![9])
                .await
                .unwrap();

            let keys = |rows: Vec<(String, Vec<u8>)>| {
                rows.into_iter().map(|(key, _)| key).collect::<Vec<_>>()
            };
            let full = |name: &str| format!("{prefix}{name}");

            // Eq matches the full value-key prefix, not the whole key.
            let rows = kv_scan(&*store, &full("a"), &prefix, ScanOperation::Eq, false).await;
            assert_eq!(keys(rows), [full("a")]);

            let rows = kv_scan(&*store, &full("a"), &prefix, ScanOperation::Ne, false).await;
            assert_eq!(keys(rows), [full("b"), full("c"), full("d")]);

            let rows = kv_scan(&*store, &full("a"), &prefix, ScanOperation::Ne, true).await;
            assert_eq!(keys(rows), [full("d"), full("c"), full("b")]);

            let rows = kv_scan(
                &*store,
                &prefix,
                &prefix,
                ScanOperation::In {
                    values: vec![full("a"), full("c")],
                },
                false,
            )
            .await;
            assert_eq!(keys(rows), [full("a"), full("c")]);

            // Both bounds (half-open), lower only, upper only, and no bounds.
            let rows = kv_scan(
                &*store,
                &prefix,
                &prefix,
                ScanOperation::Range {
                    lower: Some(full("b")),
                    upper: Some(full("d")),
                },
                false,
            )
            .await;
            assert_eq!(keys(rows), [full("b"), full("c")]);

            let rows = kv_scan(
                &*store,
                &prefix,
                &prefix,
                ScanOperation::Range {
                    lower: Some(full("c")),
                    upper: None,
                },
                false,
            )
            .await;
            assert_eq!(keys(rows), [full("c"), full("d")]);

            let rows = kv_scan(
                &*store,
                &prefix,
                &prefix,
                ScanOperation::Range {
                    lower: None,
                    upper: Some(full("b")),
                },
                false,
            )
            .await;
            assert_eq!(keys(rows), [full("a")]);

            let rows = kv_scan(
                &*store,
                &prefix,
                &prefix,
                ScanOperation::Range {
                    lower: None,
                    upper: None,
                },
                false,
            )
            .await;
            assert_eq!(keys(rows), [full("a"), full("b"), full("c"), full("d")]);

            // An Eq key outside the scan prefix matches nothing (backends that
            // narrow by key prefix must fall back to the prefix scan).
            let rows = kv_scan(
                &*store,
                "not-under-the-prefix",
                &prefix,
                ScanOperation::Eq,
                true,
            )
            .await;
            assert!(rows.is_empty());

            // An unknown prefix scans nothing.
            let rows = kv_scan(
                &*store,
                "kv-scan-unknown-",
                "kv-scan-unknown-",
                ScanOperation::Range {
                    lower: None,
                    upper: None,
                },
                false,
            )
            .await;
            assert!(rows.is_empty());
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn kv_scan_treats_like_wildcards_literally() {
            use acts::KvStore;
            let store = ($init).await;

            let id = kv_uid();
            let prefix = format!("kv-esc-{id}-_%");
            // `%` and `_` are ordinary key characters: a prefix containing
            // them must not act as a LIKE pattern.
            let literal = format!("{prefix}value");
            let wildcard_match = format!("kv-esc-{id}-XZvalue");
            store.put(&literal, b"literal".to_vec()).await.unwrap();
            store
                .put(&wildcard_match, b"wildcard".to_vec())
                .await
                .unwrap();
            // A backslash in the prefix is literal too.
            let slash_prefix = format!("kv-esc-{id}-\\done_");
            let slash_key = format!("{slash_prefix}value");
            store.put(&slash_key, b"slash".to_vec()).await.unwrap();

            let rows = kv_scan(
                &*store,
                &prefix,
                &prefix,
                acts::ScanOperation::Range {
                    lower: None,
                    upper: None,
                },
                false,
            )
            .await;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].0, literal);
            assert_eq!(rows[0].1, b"literal".to_vec());

            let rows = kv_scan(
                &*store,
                &slash_prefix,
                &slash_prefix,
                acts::ScanOperation::Range {
                    lower: None,
                    upper: None,
                },
                false,
            )
            .await;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].0, slash_key);
        }

        #[tokio::test(flavor = "multi_thread")]
        #[serial(store_tests)]
        async fn kv_concurrent_writers_keep_every_key() {
            use acts::{KvStore, StoreBatchOp, StoreGuard};
            let store = ($init).await;

            let base = format!("kv-conc-{}-", kv_uid());
            let mut handles = Vec::new();
            for writer in 0..8u32 {
                let store = store.clone();
                let base = base.clone();
                handles.push(tokio::spawn(async move {
                    for row in 0..10u32 {
                        let key = format!("{base}{writer}-{row:02}");
                        store.put(&key, vec![writer as u8]).await.unwrap();
                    }
                    // One guarded create per writer: each key is owned by a
                    // single writer, so every absent guard must hold.
                    let key = format!("{base}guard-{writer}");
                    assert!(
                        store
                            .batch(
                                &[StoreBatchOp::Put {
                                    key: key.clone(),
                                    value: b"g".to_vec(),
                                }],
                                &[StoreGuard::absent(&key)]
                            )
                            .await
                            .unwrap()
                    );
                }));
            }
            for handle in handles {
                handle.await.unwrap();
            }

            let mut keys = Vec::with_capacity(88);
            for writer in 0..8u32 {
                for row in 0..10u32 {
                    keys.push(format!("{base}{writer}-{row:02}"));
                }
                keys.push(format!("{base}guard-{writer}"));
            }
            let values = store.many(&keys).await.unwrap();
            assert_eq!(values.len(), keys.len());
            assert!(
                values.iter().all(|value| value.is_some()),
                "every concurrent write is stored"
            );
            for writer in 0..8u32 {
                assert_eq!(
                    store.one(&format!("{base}{writer}-00")).await.unwrap(),
                    Some(vec![writer as u8])
                );
            }
        }
    };
}
