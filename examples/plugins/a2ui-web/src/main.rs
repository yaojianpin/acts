//! The engine role of the a2ui-web demo.
//!
//! Boots the engine with the gRPC plugin (127.0.0.1:10080) and **one acts
//! account**, `a2ui` / `a2ui-pass`: the customer web server logs in as this
//! service account for every browser session. The page's users (alice, bob)
//! are the web server's own identities — it authenticates them and decides
//! which models each may start; acts sees only the one principal.
//!
//! The service account holds `@read` (login, `model:ls`, `msg:sub`,
//! `ui:fetch`), `@execute` (`proc:start`, `act:*`) and `msg:unsub`, scoped
//! to `acts:form:*` — enough for both demo models. Both models assign their
//! human acts to `a2ui`, the only acts identity.
//!
//! The wizard's `dataSource` entries point at the customer web server
//! (`http://127.0.0.1:9900/api/data/…`), which owns the application data.
//! The engine fetches it under the UI plugin's egress contract; this demo
//! allows the loopback host (a demo posture; a real deployment allowlists
//! its data hosts). The profile URL templates the web server's `applicant`
//! start var in, so the declaration renders the **browser user's** data
//! under the one acts account.
//!
//! Run: `cargo run -p acts-example-plugin-a2ui-web --bin a2ui-web-server`
//! then `cargo run --bin a2ui-web` and open http://127.0.0.1:9900 .

use acts::{Engine, Principal, UserSpec, Workflow};
use acts_acl::AclUsers;
use acts_plugin_grpc::GrpcPlugin;
use acts_plugin_ui::{UiConfig, UiPlugin};

#[tokio::main]
async fn main() -> acts::Result<()> {
    // The engine emits `tracing` events; a host application installs the
    // subscriber (the acts-server binary does the same for its file log).
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_target(false)
        .init();

    let engine = Engine::builder()
        .with_user_acl()
        .add_plugin(&GrpcPlugin::new())
        .add_plugin(&UiPlugin::with_config(UiConfig {
            // the demo's data sources live on the customer web server's
            // loopback; a deployment would name its own hosts instead
            allowed_hosts: vec!["127.0.0.1".to_string()],
            allow_private_addresses: true,
            ..UiConfig::default()
        }))
        .start()
        .await?;

    // One acts identity for the customer web server; the browser users are
    // its own (web.rs), not acts users.
    engine
        .acl()
        .set_user(&UserSpec {
            name: "a2ui".to_string(),
            add_passwords: vec!["a2ui-pass".to_string()],
            allow: Some(vec![
                "@read".to_string(),
                "@execute".to_string(),
                // closing a browser session unsubscribes its channel; the
                // action is not part of @execute's catalog
                "msg:unsub".to_string(),
            ]),
            patterns: Some(vec!["acts:form:*".to_string()]),
            ..Default::default()
        })
        .await?;

    for model in [
        include_str!("../model.yml"),
        include_str!("../model-wizard.yml"),
    ] {
        let workflow = Workflow::from_yml(model)?;
        print!("{}", workflow.tree_output());
        engine
            .executor(&Principal::unrestricted())
            .model()
            .deploy(&workflow, None)
            .await?;
    }

    println!("gRPC on 127.0.0.1:10080");
    println!("now run: cargo run --bin a2ui-web  (then open http://127.0.0.1:9900)");
    // no local run: the web page logs in and starts a model, so the whole
    // loop stays remote
    tokio::signal::ctrl_c().await?;
    engine.close().await;
    Ok(())
}
