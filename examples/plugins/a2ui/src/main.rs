//! The declared-UI demo: one process, three roles.
//!
//! 1. **engine + plugin** — `Engine::builder().add_plugin(&UiPlugin)` (the
//!    model declares no `dataSource`, so the default egress posture is fine);
//! 2. **workflow** — `examples/plugins/a2ui/model.yml`, the same two-step
//!    asset flow the a2ui-web example drives: `submit` (asset type, amount,
//!    description) → `approve` (the submitted content shown through `${{
//!    vars.* }}`, a remark) → `route` on `decision`;
//! 3. **client** — a terminal renderer: it subscribes `type=step` (once an
//!    act parks, it sends `ui:fetch` by pid/tid) and consumes the `type=ui`
//!    envelope stream (createSurface → updateComponents → updateDataModel,
//!    A2UI v1.0), renders the surface in the terminal and maps the renderer's
//!    actions back onto the engine: `submit`/`approve`/`reject` →
//!    `act:complete` (context + dataModel → outputs), `refresh` → a new
//!    `ui:fetch`. The settled act's `deleteSurface` (state=completed) closes
//!    the view.
//!
//! Run: `cargo run -p acts-example-plugin-a2ui`
//!
//! Keys: `<n>` pick a numbered entry (picker option or button) · `r <text>`
//! fills the remark field · `w <path> <value>` writes any data-model path ·
//! `refresh` refetches the surface · `q` quits.

use acts::{ChannelOptions, Message, MessageState, Principal, Vars, Workflow};
use acts_plugin_ui::{WIRE_ENVELOPE, WIRE_SURFACE};
use serde_json::{Value as JsonValue, json};
use std::{collections::HashMap, io::BufRead, time::Duration};
use tokio::sync::mpsc;

// ---------------------------------------------------------------- renderer

/// One rendered surface: the flat component list and the data model, exactly
/// what the `type=ui` stream built.
#[derive(Default)]
struct Surface {
    components: HashMap<String, JsonValue>,
    data_model: JsonValue,
    surface_id: String,
    /// the numbered entries in visit order: the action wire name (or a
    /// client-local `pick:<path>:<value>` for a picker option) and the
    /// component's action declaration
    buttons: Vec<(String, JsonValue)>,
}

impl Surface {
    fn absorb(&mut self, envelope: &JsonValue) {
        if let Some(create) = envelope.get("createSurface") {
            self.surface_id = create
                .get("surfaceId")
                .and_then(JsonValue::as_str)
                .unwrap_or_default()
                .to_string();
            if let Some(data_model) = create.get("dataModel") {
                self.data_model = data_model.clone();
            }
        }
        if let Some(update) = envelope.get("updateComponents") {
            self.components.clear();
            for component in update
                .get("components")
                .and_then(JsonValue::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(id) = component.get("id").and_then(JsonValue::as_str) {
                    self.components.insert(id.to_string(), component.clone());
                }
            }
        }
        if let Some(update) = envelope.get("updateDataModel") {
            let value = update.get("value").cloned().unwrap_or(JsonValue::Null);
            let path = update
                .get("path")
                .and_then(JsonValue::as_str)
                .unwrap_or("/")
                .to_string();
            if path == "/" {
                self.data_model = value;
            } else {
                merge_pointer(&mut self.data_model, &path, value);
            }
        }
        if envelope.get("deleteSurface").is_some() {
            self.components.clear();
            self.surface_id.clear();
        }
    }

    /// A `@path` binding: relative to the current template item when one is
    /// being rendered, else into the surface data model.
    fn read_path(&self, path: &str, item: Option<&JsonValue>) -> JsonValue {
        if let Some(item) = item {
            return pointer(item, path).cloned().unwrap_or(JsonValue::Null);
        }
        pointer(&self.data_model, path)
            .cloned()
            .unwrap_or(JsonValue::Null)
    }

    fn write_path(&mut self, path: &str, value: JsonValue) {
        merge_pointer(&mut self.data_model, path, value);
    }

    /// The terminal view: root's tree with the numbered entries in visit
    /// order.
    fn render(&mut self) -> String {
        self.buttons.clear();
        let mut out = String::new();
        if self.surface_id.is_empty() {
            return "(no surface)".to_string();
        }
        out.push_str(&format!("\n== surface {} ==\n", self.surface_id));
        self.render_children("root", None, 0, &mut out);
        out.push_str(
            "\nkeys: <n> pick entry - r <text> fill remark - w <path> <value> write - refresh refetch - q quit\n> ",
        );
        out
    }

    fn render_children(
        &mut self,
        id: &str,
        item: Option<&JsonValue>,
        depth: usize,
        out: &mut String,
    ) {
        let Some(component) = self.components.get(id).cloned() else {
            return;
        };
        let pad = "  ".repeat(depth);
        let kind = component
            .get("component")
            .and_then(JsonValue::as_str)
            .unwrap_or("?");
        match kind {
            "Card" => {
                // a card wraps one child (the approve form's info column)
                if let Some(child) = component.get("child").and_then(JsonValue::as_str) {
                    self.render_children(child, item, depth, out);
                }
            }
            "Column" | "Row" => match component.get("children") {
                Some(JsonValue::Array(children)) => {
                    for child in children {
                        if let Some(child) = child.as_str() {
                            self.render_children(child, item, depth, out);
                        }
                    }
                }
                // the ChildList template: one visit per data-model item
                Some(JsonValue::Object(template)) => {
                    let path = template
                        .get("path")
                        .and_then(JsonValue::as_str)
                        .unwrap_or("/");
                    let template_id = template
                        .get("componentId")
                        .and_then(JsonValue::as_str)
                        .unwrap_or_default();
                    let items = pointer(&self.data_model, path)
                        .cloned()
                        .unwrap_or(JsonValue::Null);
                    if let Some(items) = items.as_array() {
                        if items.is_empty() {
                            out.push_str(&format!("{pad}(empty)\n"));
                        }
                        for item in items {
                            self.render_children(template_id, Some(item), depth, out);
                        }
                    }
                }
                _ => {}
            },
            "Text" => {
                let text = match (component.get("text"), component.get("data")) {
                    (Some(JsonValue::String(text)), _) => text.clone(),
                    (_, Some(binding)) => self.bound_value(binding, item),
                    _ => String::new(),
                };
                out.push_str(&format!("{pad}{text}\n"));
            }
            "TextField" => {
                let label = component
                    .get("label")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("");
                let value = component
                    .get("value")
                    .map(|binding| self.bound_value(binding, item))
                    .unwrap_or_default();
                out.push_str(&format!("{pad}{label}: {value}\n"));
            }
            "ChoicePicker" => {
                let label = component
                    .get("label")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("");
                out.push_str(&format!("{pad}{label}:\n"));
                // mutually exclusive chips: every option is a numbered entry;
                // picking one writes the single-element list the `value`
                // binding points at (the a2ui list semantics)
                let path = component
                    .get("value")
                    .and_then(|binding| binding.get("@path"))
                    .and_then(JsonValue::as_str)
                    .unwrap_or("/assetType")
                    .to_string();
                let current = self.read_path(&path, item);
                for option in component
                    .get("options")
                    .and_then(JsonValue::as_array)
                    .into_iter()
                    .flatten()
                {
                    let value = option
                        .get("value")
                        .and_then(JsonValue::as_str)
                        .unwrap_or_default();
                    let text = option
                        .get("label")
                        .and_then(JsonValue::as_str)
                        .unwrap_or(value);
                    let selected = current
                        .as_array()
                        .is_some_and(|list| list.iter().any(|entry| entry == &option["value"]));
                    let mark = if selected { "*" } else { " " };
                    let index = self.buttons.len() + 1;
                    self.buttons
                        .push((format!("pick:{path}:{value}"), JsonValue::Null));
                    out.push_str(&format!("{pad}{mark}[{index}] {text}\n"));
                }
            }
            "Button" => {
                let action = component.get("action").cloned().unwrap_or(JsonValue::Null);
                let name = action
                    .pointer("/event/name")
                    .and_then(JsonValue::as_str)
                    .unwrap_or_default()
                    .to_string();
                let label = match component.get("child").and_then(JsonValue::as_str) {
                    Some(child) => self
                        .components
                        .get(child)
                        .and_then(|child| child.get("text"))
                        .and_then(JsonValue::as_str)
                        .unwrap_or(&name)
                        .to_string(),
                    None => name.clone(),
                };
                let index = self.buttons.len() + 1;
                self.buttons.push((name, action));
                out.push_str(&format!("{pad}[{index}] {label}\n"));
            }
            other => out.push_str(&format!("{pad}<{other}>\n")),
        }
    }

    /// A dynamic binding: `{"@path": "…"}` reads the data model; an
    /// `{"@call": "ds:…"}` shows the lazy answer (loaded with `l`).
    fn bound_value(&self, binding: &JsonValue, item: Option<&JsonValue>) -> String {
        if let Some(path) = binding.get("@path").and_then(JsonValue::as_str) {
            return display(&self.read_path(path, item));
        }
        if let Some(call) = binding.get("@call").and_then(JsonValue::as_str) {
            let source = call.strip_prefix("ds:").unwrap_or(call).to_string();
            return format!("(lazy: {source})");
        }
        display(binding)
    }

    /// Resolve a renderer action's context (its `@path` bindings against the
    /// data model) — the payload the client maps onto `act:complete`.
    fn resolve_context(&self, action: &JsonValue) -> JsonValue {
        let mut context = json!({});
        if let Some(bindings) = action
            .pointer("/event/context")
            .and_then(JsonValue::as_object)
        {
            for (key, binding) in bindings {
                context[key] = match binding.get("@path").and_then(JsonValue::as_str) {
                    Some(path) => self.read_path(path, None),
                    None => binding.clone(),
                };
            }
        }
        context
    }
}

fn pointer<'a>(value: &'a JsonValue, path: &str) -> Option<&'a JsonValue> {
    if path == "/" {
        return Some(value);
    }
    let mut cursor = value;
    for token in path.strip_prefix('/')?.split('/') {
        cursor = match cursor {
            JsonValue::Object(map) => map.get(token)?,
            JsonValue::Array(items) => items.get(token.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cursor)
}

fn merge_pointer(root: &mut JsonValue, path: &str, value: JsonValue) {
    if path == "/" || path.is_empty() {
        *root = value;
        return;
    }
    let mut cursor = root;
    let tokens: Vec<&str> = path.strip_prefix('/').unwrap_or(path).split('/').collect();
    for (index, token) in tokens.iter().enumerate() {
        let last = index + 1 == tokens.len();
        if !cursor.is_object() {
            *cursor = json!({});
        }
        let map = cursor.as_object_mut().expect("just made it an object");
        if last {
            map.insert(token.to_string(), value);
            return;
        }
        cursor = map.entry(token.to_string()).or_insert_with(|| json!({}));
    }
}

fn display(value: &JsonValue) -> String {
    match value {
        JsonValue::String(text) => text.clone(),
        JsonValue::Null => "-".to_string(),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------- client

#[tokio::main]
async fn main() -> acts::Result<()> {
    let engine = acts::Engine::builder()
        .add_plugin(&acts_plugin_ui::UiPlugin::new())
        .start()
        .await
        .map_err(|error| acts::ActError::Action(error.to_string()))?;

    let model = include_str!("../model.yml");
    let workflow = Workflow::from_yml(model)?;
    print!("{}", workflow.tree_output());
    engine
        .executor(&Principal::unrestricted())
        .model()
        .deploy(&workflow, None)
        .await
        .map_err(|error| acts::ActError::Action(error.to_string()))?;

    let (tx, mut rx) = mpsc::unbounded_channel::<Message>();
    let options = ChannelOptions::default(); // everything; the client filters
    engine.channel_with_options(&options).on_message(move |e| {
        let tx = tx.clone();
        async move {
            let _ = tx.send(e.inner().clone());
        }
    });

    let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            if stdin_tx.send(line.unwrap_or_default()).is_err() {
                break;
            }
        }
    });

    let principal = Principal::unrestricted();
    let pid = engine
        .executor(&principal)
        .proc()
        .start(&workflow.id, Vars::new().with("actor", "alice"))
        .await?
        .pid()
        .to_string();

    println!("run started pid={pid}");

    let mut surface = Surface::default();
    // the act the client currently drives: the parked `Created` it saw last
    let mut tid: Option<String> = None;

    loop {
        tokio::select! {
            message = rx.recv() => {
                let Some(message) = message else { break };
                match message.r#type.as_str() {
                    // the act parked: fetch its declared UI by pid/tid
                    "step" if message.state == MessageState::Created
                        && message.uses.as_deref() == Some("acts.ui.a2ui") =>
                    {
                        tid = Some(message.tid.clone());
                        let reply = acts::actions::apply_as(
                            &engine,
                            &principal,
                            acts::ACTION_UI_FETCH,
                            Vars::new()
                                .with("pid", message.pid.as_str())
                                .with("tid", message.tid.as_str()),
                        )
                        .await.map_err(|error| acts::ActError::Action(error.to_string()))?;
                        println!("ui:fetch -> {reply}");
                    }
                    "ui" if message.state == MessageState::Created => {
                        let envelope: JsonValue = message
                            .inputs
                            .get_value(WIRE_ENVELOPE)
                            .cloned()
                            .unwrap_or(json!({}));
                        surface.absorb(&envelope);
                        if envelope.get("updateDataModel").is_some() {
                            print!("{}", surface.render());
                        }
                    }
                    "ui" if message.state == MessageState::Completed => {
                        let closed = message
                            .inputs
                            .get_value(WIRE_SURFACE)
                            .and_then(JsonValue::as_str)
                            .unwrap_or_default();
                        println!("\n(surface closed: {closed})");
                    }
                    "workflow" if matches!(
                        message.state,
                        MessageState::Completed
                            | MessageState::Error
                            | MessageState::Aborted
                            | MessageState::Cancelled
                    ) =>
                    {
                        println!(
                            "\nrun settled state={} outputs={}",
                            message.state.as_ref(),
                            message.outputs.to_value()
                        );
                        break;
                    }
                    _ => {}
                }
            }
            line = stdin_rx.recv() => {
                let Some(line) = line else { continue };
                let line = line.trim().to_string();
                if line == "q" || line == "quit" {
                    println!("bye");
                    break;
                }
                if line == "refresh" {
                    let Some(tid) = tid.as_ref() else { continue };
                    let reply = acts::actions::apply_as(
                        &engine,
                        &principal,
                        acts::ACTION_UI_FETCH,
                        Vars::new().with("pid", pid.as_str()).with("tid", tid),
                    )
                    .await.map_err(|error| acts::ActError::Action(error.to_string()))?;
                    println!("ui:fetch -> {reply}");
                    continue;
                }
                if let Some(text) = line.strip_prefix("r ") {
                    surface.write_path("/remark", json!(text));
                    println!("remark = {text}");
                    continue;
                }
                if let Some(rest) = line.strip_prefix("w ") {
                    let Some((path, value)) = rest.split_once(' ') else {
                        println!("usage: w <path> <value>");
                        continue;
                    };
                    let value: JsonValue =
                        serde_json::from_str(value).unwrap_or(JsonValue::String(value.to_string()));
                    surface.write_path(path, value);
                    print!("{}", surface.render());
                    continue;
                }
                if let Ok(index) = line.parse::<usize>() {
                    let Some((name, action)) = surface.buttons.get(index.saturating_sub(1)).cloned() else {
                        println!("no entry #{index}");
                        continue;
                    };
                    // a picker option is client-local: it writes the selected
                    // value into the data model through the value binding
                    if let Some(pick) = name.strip_prefix("pick:") {
                        let mut parts = pick.splitn(2, ':');
                        let path = parts.next().unwrap_or("/assetType").to_string();
                        let value = parts.next().unwrap_or_default();
                        surface.write_path(&path, json!([value]));
                        print!("{}", surface.render());
                        continue;
                    }
                    let Some(tid) = tid.as_ref() else { continue };
                    let mut context = surface.resolve_context(&action);
                    if let Some(map) = context.as_object_mut() {
                        // `sendDataModel: true`: the surface's data model rides
                        // the outputs (the contract's client-side merge)
                        map.insert("dataModel".to_string(), surface.data_model.clone());
                    }
                    match name.as_str() {
                        "submit" | "approve" | "reject" => {
                            if matches!(name.as_str(), "approve" | "reject")
                                && let Some(map) = context.as_object_mut()
                            {
                                map.insert("decision".to_string(), json!(name));
                            }
                            engine
                                .executor(&principal)
                                .act()
                                .complete(&pid, tid, acts::Vars::from(context.clone()))
                                .await.map_err(|error| acts::ActError::Action(error.to_string()))?;
                            println!("act:complete outputs={context}");
                        }
                        other => println!("action '{other}' stays client-local"),
                    }
                }
            }
            _ = tokio::time::sleep(Duration::from_secs(300)) => {
                println!("(300s without input, exiting)");
                break;
            }
        }
    }
    engine.close().await;
    Ok(())
}
