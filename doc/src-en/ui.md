# Declared UI

In addition to `assign`, a human act (IRQ step) may declare `ui`: the form,
buttons and hints it presents to a user, kept in the model. The engine ships
**no renderer**. The kernel only authenticates the caller, reads the act's raw
UI declaration and routes it to the UI provider registered under the step's
`uses` package; the plugin turns the declaration into protocol messages for the
client. The shipped dialect is `acts.ui.a2ui` (A2UI v1.0, `acts-plugin-ui`).

```text
workflow Step.ui ──► client ui:fetch ──► kernel auth/routing ──► UiProvider (acts.ui.a2ui)
                                                           │
                       type: "ui" message stream (createSurface →  │
                       updateComponents → updateDataModel) ◄─────┘
                                                           │
renderer action ──► act:complete / act:submit / … ──► workflow variables
```

## Enable the plugin

`acts-plugin-ui` enables `acts`' `ui` feature for you. Register the plugin on the
engine:

```rust
use acts::{ActPlugin, Engine};
use acts_plugin_ui::UiPlugin;

#[tokio::main]
async fn main() -> acts::Result<()> {
    let engine = Engine::builder()
        .add_plugin(&UiPlugin::new())
        .start()
        .await?;
    Ok(())
}
```

An embedder using the `acts` kernel directly must enable the `ui` feature;
without it every `ui:*` action answers an explicit "not built with the ui
feature" error.

In `prepare`, `UiPlugin`:

- registers the provider `acts.ui.a2ui` and the package of the same name
  (`uses: acts.ui.a2ui` is both the package id and the provider route);
- serves stored declarations in `ui_datas` (`ui:publish`/`ui:get`/`ui:rm`);
- watches terminal step messages and sends `deleteSurface` (`state: completed`)
  when the act ends.

Use `UiPlugin::with_config` to allow local addresses or restrict hosts:

```rust
use acts_plugin_ui::{UiConfig, UiPlugin};

// Local demo only: allow loopback/private addresses and one host.
let config = UiConfig {
    allowed_hosts: vec!["127.0.0.1".to_string()],
    allow_private_addresses: true,
    ..UiConfig::default()
};
let plugin = UiPlugin::with_config(config);
```

Default `UiConfig` refuses private and loopback addresses, follows no redirects,
uses a 5-second data-source timeout and a 1 MiB response cap. `UiConfig::dev()`
is a demo preset that allows private addresses; do not use it in production.

## Model declaration

Put `uses: acts.ui.a2ui` and `ui` on the step:

```yml
id: expense
name: Expense approval
rn: orders:expense
exposes:
  - { name: decision }
  - { name: amount, type: number }
  - { name: remark }
steps:
  - id: submit
    uses: acts.ui.a2ui
    assign:
      owner: alice
    ui:
      sendDataModel: true
      dataModel:
        amount: 0
        remark: ""
      components:
        - { id: root, component: Column, children: [title, amount_field, remark_field, submit_button] }
        - { id: title, component: Text, text: "Expense request" }
        - id: amount_field
          component: TextField
          label: Amount
          variant: number
          value: { "@path": "/amount" }
        - id: remark_field
          component: TextField
          label: Remark
          variant: longText
          value: { "@path": "/remark" }
        - id: submit_button
          component: Button
          variant: primary
          child: submit_label
          action:
            event:
              name: submit
              context:
                decision: submit
                amount: { "@path": "/amount" }
                remark: { "@path": "/remark" }
        - { id: submit_label, component: Text, text: "Submit" }
```

`ui` is provider-native JSON with two mutually exclusive shapes:

- **simple**: `components` (an A2UI flat adjacency list with exactly one
  `id: "root"`), plus optional `catalogId`, `sendDataModel`, `theme`,
  `dataModel` and `dataSource`;
- **passthrough**: `envelopes`, an author-written A2UI v1.0 envelope array with
  `{{surface}}`/`{{pid}}`/`{{tid}}` placeholders.

### dataModel and templates

- `${{ … }}` inside `dataModel` strings is evaluated **at `ui:fetch` time**
  against the act scope (plain names, `$assign.*`, `$parent`/`$root`, …). A
  whole-string template keeps the expression's JSON value type; an embedded
  template resolves into a string.
- `components`, `theme` and `catalogId` are **not** templated.
- An unresolved template makes `ui:fetch` answer `400`; the act keeps waiting and
  no half-rendered surface is emitted.
- Components bind the data model with `{ "@path": "/amount" }`; do not inline
  flow data into component properties. Interactive components declare
  `action.event.context` to bind submitted values to data-model paths or
  literals.

### dataSource

`dataSource` declares named JSON sources fetched **engine-side**:

```yml
ui:
  dataModel:
    user: "${{ actor }}"
  dataSource:
    profile:
      url: "https://hr.example.com/api/profile?user=${{ actor }}"
      method: GET
      headers: { X-Tenant: "acme" }
      timeoutMs: 5000
      maxBytes: 1048576
      path: "/profile"          # verbatim JSON Pointer; default "/<name>"
      lazy: false
    children:
      url: "https://hr.example.com/api/org/children?parent=${{ args.parentId }}"
      lazy: true                # fetched only by {"@call": "ds:children"}
  components:
    - { id: root, component: Text, text: { "@path": "/profile/name" } }
```

- Non-lazy sources are fetched during the `ui:fetch` render pipeline and merged
  into the data model; lazy sources are fetched when the renderer's
  `{"@call": "ds:<name>"}` maps to `ui:data`, with `args` exposed as
  `${{ args.* }}`.
- Fetching obeys `UiConfig`'s egress contract: host allowlist, private addresses
  refused by default, redirects disabled by default, bounded timeout and body
  size, JSON-only answers. The response lands verbatim at `path` with no
  flattening or trimming.
- A static source failure fails the whole `ui:fetch` (400); a lazy source failure
  fails `ui:data`.

### Decision mapping

`action.event.context` decides the submitted fields. The client maps the A2UI
renderer's `action` onto existing `act:*` / `ui:*` actions:

| `action.name` | Client mapping | Meaning |
| ------------- | -------------- | ------- |
| Model's own name (`submit`/`approve`/`reject`…) | `act:complete { pid, tid, outputs: context (+ dataModel?) }` | Default decision; with `sendDataModel: true` the data model goes under `outputs.dataModel` |
| `refresh` | `ui:fetch { pid, tid }` | Rebuild the surface (idempotent) |
| `back` / `abort` / `cancel` / `error` | `act:back` / `act:abort` / `act:cancel` / `act:error` | Flow control |
| anything else | Client-local | Never reaches the engine |

Before a decision is stored, the kernel asks the provider for the JSON Schema
derived from the layout and validates the `act:complete`/`act:submit` payload;
a violation answers `400` and the act keeps waiting. The buttons' `context`
bindings name required keys and their literals/types (`ChoicePicker` values as
an enum, `TextField` `number` as a number, …).

## Store and reuse a UI declaration

A declaration can live inline on `Step.ui`, or be stored first with `ui:publish`
in the engine's `ui_datas` collection and referenced by id from step `params`:

```rust
use acts_channel::{ActsChannel, Vars};
use serde_json::json;

let mut client = ActsChannel::connect_with_password(&url, &user, &password).await?;

let declaration = json!({
    "dataModel": { "remark": "" },
    "components": [
        { "id": "root", "component": "Column", "children": ["remark", "ok"] },
        { "id": "remark", "component": "TextField", "value": { "@path": "/remark" } },
        { "id": "ok", "component": "Button", "action": { "event": {
            "name": "approve",
            "context": { "decision": "approve", "remark": { "@path": "/remark" } }
        }}}
    ]
});
client.send::<serde_json::Value>("ui:publish", Vars::new()
    .with("id", "expense-form")
    .with("provider", "acts.ui.a2ui")
    .with("name", "Expense form")
    .with("desc", "Expense request form")
    .with("rn", "orders:expense")       // optional: model resource scope
    .with("declaration", declaration)
).await?;
```

```yml
- id: approve
  uses: acts.ui.a2ui
  params:
    data: expense-form                 # an explicit data id wins over inline ui
  assign:
    owner: "${{ approver }}"
```

Actions:

| Action / HTTP route | ACL class | Payload | Meaning |
| ------------------- | --------- | ------- | ------- |
| `ui:fetch` / `POST /api/ui/fetch` | explicit grant or act owner/active delegatee | `{ pid, tid }` | Render and emit the envelope stream; reply carries metadata `{ provider, surfaceId, envelopes }` |
| `ui:data` / `POST /api/ui/data` | same | `{ pid, tid, source, args? }` | Lazy data-source request; reply `{ value }` |
| `ui:publish` / `POST /api/ui/publish` | `deploy` | `{ id, provider, declaration, name?, desc?, rn? }` | Store or replace a declaration; `provider` must match the provider name (`acts.ui.a2ui` for a2ui) |
| `ui:get` / `POST /api/ui/get` | `read` | `{ id }` | Read back `{ id, name, desc, provider, rn, declaration }` |
| `ui:rm` / `POST /api/ui/rm` | `deploy` | `{ id }` | Remove a declaration |

A stored declaration's `rn` is a model-class resource scope: publishing,
replacing or removing it requires the caller's policy to cover it, and
`ui:fetch` requires the declaration's `rn` to cover the run model's `rn` (an
`rn`-less declaration may be referenced by any run; an `rn`-less run may
reference only unrestricted declarations).

## Client flow

1. **Subscribe**: `OnMessage` requires the `msg:sub` grant. Subscribe to
   `type: "ui"` (and `step` to discover parked acts).

```rust
use acts_channel::{ActsChannel, ActsOptions, Vars};
use serde_json::Value;

let mut client = ActsChannel::connect_with_password(&url, &user, &password).await?;
let options = ActsOptions {
    r#type: Some("*".to_string()), // receive both step and ui messages
    ..ActsOptions::default()
};
let _sub = client.subscribe(
    "my-ui-client",
    |message| {
        if message.r#type == "step" && message.state == "interrupted" {
            // The act now waits for a decision: call ui:fetch for its stream.
        }
        if message.r#type == "ui" {
            let envelope: Value = message.inputs.get("ui").unwrap();
            let provider: String = message.inputs.get("provider").unwrap();
            let surface: String = message.inputs.get("surfaceId").unwrap();
            // Hand the envelope to the A2UI renderer; state == "completed"
            // is deleteSurface.
            let _ = (envelope, provider, surface);
        }
    },
    |error| eprintln!("subscription error: {error}"),
    &options,
).await?;
```

2. **Request the render**: once the act announces `step` `Created` (or waits
   without an owner), call `ui:fetch { pid, tid }`:

```rust
let reply: Value = client
    .send("ui:fetch", Vars::new().with("pid", &pid).with("tid", &tid))
    .await?
    .data
    .unwrap();
// reply = { "provider": "acts.ui.a2ui", "surfaceId": "p1/t1", "envelopes": 3 }
```

The `ui:fetch` reply is metadata only; the envelopes travel in order as
`type: "ui"` messages. Each message's `inputs` contains:

- `inputs.ui`: one A2UI v1.0 envelope (`createSurface`, `updateComponents`,
  `updateDataModel` or `deleteSurface`);
- `inputs.provider`: `"acts.ui.a2ui"`;
- `inputs.surfaceId`: `"{pid}/{tid}"`;
- `inputs.options`: `{ pid, tid }`, usable for `ChannelOptions` glob filtering.

3. **Submit the decision**: the client translates the renderer's action into
   `act:complete` (with `pid`, `tid` and `outputs`), for example:

```rust
let outputs = Vars::new()
    .with("decision", "approve")
    .with("remark", "looks good");
client.complete(&pid, &tid, outputs).await?;
```

4. **Refresh and close**: call `ui:fetch` again after process variables or
   assignment/delegation change (idempotent); when the act reaches a terminal
   state the plugin sends `deleteSurface` (`state: "completed"`), and the client
   removes the surface.

## Authorization and security

- `ui:fetch`/`ui:data`: an explicit grant on the action, or being the act's
  `owner`/active `delegatee`. `403` means neither; `404` means the task,
  declaration or provider is missing; `409` means the act already settled; `400`
  means the declaration or a data source failed.
- `type: "ui"` messages are transient render payloads outside the ack/redelivery
  system; delivery is still resource-gated by the run's `rn` and the act's
  people, so an unauthorized subscriber receives no envelope.
- Templates read only the act scope and perform no I/O; network access happens
  only in the engine-side `dataSource` fetch under `UiConfig`.
- Decision payloads are validated against the provider-derived schema before
  anything durable exists; client-side checks are UX only and the server check
  is the guarantee.

## Examples

- `examples/plugins/a2ui`: a single-process terminal renderer showing
  `ui:fetch` → envelope stream → decision;
- `examples/plugins/a2ui-web`: a browser client receiving envelopes over SSE,
  showing static/lazy data sources, the model wizard and approval; it includes
  runnable `model.yml` and `model-wizard.yml` models.
