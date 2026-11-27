//! The engine role of the a2ui-web demo.
//!
//! Boots the engine with the gRPC plugin (127.0.0.1:10080) and one user —
//! `alice` / `alice-pass` with the `@read` + `@execute` grants the customer
//! web server needs (`ui:fetch` is `@read`, `proc:start` and `act:*` are
//! `@execute`, `msg:sub` is `@read`). Then it deploys the model and idles;
//! runs are started from the web UI.
//!
//! The model declares no `dataSource`, so the UI plugin needs no egress
//! posture — its default config is enough.
//!
//! Run: `cargo run -p acts-example-plugin-a2ui-web --bin a2ui-web-server`
//! then `cargo run -p acts-example-plugin-a2ui-web --bin a2ui-web` and open
//! http://127.0.0.1:9900 .

use acts::{Result, UserSpec, Workflow};
use acts_acl::AclUsers;
use acts_plugin_grpc::GrpcPlugin;
use acts_plugin_ui::UiPlugin;

#[tokio::main]
async fn main() -> Result<()> {
    let engine = acts::Engine::builder()
        .with_user_acl()
        .add_plugin(&GrpcPlugin::new())
        .add_plugin(&UiPlugin::new())
        .log("logs", "DEBUG")
        .start()
        .await?;
    // The caller the customer web server logs in as: `@read` covers
    // `ui:fetch`/`msg:sub`, `@execute` covers `proc:start` and the `act:*`
    // decisions.
    engine
        .acl()
        .set_user(&UserSpec {
            name: "alice".to_string(),
            add_passwords: vec!["alice-pass".to_string()],
            allow: Some(vec!["@read".to_string(), "@execute".to_string()]),
            // the demo starts runs and completes acts on the deployed model
            patterns: Some(vec!["*".to_string()]),
            ..Default::default()
        })
        .await?;

    let model = include_str!("../model.yml");
    let workflow = Workflow::from_yml(model)?;
    print!("{}", workflow.tree_output());
    engine
        .executor(&acts::Principal::unrestricted())
        .model()
        .deploy(&workflow, None)
        .await?;

    println!("gRPC on 127.0.0.1:10080");
    println!("now run: cargo run --bin a2ui-web  (then open http://127.0.0.1:9900)");
    // no local run: the web UI starts it, so the whole loop stays remote
    tokio::signal::ctrl_c().await?;
    engine.close().await;
    Ok(())
}
