# Declared UI (`Step.ui` + `acts-plugin-ui` + A2UI v1.0)

- Status: proposal (2026-11-26), revised 2026-11-27 (provider routing by
  `uses`; the a2ui-web example is a vite build whose page renders through a
  shadcn/ui-backed catalog), revised 2026-12-04 (the plugin owns the
  dialect: templates, the envelope wire and the send path moved into
  `acts-plugin-ui`; the kernel keeps the gate and the routing only; stored
  ui declarations live in the engine's `ui_datas` collection
  (`data::UiData`, `Store::ui_data`) — the same storage mechanism every
  collection shares, written and read by the `ui:publish`/`ui:get`/`ui:rm`
  actions through `crate::ui::UiAccess`, each row naming its dialect
  (`provider`) and resource (`rn`); the surface is feature-gated behind
  `acts`' `ui` feature)
- Scope: `crates/acts`, `plugins/acts-plugin-ui` (new), `examples/plugins/a2ui`
  (new), `examples/plugins/a2ui-web` (new), `plugins/acts-plugin-web` (+2
  routes), `doc/design/message.md`
- Related: `design/message.md` (message vocabulary),
  `design/expression.md` (expression resource contract), the A2UI v1.0
  specification (<https://a2ui.org/specification/v1.0-a2ui/>, `version:
  "1.0"`, schemas `agent_to_renderer.json` / `renderer_to_agent.json`;
  v0.9.1 is closed)

## 1. Goals

Human decision acts (`RunAs::Irq`) had a data plane (`assignment`, the
`act:*` decision actions) but no declarative presentation plane: every client
hardcoded its own forms. This design gives a step a UI declaration, the
engine hands it to a **provider** (the `acts.ui.a2ui` package) that turns it
into an A2UI v1.0 protocol stream pushed to the client for rendering, and the
interaction (form submits, button actions) comes back over the existing
`act:complete` decision path. The UI structure stays decoupled from the
engine: A2UI is a transport-independent JSON message stream, so the channel
(gRPC) and web (SSE) subscriptions carry it with no changes of their own.

Non-goals: the kernel ships no renderer; no second UI protocol; no
server-initiated incremental pushes (`updateDataModel`, see §7); no change to
`acts-server`'s proto.

## 2. Model declaration: `Step.ui`

```rust
/// The declared UI of the human act. The step runs it through a UI package:
/// the `uses` id names the package *and* the provider the kernel routes the
/// declaration to (the shipped dialect is the `acts.ui.a2ui` package, whose
/// Irq run-as parks the act). The value is provider-native and rides
/// `tasks.node_data`; `${{ }}` templates in it resolve at request time
/// against the act's scope.
#[serde(default)]
pub ui: Option<JsonValue>,
```

- Location: `Step` in `crates/acts/src/model/step.rs`. `serde(default)`;
  `Workflow` builder gains `with_ui`.
- Persistence: `tasks.node_data` stores the declaration node (`NodeData` is
  derived from the model), so `ui` lands with the node row — **no store
  migration**.
- The kernel contract with the declaration is one key:
  `dataSource` (§2.5). Everything else is provider-native payload the kernel
  does not interpret. The provider itself is picked by the step's `uses`
  package id — the same id the provider registers under, so the package a
  client lists and the parser the declaration reaches are one registration
  (§3.1).

### 2.1 The a2ui declaration (provider-native, spec camelCase kept)

| Key | Type | Required | Default | Meaning |
| --- | --- | --- | --- | --- |
| `catalogId` | string | no | basic catalog (`https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json`) | component/function catalog id; the renderer picks its catalog by it |
| `sendDataModel` | bool | no | `true` | the client returns the surface dataModel with the decision submit (§6.3) |
| `theme` | object | no | — | catalog theme argument (e.g. `primaryColor`), passed through |
| `dataModel` | object | no | `{}` | initial surface data model; **string values support `${{ }}` templates**, evaluated against the act scope at `ui:fetch` (§2.3) |
| `components` | array | one of two | — | the A2UI flat adjacency list (§2.2) |
| `envelopes` | array | one of two | — | passthrough: author-written v1.0 envelope sequence (§2.4) |
| `dataSource` | object | no | `{}` | named URL sources: the engine fetches and merges them into the dataModel, lazy sources supported (§2.5). This subtree is **not** evaluated by the kernel — the provider templates it itself per request |

`components` and `envelopes` are mutually exclusive; neither present → a
`Config` error at render.

### 2.2 `components` rules (A2UI flat adjacency list)

- One **flat array**; components reference each other by `id`
  (`ComponentId`), never nested trees; containers reference children with
  `child` (single) / `children` (`ChildList`).
- Exactly one component with `id: "root"` must exist — the render root; the
  provider refuses otherwise.
- Display/input data always goes through **`@path` bindings** into the
  surface dataModel (`{ "@path": "/amount" }`), resolved by the client
  renderer at render/submit time; **never** inline flow data into component
  props — components are structure, data lives in `dataModel`.
- Interactive components (`Button` and friends) declare `action.event` (§6.1).
- The kernel does no catalog-schema validation (catalog-agnostic); the
  structural checklist is §4.2, component validity is the client renderer's
  job per `catalogId` (unknown components render as placeholders).

```yaml
      components:
        - { id: root, component: Column, children: [title, amount_text, remark, btns] }
        - { id: title, component: Text, text: "Expense approval" }
        - { id: amount_text, component: Text, data: { "@path": "/amount" } }
        - { id: remark, component: TextField, label: Remark, value: { "@path": "/remark" } }
        - { id: btns, component: Row, children: [btn_ok, btn_no] }
        - id: btn_ok
          component: Button
          variant: primary
          action: { event: { name: approve, context: { decision: approve, remark: { "@path": "/remark" } } } }
        - id: btn_no
          component: Button
          variant: secondary
          action: { event: { name: reject, context: { decision: reject, remark: { "@path": "/remark" } } } }
```

### 2.3 `dataModel` and templates

- Evaluation moment: at `ui:fetch` (not deploy, not act start) — the read
  sees the `$vars` of the request moment, and two requests for the same act
  can answer differently after the process vars moved.
- Evaluated: the parts of `dataModel` and `dataSource` (`url`/`headers`
  string values) matching `${{ … }}`; everything else passes through as-is
  (numbers/booleans/objects never enter the expression engine).
  `components`, `theme` and `catalogId` are not evaluated. `ui:data`'s
  `args` join the scope as the `args` namespace (§2.5, §3.2).
- Namespaces: the same act scope as `rules[].if`/`assign.owner` — the plain
  scope names (`${{ amount }}` reads the `amount` variable), `$assign.*`
  projections, snapshot variables (`$profile.*` via the existing
  fetch-on-miss, §5).
- Resource contract: evaluation rides the existing acts-expr budget
  (`design/expression.md`); no new capability surface.
- Failure semantics: a template that does not resolve fails the `ui:fetch`
  (`400`) — the act is unaffected and keeps waiting; no half-rendered
  envelope stream is emitted.

### 2.4 Passthrough `envelopes`

The author writes the v1.0 envelope array directly; the provider validates
each envelope structurally and emits it verbatim (no template evaluation):

```yaml
    ui:
      envelopes:
        - { version: "1.0", createSurface: { surfaceId: "{{surface}}", catalogId: "...", sendDataModel: true } }
        - { version: "1.0", updateComponents: { surfaceId: "{{surface}}", components: [...] } }
        - { version: "1.0", updateDataModel: { surfaceId: "{{surface}}", path: "/", value: { amount: 800 } } }
```

- Placeholders: `{{surface}}`/`{{pid}}`/`{{tid}}` substituted by the
  provider; `surfaceId` is `"{pid}/{tid}"` (process-wide unique, naturally
  idempotent to rebuild).
- The author's `version` is preserved (downgrade to v0.9 allowed); the
  simple form always emits `"1.0"`.

### 2.5 `dataSource`: URL sources and list/tree shapes

Named source declarations (provider-native key):

```yaml
    ui:
      dataSource:
        departments:                    # source name; a lazy ref is "ds:departments"
          url: "https://hr.example.com/api/org?uid=${{ actor }}"  # required, may carry templates
          method: GET                   # default GET
          headers: {}                   # default {}; values may carry templates
          timeoutMs: 5000               # default 5s, capped at 30s
          maxBytes: 1048576             # default 1 MiB
          path: "/org"                  # pointer the result lands at, default "/<name>"
          lazy: false                   # default false
        children:                       # cascading lazy source for a department tree
          url: "https://hr.example.com/api/org/children?parent=${{ args.parentId }}"
          lazy: true                    # fetched only when a component @calls it
        items:                          # expense lines, fetched with the render
          url: "https://erp.example.com/items?biz=${{ params.bizId }}"
          path: "/items"
```

**Fetcher and timing (two modes)**:

| Mode | Declaration | Timing | Channel |
| --- | --- | --- | --- |
| Static | `lazy: false` (default) | inside `ui:fetch`'s render pipeline: the provider evaluates each source, fetches, merges into **one** updateDataModel | none |
| Lazy | `lazy: true` | a component binds `{"@call": "ds:<name>"}`; the renderer's `callAgentFunction` maps to `ui:data` (§3.2.1) | request-reply |

Both modes fetch on the **engine side** (inside the plugin): egress
authority, credentials and the intranet boundary never move to the browser —
the UI still fetches nothing itself, matching the §5 data-plane principle.
The egress contract is `acts-package-http`'s: host allowlist
(`allowed_hosts`) + `allow_private_addresses` default `false` (private
addresses refused) + bounded redirects.

**Response → dataModel: verbatim placement, no reshaping.** The dataModel is
a JSON tree addressed by RFC 6901 JSON Pointer; the URL's JSON response is
written whole at `path`: arrays land as arrays, trees as nested objects. The
provider neither flattens nor trims; a non-JSON response (content-type
mismatch, over `maxBytes`, over `timeoutMs`) fails the fetch: static mode
fails the whole `ui:fetch` with `400` (no partial render stream), lazy mode
fails `ui:data` with `400`.

- **list**: components use the ChildList template form to fan out over data
  (v1.0 `ChildList` = id array **or** a `{componentId, path}` template
  object):

  ```yaml
        - { id: item_list, component: Column, children: { componentId: item_tpl, path: /items } }
        - { id: item_tpl, component: Row, children: [item_name, item_amount] }
        - { id: item_name, component: Text, text: { "@path": "name" } }     # relative to the entry
        - { id: item_amount, component: Text, data: { "@path": "amount" } }
  ```

  Inside a template item, `@path` resolves against **the current entry**
  (renderer semantics); `{"@call": "@index"}` yields the 0-based index
  (v1.0 `IndexSystemFunction`, with `offset`).
- **tree**: the basic catalog has no tree component; the data layer needs
  nothing (the tree sits in the dataModel as-is), rendering picks one of:
  1. **cascading pickers** (recommended, pure basic catalog): one
     `ChoicePicker` per level; the next level binds
     `{"@call": "ds:children"}` to lazily fetch the selected node's children
     (`args.parentId` = the parent's selected value); selections write back
     into the dataModel;
  2. **pre-flattening**: an earlier step (`acts.transform.set` or a custom
     package) flattens the tree into `[{level, id, label, parent}]`; the UI
     renders it as a list — data shape is the workflow's business, the UI
     stays basic catalog;
  3. **custom catalog**: the client catalog defines a `Tree` component that
     recurses over a ChildList template.

  The provider neither flattens nor trims trees (the contract stays
  data-in/data-out).
- **table**: no `Table` in the basic catalog; lay rows out with a ChildList
  template of Row/Column, or extend the client catalog (catalogs are
  pluggable, the envelope does not change).
- **selection round-trip**: `action.event.context`'s `@path` is a static
  pointer and cannot express "the currently selected item"; the a2ui way is
  to write the selection back into the dataModel — the picker binds
  `value: {"@path": "/selected/deptId"}`, the button context binds the same
  path, and the submit returns it with the outputs (§6.2). Row buttons do
  the same with the entry's fields (or `@index`) under `/selected`.

### 2.6 Stored declarations: the ui data store

A declaration can live inline on `Step.ui` (the compatible way) or be
stored and referenced: the ui package's params name one by id —
`{ "data": "expense-form" }` — and the provider loads it at request time.

- Storage: the engine's `ui_datas` collection (`data::UiData`,
  `Store::ui_data`) — the same single-store mechanism every collection
  shares (sled/sqlite/postgres/rocks/memory), the way the ACL keeps its
  users. A declaration is data, not a runnable package: its row
  (`UiData { id, name, desc, provider, rn, data }`) borrows none of the
  package shape (`run_as`, `schema`, version conflicts), and it lives
  beside the packages, not inside them. `provider` names the dialect the
  declaration belongs to — a provider refuses a row of another dialect.
- Resource: a stored declaration is a **model-class resource** — its `rn`
  scopes it like a model's. `ui:publish` accepts an optional `rn` (the
  caller's own resource scope must cover it, and so must the replaced
  row's), `ui:get`/`ui:rm` are bound by the row's `rn`; at `ui:fetch` the
  row answers only a run whose model `rn` the row's pattern covers (`None`
  claims no resource — any run; a run without an `rn` may reference only
  unrestricted rows). The decision schema derives under the same `rn`.
- Writing: rows enter through the `ui:publish` action (§3.2.2) — the
  same operation for the CLI, the web routes, NATS and an embedder holding
  the store; there is no side channel.
- Resolution: an explicit `data` id wins over an inline declaration; the
  declaration's `${{ }}` templates resolve against the act's scope exactly
  like an inline one's (§2.3), per request — a row rewritten in the store
  is live for the next `ui:fetch`. An id nothing stored answers is a `404`,
  as is a step with neither an id nor an inline declaration.

## 3. Kernel

### 3.1 Provider registry and trait

```rust
// crates/acts/src/ui.rs (feature-gated: `acts`' `ui` feature); Runtime
// holds `ui: Arc<UiRegistry>`
/// The kernel hands the raw pieces over — no interpretation.
pub struct UiSource {
    pub ui: Option<JsonValue>,   // the inline declaration (`Step.ui`), raw
    pub params: JsonValue,       // the step's package params, raw
}

#[derive(Clone, Debug)]
pub struct UiContext {
    pub pid: String, pub tid: String, pub nid: String, pub mid: String,
    pub name: String,                  // step name
    pub state: String,                 // the act's state word
    pub uses: Option<String>,          // the act's package = the provider name
    pub owner: Option<String>, pub assignee: Option<String>,
    pub inputs: Vars,                  // resolved scope data, private keys out
    pub source: UiSource,              // the raw ui source
    pub args: Vars,                    // the ui:data caller's args
}

#[async_trait::async_trait]
pub trait UiProvider: Send + Sync {
    /// The registration name — the step's `uses` id routes to it.
    fn name(&self) -> &str;
    /// The decision schema the raw ui source derives (`None` = no opinion).
    async fn schema(&self, source: &UiSource) -> Option<JsonValue> { None }
    /// The `ui:fetch` answer: render the raw source *and send* the
    /// envelope stream (`Engine::emit_ui`); the reply is metadata only.
    async fn fetch(&self, ctx: &UiContext) -> Result<JsonValue>;
    /// One lazy source's value; the caller's args ride `ctx.args`.
    async fn data(&self, ctx: &UiContext, source: &str) -> Result<JsonValue>;
    /// Terminal envelopes at the act's end; default empty.
    async fn close(&self, ctx: &UiContext) -> Result<Vec<JsonValue>> { Ok(vec![]) }
}
```

- The kernel is the gate and the router, nothing more: authentication, the
  snapshot/scope read (the context) and the routing. Everything
  dialect-shaped is the provider's — reading the source (a dialect that
  keeps declarations in its own store resolves its `data` param id itself),
  the `${{ }}` template resolution against the scope (`ctx.inputs`), the
  envelope stream, its emission. The kernel carries no parsing at all; the
  shipped provider (`acts-plugin-ui`) owns the templates and the wire
  shape, and sends through `Engine::emit_ui` (the delivery gates — the
  fetch-request gate and the per-subscriber resource gate — stay
  kernel-side and key on the message type only).
- Registration: `Engine::register_ui(provider)` (callable in `prepare`).
  Conflict rule as `register_var`: a second registration under a taken name
  is refused — the name is the registrant's identity.
- `UiRegistry` sits beside `SnapFetchRegistry` on the `Runtime`; its `Debug`
  prints the count only.
- Optionality: the module, the `ui:fetch`/`ui:data` actions, the registry
  and `Step.ui` are behind `acts`' `ui` feature (default on);
  `default-features = false` compiles an engine with no ui code at all.

### 3.2 Actions `ui:fetch` / `ui:data`: the wire

Both enter the existing action table (`actions::apply_as`); gRPC, NATS and
web already funnel every wire command into that one table, so an action
registered once is reachable from all three transports.

- Constants `ACTION_UI_FETCH: &str = "ui:fetch"`, `ACTION_UI_DATA: &str =
  "ui:data"` (`acl.rs`); both catalog as `read`.
- `ui:fetch` payload:

```json
{ "pid": "p01", "tid": "t_approve" }
```

- How a client calls (same action name everywhere):

| Channel | Call |
| --- | --- |
| gRPC (channel) | `Send { name: "ui:fetch", data: <payload JSON> }`; the reply `data` carries the response JSON |
| web (HTTP) | `POST /api/ui/fetch` (and `/api/ui/data`), body is the payload (`acts-plugin-web` routes, same thin wrapper as `/api/act/{action}`) |
| NATS | command message `name: "ui:fetch"` (the existing command surface) |

- `ui:fetch` reply (**metadata only** — the envelopes always flow on the
  `type: "ui"` subscription stream, §3.3: the message stream is the single
  authoritative render source, so multiple clients watching one act stay
  ordered and identical, and the requester gets no privileged copy):

```json
{ "provider": "acts.ui.a2ui", "surfaceId": "p01/t_approve", "envelopes": 3 }
```

- Processing (kernel side; plugins never touch storage):
  1. **task-level authorization** (§3.2's gate): an explicit grant on the
     action, or being the act's owner / active delegatee — the global grant
     check alone would wrongly refuse an owner without grants, so `ui:*` is
     exempted from `acl::check_action` and gates itself;
  2. read the task row's `node_data` → `Step.ui`; a step with no `ui` →
     `404`, a step with no `uses` → `404`;
  3. resolve `${{ }}` across the declaration (`dataSource` untouched), build
     the `UiContext`;
  4. find the provider registered under the step's `uses` id; missing →
     `404`;
  5. `render()` → wrap each envelope as a `type: "ui"` message, emit;
     reply with the metadata.
- Error codes:

| Status | Condition |
| --- | --- |
| 403 | neither a task relation nor an explicit grant |
| 404 | task/process not found, no `ui` declared, no `uses`, or no provider under that id |
| 409 | the act already settled (the client re-reads the act instead of retrying the render) |
| 400 | declaration invalid (no components/envelopes, root missing, template unresolved, data-source fetch failed — the provider decides) |

- Idempotence: repeated `ui:fetch` for the same (pid, tid) is allowed
  (refresh); the envelope sequence must be replayable by the provider (the
  a2ui simple form starts with `createSurface`, which resets an existing
  surface in the example renderer; passthrough is the author's guarantee).

#### 3.2.1 Lazy fetch `ui:data`

When the renderer sends v1.0 `callAgentFunction` for a
`{"@call": "ds:<name>"}` binding, the client maps it to this action:

- payload: `{ "pid": "…", "tid": "…", "source": "departments", "args": { … } }`;
  `args` join the scope as the `args` namespace, the source's
  `url`/`headers` read them via `${{ args.parentId }}` (§2.5).
- reply: `{ "value": <the source URL's JSON response> }` — the explicit
  exception to "envelopes only on the subscription stream" (§3.2): A2UI's
  `callAgentFunction` / `agentFunctionResponse` is a request-reply pair by
  spec, the value is written back into the binding path by the renderer,
  and the official renderer SDKs work exactly this way; a subscription-only
  reply would break them.
- errors: 403 as `ui:fetch`; 404 task/declaration/source name unknown
  (including a non-`ds:` `@call` — those are client-local and never reach
  the engine); 400 invalid source declaration or failed fetch
  (timeout/`maxBytes`/non-JSON).
- budget: each fetch is bounded by the source's `timeoutMs`/`maxBytes`;
  egress contract as §2.5; concurrency shares the existing package effect
  capacity.

#### 3.2.2 The ui data store wire: `ui:publish` / `ui:get` / `ui:rm`

Stored declarations are managed over the same action table every transport
funnels into (gRPC `Send`, the web routes `/ui/publish` `/ui/get` `/ui/rm`
behind `require_auth`, NATS commands, the CLI's `ui publish|get|rm`):

```json
{ "id": "expense-form", "name": "expense form", "desc": "…", "rn": "orders:*",
  "declaration": { "components": [ … ] } }
```

- `ui:publish` (catalog `deploy`, the grant class of `pack:publish`) stores
  or replaces the row; the reply is `{ "id": …, "stored": true }`. The `rn`
  a caller claims must be within the caller's own resource scope, and so
  must the `rn` of the row it replaces — the same rule a model deploy
  answers to.
- `ui:get` (`read`) answers `{ "id", "name", "desc", "rn", "declaration" }`
  for a row whose `rn` the caller covers, `404` otherwise.
- `ui:rm` (`deploy`) removes one row, bound by its `rn`; the reply carries
  whether a row went away.
- All three run through [`crate::ui::UiAccess`] over the engine's
  `ui_datas` collection (`data::UiData`) — the storage is the engine's,
  the dialect is named per row (`provider`), and the resource is bound per
  row (`rn`). A kernel built without the `ui` feature refuses every `ui:*`
  action with an explicit "not built with the ui feature" answer — never a
  bare denial.

### 3.3 Message vocabulary: `type: "ui"`

`doc/design/message.md`'s vocabulary gains one row:

| type | meaning |
| --- | --- |
| `ui` | UI render stream: one message carries one provider envelope (`inputs.a2ui`, `inputs.options` with `pid`/`tid` for subscription filtering) |

The simple sequence for §2.1/§2.2 renders as:

```json
{"id":"ui-9f2","type":"ui","name":"render","state":"created",
 "pid":"p01","tid":"t_approve","nid":"approve","mid":"expense",
 "inputs":{
   "provider":"acts.ui.a2ui","surfaceId":"p01/t_approve",
   "a2ui":{"version":"1.0","createSurface":{"surfaceId":"p01/t_approve",
           "catalogId":"https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
           "sendDataModel":true}},
   "options":{"pid":"p01","tid":"t_approve"}}}
```

```json
{"id":"ui-9f3","type":"ui","state":"created","pid":"p01","tid":"t_approve",
 "inputs":{"provider":"acts.ui.a2ui","surfaceId":"p01/t_approve",
   "a2ui":{"version":"1.0","updateComponents":{"surfaceId":"p01/t_approve",
           "components":[{"id":"root","component":"Column","children":["title","amount_text","remark","btns"]}, …]}},
   "options":{"pid":"p01","tid":"t_approve"}}}
```

```json
{"id":"ui-9f4","type":"ui","state":"created","pid":"p01","tid":"t_approve",
 "inputs":{"provider":"acts.ui.a2ui","surfaceId":"p01/t_approve",
   "a2ui":{"version":"1.0","updateDataModel":{"surfaceId":"p01/t_approve","path":"/",
           "value":{"amount":800,"actor":"101","remark":""}}},
   "options":{"pid":"p01","tid":"t_approve"}}}
```

- `inputs.options` carries `pid`/`tid`: `ChannelOptions.options`' custom
  glob matches exactly this map (`channel.rs::is_match`), so a client
  subscribes precisely with `type=ui` + `options={pid,tid}`.
- One envelope per message; the emitter delivers per channel in order,
  satisfying A2UI's **ordered stream** requirement (createSurface before
  update).
- `state`: `created` (render stream) and `completed` (terminal close), both
  existing enum variants — no new variants.
- Delivery rides `emit_req` (the broadcast path, same pipe as `req`
  messages): **no delivery rows, no lifecycle accounting** — `ui` is a
  transient render payload outside the ack/redelivery system; subscriptions
  are advised `ack=false`. The user-ACL fetch-request gate admits `type:
  "ui"` up front (the render was already admitted by `ui:fetch`'s
  task-level check and the message names no provider), and the
  resource gate then decides **per subscriber** from the message's
  `rn`/owner/assignee: the act's people and subjects holding the run's
  resource grant receive the envelopes; a subscriber the run's resource
  policy does not admit is withheld. A render is a read of its run, never a
  broadcast around the ACL.
- Request/receipt separation: the `ui:fetch` reply only confirms "N
  envelopes emitted"; the client reads the entities from its subscription.
  A plain HTTP client without a subscription gets nothing to render — by
  design, the render plane requires a subscription.

### 3.4 Lifecycle

- Render: triggered only by `ui:fetch` (the requirement is per pid/tid
  request; auto-push is a §7 follow-up).
- Close: the plugin self-subscribes to the act's terminal `step` messages
  (checking `node_data.ui` for a declaration), calls the provider's
  `close()` and emits `type: ui` with `state: completed` (a2ui =
  `deleteSurface`) through `Engine::emit_ui` — the kernel grows no
  lifecycle hook.

## 4. Plugin `plugins/acts-plugin-ui`

Crate `acts-plugin-ui` (depends on `acts` + `serde` + `async-trait` +
workspace `reqwest` for the data-source fetches; the egress guard is the
same contract as `acts-package-http`). No listener, no tasks:

`prepare`: `engine.register_ui(A2uiProvider)` (registration name = package
id) + `engine.add_package::<A2uiPackage>()` (publishes the `acts.ui.a2ui`
catalog entry — package id = provider registration name = the `uses` id a
declaring step runs under, whose `run_as: Irq` parks the act); `start`: none.

### 4.1 `render` conversion rules

- Simple (has `components`), in order:
  1. `createSurface { surfaceId, catalogId?, theme?, sendDataModel }`
  2. `updateComponents { surfaceId, components }`
  3. `updateDataModel { surfaceId, path: "/", value: <resolved dataModel +
     every non-lazy `dataSource` fetch landed at its `path`> }` (omitted
     when the whole value is empty)

  Non-lazy sources are fetched inside the render pipeline (§2.5); any
  failure fails the whole `ui:fetch` with `400`, no partial stream.
- Passthrough (has `envelopes`): validate + substitute placeholders, emit
  verbatim.
- Version: the simple form always emits `version: "1.0"`.

### 4.2 Structural checklist (catalog-agnostic)

| Check | Refused as |
| --- | --- |
| each envelope is a single-key object with key ∈ {createSurface, updateComponents, updateDataModel, deleteSurface} | 400 |
| `version` present (passthrough); the simple form fills `"1.0"` | 400 |
| `createSurface`/`updateComponents`/`updateDataModel` carry a non-empty `surfaceId` | 400 |
| simple `components` has exactly one `id: "root"` | 400 |
| `components` is an empty array / `child`·`children` reference non-string ids | 400 |

No component schema/theme validation: the renderer validates against its
`catalogId` and renders unknown components as placeholders (A2UI's
progressive rendering semantics).

## 5. Data sources

UI data has three layers with these boundaries:

```mermaid
flowchart LR
    subgraph engine["engine (kernel + plugin)"]
        V["$vars / params (act scope)"]
        S["snapshot vars $profile.* (fetch-on-miss)"]
        A["$assign.* (task projection)"]
        U["dataSource.url (HTTP, egress contract as the http package)"]
        E["template evaluation (acts-expr, budgeted)"]
        F["fetch: non-lazy with render / lazy via ui:data"]
        V --> E
        S --> E
        A --> E
        E --> F
        U --> F
    end
    F -- "landed at path (verbatim, no reshaping)" --> DM["surface dataModel (JSON tree)"]
    DM -- "@path / ChildList templates" --> R["components (Text / ChoicePicker / list templates / action.context)"]
    R -- "action.context round-trip (selections written back to /selected)" --> DM2["decision outputs"]
    DM2 --> E2["engine: act:complete writes the process vars"]
```

1. **Static snapshot (kernel → dataModel)**: `ui.dataModel`'s `${{ }}`
   evaluates at `ui:fetch` against the act scope (§2.3); the resolved value
   is the surface's initial dataModel.
2. **URL sources (plugin → dataModel)**: named `ui.dataSource` entries,
   fetched engine-side (egress contract as `acts-package-http`: host
   allowlist + private addresses refused by default + bounded redirects);
   the JSON response lands verbatim at `path`; non-lazy fetches ride the
   render, lazy ones go per `ui:data` (§2.5).
3. **Runtime bindings (dataModel → components)**: components bind the
   dataModel with `{"@path": "/…"}` (A2UI Dynamic* semantics, including
   `FunctionCall`); the renderer resolves them locally; lists fan out with
   ChildList templates (§2.5); user input in the form writes back into the
   dataModel — the client holds the freshest state.
4. **Engine-side external data**: snapshot variables (`$profile.*`) join
   the evaluation through the existing `snap` fetch-on-miss
   (`design/scope-context-and-snap-fetch.md`) — the engine fetches before
   they participate; the UI never fetches business data itself.
5. **Refresh**: data is a request-time snapshot; when the process vars or
   the task projection move (reassignment/delegation sends `assignment`),
   the client re-fetches (`ui:fetch` is idempotent, the surface rebuilds).
   The server does **not** push `updateDataModel` on its own (a later
   extension, §7).

## 6. Action round-trip

### 6.1 Model-side declaration

Interactive components declare `action.event` (native A2UI shape):

```yaml
        action:
          event:
            name: approve            # action name, author's choice
            userMessage: "approved"  # optional, renderer-side human description
            context:                 # keys returned on submit; values may bind @path
              decision: approve
              remark: { "@path": "/remark" }
```

On click the renderer resolves every binding in `context` and produces the
v1.0 `action` message: `{ name, surfaceId, sourceComponentId, timestamp,
context, userMessage? }`.

### 6.2 The client mapping table (the only engine contract point)

The renderer's `action` does not enter the engine directly; the client
translates it through a configurable mapping table onto the existing
`act:*`/`ui:*` actions (the kernel's task-level gate applies there):

| `action.name` | Client mapping | Meaning |
| --- | --- | --- |
| model-author's choice (`approve`/`reject`/`submit`…) | `act:complete { pid, tid, outputs: context + dataModel? }` | decision default: context becomes outputs; with `sendDataModel: true` the dataModel merges under outputs' `dataModel` key |
| bound `{"@call": "ds:<name>"}` (renderer sends `callAgentFunction`) | `ui:data { pid, tid, source: <name>, args }` | lazy fetch: the reply `value` is written back into the binding path (§2.5, §3.2.1) |
| `back` / `abort` / `error` / `cancel` | `act:back` / `act:abort` / `act:error` / `act:cancel` | flow-control buttons, payload as above (outputs: context) |
| `refresh` | `ui:fetch { pid, tid }` | rebuild the surface (idempotent) |
| anything else | client-local | pure UI interaction (expand, paging) never reaches the engine |

An `action.name` the client does not map produces no engine request. The
examples ship exactly this table; a production client may differ (e.g.
`reject → act:error`). **The plugin imposes no action-name convention** —
conventions live in `context` (the examples' `decision` key) and are
consumed by the model author and the decision logic (`next`/`switch`
guards).

### 6.3 The `sendDataModel` contract

A2UI returns the dataModel through transport metadata
(`a2uiRendererDataModel`); none of acts' three transports has a
per-request metadata slot, so the contract is: with `sendDataModel: true`,
the client puts the surface's current dataModel into the decision payload
(`outputs.dataModel`). The server does not interpret it — it is an ordinary
process variable stored with the outputs, readable by later steps (form
intermediate states, un-submitted fields, …).

### 6.4 Permissions

The kernel's task-level `act:*` check is the only decision gate: a decision
request translated from a renderer action must still come from the
owner/assignee/delegatee (or an explicitly granted caller); after a
reassignment/delegation the original owner's submit is refused, and the
client re-fetches the UI on the `assignment` message. `ui:fetch`/`ui:data`
sit behind the same gate (§3.2).

### 6.5 The submitted-data guarantee

What the renderer submits is validated in layers; the last one is the
guarantee.

1. **Client checks (UX)**: the basic catalog's `Checkable` components
   (`TextField`, `ChoicePicker`, `CheckBox`) declare `@checks`
   (`required`/`regex`/`length`/`numeric`/`email`); a renderer that wires
   the catalog's validation functions evaluates them reactively and shows
   the errors while the user types. Advisory — the server cannot trust it.
2. **Kernel decision schema (the guarantee)**: the layout is the contract.
   Before a decision lands, the kernel asks the parked act's provider for
   the JSON Schema its declaration derives
   ([`UiProvider::schema`]) and validates the payload; a violating
   decision is refused (`400`) before anything durable exists and the act
   keeps waiting, so the submitter corrects the form and resubmits. The
   a2ui provider derives it mechanically: every button's
   `action.event.context` names a submitted key —
   - a literal value (the model author's constant, e.g.
     `decision: approve`) becomes an enum of the distinct literals bound to
     that key across the surface's buttons (`approve | reject`),
   - a `@path` into a `ChoicePicker`'s value binding becomes the picker's
     option values as the single-select string list,
   - a `@path` into a `TextField` becomes `number` for the `number`
     variant, `string` otherwise,
   - a key bound by every button is `required`; a key bound by no button
     is client-local and rejected; `sendDataModel: true` declares the
     optional `dataModel` key.
   A passthrough declaration (`envelopes`) derives no schema — the author's
   own envelopes carry no derivable form.
3. **Workflow guards (coarse)**: the route's branch predicates and the
   record steps see exactly what was accepted, so anything that slips
   through shapes the run visibly instead of silently.

The enforcement is generic: the kernel only asks the provider registered
under the act's `uses` ([`crate::ui::UiRegistry`]) — any dialect that can
derive a schema from its declaration gets the same guarantee, and a
provider without an opinion changes nothing.

## 7. Risks and decisions

| Item | Decision / mitigation |
| --- | --- |
| A2UI version | pinned to **v1.0**; passthrough keeps the author's `version` for a v0.9 downgrade |
| ack-channel redelivery replaying `createSurface` | `type=ui` is advised `ack=false`; the example renderer resets a surface when `createSurface` targets an existing one (idempotent replay) |
| `surfaceId` collision | `"{pid}/{tid}"` by convention, process-wide unique; container fan-out gives every item act its own tid |
| double delivery (subscription + fetch reply) | the fetch reply is metadata only; envelopes ride the subscription — the render plane requires a subscription, ordering stays consistent across clients (§3.2) |
| template injection | evaluation covers only `dataModel` and `dataSource` (`url`/`headers`) string values, only the act scope, on the acts-expr budget; expressions have no network/disk I/O (expression.md resource contract); network access happens only in the engine-side dataSource fetch |
| multiple UI dialects | the step's `uses` package routes (`acts.ui.a2ui` shipped); the kernel knows nothing of a2ui details; other dialects enter through the same `UiProvider` trait |
| dataSource egress (SSRF) | engine-side fetches reuse the `acts-package-http` contract: `allowed_hosts` allowlist + `allow_private_addresses=false` refusing private addresses by default + bounded redirects; `timeoutMs`/`maxBytes` default 5s/1 MiB |
| `ui:data` replying with a value (exception to §3.2) | A2UI `callAgentFunction`/`agentFunctionResponse` is a request-reply pair and the official renderer SDKs depend on it; a subscription-only reply breaks them |
| server-initiated refresh (`updateDataModel` push) | not in this iteration; `refresh` + client re-fetch covers it. If needed later, the provider trait grows a `refresh()` event source; the message shapes stay unchanged |
| auto-push (emit the UI at act creation, before any request) | not in this iteration (the requirement is per pid/tid request); if needed, a `ui.auto: true` declaration key triggers the same render pipeline on the act-start path |

## 8. Examples

### 8.1 `examples/plugins/a2ui` — terminal

Crate `acts-example-plugin-a2ui`:

- `model.yml`: the same two-act asset flow the a2ui-web example drives —
  `submit` (ChoicePicker asset type, number TextField amount, longText
  TextField description, a Submit button whose context binds the three
  dataModel paths) + `approve` (the submitted content shown from `${{ ... }}`
  templates resolved at `ui:fetch` time, a remark TextField,
  Approve/Reject buttons whose context carries `decision`), routed on
  `outputs.decision` into an `outcome` var. The model declares no
  `dataSource`, so the plugin needs no egress posture.
- `main.rs`: one process, three roles (the in-proc channel path):
  1. `Engine::builder().add_plugin(&UiPlugin::new()).start()`, deploy, start
     a run;
  2. a channel client subscribes `type=step` (the parked act), calls
     `ui:fetch`, subscribes `type=ui`, and a built-in terminal renderer
     consumes the envelope stream:
     - a v1.0 envelope interpreter: flat adjacency list → component tree,
       `@path` bindings onto the dataModel, unknown components as
       placeholder boxes;
     - a basic catalog subset: `Column/Row/Card/Text/TextField/
       ChoicePicker/Button`; the picker's options render as numbered
       entries whose selection writes the single-element list back into the
       bound data-model path;
     - `createSurface` onto an existing surface resets it (idempotent
       replay);
  3. decisions go out per §6.2: `submit`/`approve`/`reject` →
     `act:complete` (outputs with the action context + `dataModel`,
     `approve`/`reject` adding `decision`); `deleteSurface` clears the
     view.

### 8.2 `examples/plugins/a2ui-web` — browser over SSE

Crate `acts-example-plugin-a2ui-web`, two bins = two roles:

- `a2ui-web-server` (the engine): gRPC plugin (127.0.0.1:10080) + **one
  acts account** `a2ui` (`a2ui-pass`, `@read` + `@execute` + `msg:unsub`,
  resource pattern `acts:form:*`); deploys `m-a2ui` and `m-a2ui-wizard` and
  idles — runs start from the web page. Both models assign their human acts
  to `a2ui`; the UI plugin runs with the demo's loopback data-source posture
  (`allowed_hosts = 127.0.0.1`, `allow_private_addresses`).
- `a2ui-web` (the customer web server, 127.0.0.1:9900): owns the page's
  **web users** (`alice`, `bob`) and opens one `acts-channel` session per
  browser login as the `a2ui` service account:
  - **static**: serves the vite build in `web/dist` as the fallback of
    everything that is not `/api/*` or `/events` (`tower-http` `ServeDir`);
  - **auth/catalog**: `/api/login` (web user table), `/api/logout`,
    `/api/models` (`model:ls` + the web user's model allowlist; every row
    carries the model's `rn`) and `/api/start` (an allowed model →
    `proc:start`, seeding `applicant` = web user and `a2ui_session` = the
    login);
  - **inbound**: routes `type=step` (act parked), `type=ui` (envelope) and
    the settle notices over SSE `/events?session=…`, scoped to the runs
    that login started — the parked act's message carries `a2ui_session`
    back, so another tab or web user never sees or drives the run;
  - **outbound**: `/api/agent` maps every renderer action onto `act:complete`
    with the action context as outputs (`approve`/`reject` add `decision`);
    `refresh` → `ui:fetch`. The action's `surfaceId` (`{pid}/{tid}`) routes
    it to its own parked act, so several runs may be active;
  - **data sources**: `/api/data/profile` and `/api/data/limits` are the
    wizard's `dataSource` feeds — the **engine** fetches them while
    rendering, with the web user's `applicant` value in the profile URL.

The asset model (`m-a2ui`) is a two-act flow: **submit** (ChoicePicker
asset type, number TextField amount, longText TextField description, a
Submit button whose context binds the three dataModel paths) and
**approve** (the submitted content and the web user shown from
`${{ ... }}` templates resolved at `ui:fetch` time, a remark TextField,
Approve/Reject buttons whose context carries `decision`), routed on
`outputs.decision` into an `outcome` var. The wizard (`m-a2ui-wizard`)
adds the `dataSource` path: **details** fetches `profile` (templated with
`${{ applicant }}`) and `limits`, merges them into the surface data model
at `/profile` and `/limits`, and submits a department (`OPS`/`ENG`/`HR`
ChoicePicker), amount and description; **review** shows the submitted
values and takes a budget code through an `OPS`/`ENG` ChoicePicker (the
derived decision schema admits only those values); **gate** then
auto-approves orders under 5000 (the `auto` branch records
`decision = auto` and settles without a parked act) and parks the manual
approval act at 5000+, whose remark/decision route records the outcome.
The approval remark declares A2UI's `@checks` `required` function; the
provider mirrors that check into the derived schema (`minLength: 1`), so
the renderer shows the error and the engine refuses an empty remark.

`web/` is a vite + React + TypeScript workspace managed with **bun**
(`bun install`, `bun run build` → `web/dist`, `bun run dev` with `/api` +
`/events` proxied to the customer server). The page starts on a login card,
then shows the web user's model catalog (Start per allowed model) around the
parked acts' rendered surfaces. It mounts the official `@a2ui/react`
renderer, but not its stock basic-catalog web components:
`web/src/a2ui/catalog.tsx` takes the basic catalog's **component APIs**
(`TextApi`, `TextFieldApi`, `ChoicePickerApi`, `ButtonApi`, `CardApi`,
`RowApi`, `ColumnApi` — so the declarations still validate against the
v1.0 schema unchanged) and implements each with **shadcn/ui** primitives
(`Button`, `Card`, `Input`, `Textarea`, `Label`) under tailwind v4. The
catalog claims the basic catalog's id — the `catalogId` the provider puts
on every `createSurface` — so the envelope stream needs no change to render
through shadcn. The protocol contract with the server is unchanged: SSE
envelopes in, `{version: "1.0", action}` wire messages out. The page chrome
(login card, model catalog, phase badge, event log) is shadcn/ui as well.

## 9. Tests and acceptance

| Scenario | Expected |
| --- | --- |
| model serde | `ui` parses/serializes round-trip; the key absent by default stays clean |
| provider registration | a taken name is refused; `ui:fetch` routes to the step's `uses` provider |
| `ui:fetch` three transports | gRPC `Send`, web `POST /api/ui/fetch`, NATS command all reach the same action, identical metadata |
| `ui:fetch` authorization/state | non owner/assignee without a grant 403; no task / no declaration / no provider 404; settled act 409 |
| a2ui simple | emitted sequence = createSurface → updateComponents → updateDataModel, `version:"1.0"`, surfaceId=`{pid}/{tid}` |
| decision schema | a decision payload off the derived layout (unknown key, decision literal outside the buttons' enum) is refused `400` before anything durable; the act stays parked and a conforming payload completes it |
| a2ui passthrough | placeholders substituted; the §4.2 checklist refuses item by item |
| templates | `dataModel`'s `${{ amount }}` evaluates at request time against the then-current scope; an unresolvable template → 400, act unaffected |
| dataSource static | render-time fetches land at `path` in the dataModel; timeout/size/non-JSON → `ui:fetch` 400, no render stream emitted |
| dataSource lazy | component `@call ds:*` → `ui:data`; `args` reach `${{ args.* }}`; unknown source 404; the reply `value` lands in the binding path |
| egress | private addresses refused by default; `allowed_hosts` honored; `timeoutMs`/`maxBytes` caps honored |
| list/tree | a ChildList template fans out over `/items`, template `@path` relative to the entry, `@index` for the position; trees land verbatim, cascading picker or pre-flattening renders them |
| subscription filter | `options={"pid":"p*","tid":"t1"}` receives exactly the matching `type=ui` |
| terminal | after the act completes, `state=completed` `deleteSurface` arrives |
| emitter gate | a scoped subject receives the `type: "ui"` envelopes of a `ui:fetch` it was authorized for; a subject without the run's `rn` grant (and not the act's person) is withheld |
| e2e | engine + acts-plugin-ui + channel client: render → interact → `act:complete` (outputs with context+dataModel) → the workflow routes on `decision` and completes; the a2ui-web demo additionally proves the built page in a browser (two-step submit → approve flow over SSE) |

Regression gates: the AGENTS.md four gates (clippy/fmt/deny/audit) plus the
per-crate suites (`acts` lib/doc, `acts-plugin-*`, `acts-channel`,
`acts-server`, …) for every crate the change touches.
