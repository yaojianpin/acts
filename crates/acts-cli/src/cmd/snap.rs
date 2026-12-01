use super::CommandRunner as Command;
use crate::client;
use acts_channel::Vars;
use clap::{Args, Subcommand};
use comfy_table::Table;

#[derive(Debug, Args)]
#[command(args_conflicts_with_subcommands = true)]
#[command(flatten_help = true)]
pub struct SnapshotArgs {
    #[command(subcommand)]
    pub command: SnapshotCommands,
}

#[derive(Debug, Subcommand)]
pub enum SnapshotCommands {
    #[command(about = "register or update one secure-variable provider")]
    Add {
        #[arg(help = "provider identity, e.g. a tenant id or a unit id")]
        provider: String,
        #[arg(
            long,
            value_delimiter = ',',
            help = "variable names the provider answers (comma separated), e.g. profile,securets"
        )]
        vars: Vec<String>,
        #[arg(long, help = "fetch wait bound in milliseconds (100..=30000)")]
        timeout_ms: Option<u64>,
        #[arg(long, help = "what a fetch timeout does (skip|error)")]
        on_missing: Option<String>,
        #[arg(
            long,
            help = "registration secret; the same secret is required to update or remove"
        )]
        secret: String,
    },
    #[command(about = "remove one secure-variable provider")]
    Rm {
        #[arg(help = "provider identity, e.g. a tenant id or a unit id")]
        provider: String,
        #[arg(long, help = "the secret the registration was created with")]
        secret: String,
    },
    #[command(about = "list secure-variable providers")]
    Ls {
        #[arg(long, help = "answer only this provider")]
        provider: Option<String>,
    },
}

pub async fn process(parent: &mut Command<'_>, command: &SnapshotCommands) -> anyhow::Result<()> {
    let ret = match command {
        SnapshotCommands::Add {
            provider,
            vars,
            timeout_ms,
            on_missing,
            secret,
        } => {
            add(
                parent,
                provider,
                vars,
                *timeout_ms,
                on_missing.as_deref(),
                secret,
            )
            .await
        }
        SnapshotCommands::Rm { provider, secret } => rm(parent, provider, secret).await,
        SnapshotCommands::Ls { provider } => ls(parent, provider.as_deref()).await,
    }?;

    parent.output(&ret);
    Ok(())
}

pub async fn add(
    parent: &mut Command<'_>,
    provider: &str,
    vars: &[String],
    timeout_ms: Option<u64>,
    on_missing: Option<&str>,
    secret: &str,
) -> anyhow::Result<String> {
    if vars.is_empty() {
        anyhow::bail!("name at least one variable with --vars");
    }
    let mut payload = Vars::new()
        .with("provider", provider)
        .with("vars", vars.to_vec())
        .with("secret", secret);
    if let Some(timeout_ms) = timeout_ms {
        payload = payload.with("timeout_ms", timeout_ms);
    }
    if let Some(on_missing) = on_missing {
        payload = payload.with("on_missing", on_missing);
    }
    let resp = parent.send::<bool>("snap:add", payload).await?;
    let mut ret = String::new();
    if client::payload("snap:add", resp.data)? {
        ret.push_str(&format!(
            "snap provider '{provider}' registered for [{}]",
            vars.join(", ")
        ));
    } else {
        ret.push_str("snap add returned false");
    }
    let cost = resp.end_time - resp.start_time;
    ret.push_str(&format!("(elapsed {cost}ms)"));
    Ok(ret)
}

pub async fn rm(parent: &mut Command<'_>, provider: &str, secret: &str) -> anyhow::Result<String> {
    let payload = Vars::new()
        .with("provider", provider)
        .with("secret", secret);
    let resp = parent.send::<bool>("snap:rm", payload).await?;
    let mut ret = String::new();
    if client::payload("snap:rm", resp.data)? {
        ret.push_str(&format!("snap provider '{provider}' removed"));
    } else {
        ret.push_str("snap rm returned false");
    }
    let cost = resp.end_time - resp.start_time;
    ret.push_str(&format!("(elapsed {cost}ms)"));
    Ok(ret)
}

pub async fn ls(parent: &mut Command<'_>, provider: Option<&str>) -> anyhow::Result<String> {
    let mut payload = Vars::new();
    if let Some(provider) = provider {
        payload = payload.with("provider", provider);
    }
    let resp = parent.send::<serde_json::Value>("snap:ls", payload).await?;

    let rows = client::payload("snap:ls", resp.data)?;
    let rows = rows.as_array().cloned().unwrap_or_default();
    let mut ret = String::new();
    if rows.is_empty() {
        ret.push_str("no snap providers registered");
        return Ok(ret);
    }
    let mut table = Table::new();
    table.set_header(vec!["provider", "vars", "timeout_ms", "on_missing"]);
    for row in &rows {
        let vars = row["vars"]
            .as_array()
            .map(|vars| {
                vars.iter()
                    .filter_map(|value| value.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default();
        table.add_row(vec![
            row["provider"].as_str().unwrap_or_default().to_string(),
            vars,
            row["timeout_ms"].as_u64().unwrap_or_default().to_string(),
            row["on_missing"].as_str().unwrap_or_default().to_string(),
        ]);
    }
    println!("{table}");
    let cost = resp.end_time - resp.start_time;
    ret.push_str(&format!("(elapsed {cost}ms)"));
    Ok(ret)
}
