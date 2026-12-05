use super::CommandRunner as Command;
use crate::{client, util};
use acts_channel::Vars;
use clap::{Args, Subcommand};
use serde::Deserialize;
use serde_json::Value as JsonValue;
use std::path::PathBuf;

#[derive(Debug, Args)]
#[command(args_conflicts_with_subcommands = true)]
#[command(flatten_help = true)]
pub struct UiArgs {
    #[command(subcommand)]
    pub command: UiCommands,
}

#[derive(Debug, Subcommand)]
pub enum UiCommands {
    #[command(
        about = "publish a ui declaration",
        long_about = r#"publish a ui declaration with yml file (the engine must run with the ui feature)
Example: ui publish ./form.yml
// form.yml
id: expense-form
name: expense form          # optional
desc: the expense approval  # optional
data:                       # the provider-native declaration (the `Step.ui` shape)
  components:
    - { id: root, component: Text }
"#
    )]
    Publish {
        #[arg(required = true, help = "ui declaration file path")]
        path: PathBuf,
    },
    #[command(about = "get a stored ui declaration by id")]
    Get {
        #[arg(help = "ui data id")]
        id: String,
    },
    #[command(about = "remove a stored ui declaration by id")]
    Rm {
        #[arg(help = "ui data id")]
        id: String,
    },
}

#[derive(Debug, Deserialize)]
struct UiSpec {
    id: String,
    name: Option<String>,
    desc: Option<String>,
    /// the resource the declaration belongs to (optional)
    rn: Option<String>,
    data: JsonValue,
}

pub async fn process(parent: &mut Command<'_>, command: &UiCommands) -> anyhow::Result<()> {
    let ret = match command {
        UiCommands::Publish { path } => publish(parent, path).await,
        UiCommands::Get { id } => get(parent, id).await,
        UiCommands::Rm { id } => rm(parent, id).await,
    }?;

    parent.output(&ret);
    Ok(())
}

async fn publish(parent: &mut Command<'_>, path: &PathBuf) -> anyhow::Result<String> {
    let text = std::fs::read_to_string(path).map_err(|err| {
        anyhow::anyhow!(
            "failed to read the ui declaration file {}: {err}",
            path.display()
        )
    })?;
    let spec = serde_yaml::from_str::<UiSpec>(&text)
        .map_err(|err| anyhow::anyhow!("failed to parse the ui declaration file: {err}"))?;

    let mut options = Vars::new()
        .with("id", spec.id.as_str())
        .with("data", spec.data);
    if let Some(name) = &spec.name {
        options.set("name", name.as_str());
    }
    if let Some(desc) = &spec.desc {
        options.set("desc", desc.as_str());
    }
    if let Some(rn) = &spec.rn {
        options.set("rn", rn.as_str());
    }
    let resp = parent.send::<JsonValue>("ui:publish", options).await?;
    let mut ret = format!("{}", client::payload("ui:publish", resp.data)?);

    let cost = resp.end_time - resp.start_time;
    ret.push_str(&format!("(elapsed {cost}ms)"));
    Ok(ret)
}

async fn get(parent: &mut Command<'_>, id: &str) -> anyhow::Result<String> {
    let resp = parent
        .send::<JsonValue>("ui:get", Vars::new().with("id", id))
        .await?;
    let data = client::payload("ui:get", resp.data)?;

    let mut ret = util::to_yaml(&data)?;

    let cost = resp.end_time - resp.start_time;
    ret.push_str(&format!("(elapsed {cost}ms)"));
    Ok(ret)
}

async fn rm(parent: &mut Command<'_>, id: &str) -> anyhow::Result<String> {
    let resp = parent
        .send::<JsonValue>("ui:rm", Vars::new().with("id", id))
        .await?;
    let mut ret = format!("{}", client::payload("ui:rm", resp.data)?);

    let cost = resp.end_time - resp.start_time;
    ret.push_str(&format!("(elapsed {cost}ms)"));
    Ok(ret)
}
