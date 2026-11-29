# a2ui web example — login-scoped models, the engine's `ui` stream over SSE

Two processes, two roles:

```
acts engine (a2ui-web-server)               customer web server (a2ui-web)
  engine + gRPC plugin (10080)                 web users: alice, bob
  one acts account: a2ui                ◄────  login (per web user)
  models: m-a2ui, m-a2ui-wizard                model catalog (/api/models)
        ▲ ui:fetch / act:*                     data sources (/api/data/*)
        └───────────────────────────────────  browser (@a2ui/react page)
```

1. **engine** — `cargo run --bin a2ui-web-server`: engine + `acts-plugin-grpc`
   (127.0.0.1:10080) and **one acts account** `a2ui` / `a2ui-pass`, granted
   `@read`, `@execute`, `msg:unsub` and scoped to `acts:form:*`. It deploys
   two models, both assigning their human acts to `a2ui`; runs are started
   from the web page. The UI plugin runs with the loopback egress posture the
   data-source demo needs (`allow_private_addresses`, host `127.0.0.1`).
2. **customer web server** — `cargo run --bin a2ui-web` (127.0.0.1:9900):
   - the page's **own users** (`alice`/`alice-pass`, `bob`/`bob-pass`) are
     authenticated by this server. Each browser login opens one engine
     channel **as the `a2ui` service account**; acts sees one principal, the
     web server owns the user distinction.
   - `GET /api/models?session=…` lists the deployed models and marks the ones
     the web user may start (a per-user model allowlist in `web.rs`);
     `POST /api/start` enforces the same list, seeding the web user as
     `applicant` (template data) and the session id as `a2ui_session`.
   - `GET /events?session=…` streams the acts that **this login** started:
     every `type=ui` message's `inputs.a2ui` envelope, the act-parking
     notices and the settle outputs. The session marker keeps a second tab
     (or another web user) from seeing or driving the first tab's run.
   - `POST /api/agent` maps the renderer's actions back: every action
     completes the parked act with the action context as outputs
     (`approve`/`reject` add `decision`), `refresh` → `ui:fetch`. The
     surface id (`{pid}/{tid}`) routes a decision to its own act, so several
     runs may be parked at once.
   - `POST /api/logout` unsubscribes and revokes the session.
   - `/api/data/profile` and `/api/data/limits` are the wizard's data-source
     feeds: the **engine fetches them** (never the browser) while rendering,
     with the web user's `applicant` value templated into the profile URL.
   - serves the static page (the vite build in `web/dist`) as the fallback of
     everything that is not `/api/*` or `/events`.

## The flows

`model.yml` — the two-act asset flow (web user alice starts it):

1. **submit** — the applicant picks an asset type (ChoicePicker), types the
   amount and a description, and presses Submit. The action context binds the
   three data-model paths; the server turns it into `act:complete { pid, tid,
   outputs }` and the outputs become process vars.
2. **approve** — the approval act reads the submitted content and the
   `applicant` web user through `${{ ... }}` templates resolved at
   `ui:fetch` time, adds a remark, and presses Approve/Reject;
   `outputs.decision` drives the model's route.

`model-wizard.yml` — the data-source-backed order wizard (web user bob
starts it):

1. **details** — `dataSource.profile` fetches
   `http://127.0.0.1:9900/api/data/profile?user=${{ applicant }}` and
   `dataSource.limits` fetches `/api/data/limits`; the provider merges both
   into the surface data model at `/profile` and `/limits`, and the step
   renders the web user's name/e-mail and the policy hint through `@path`
   bindings. The form picks a department (`OPS`/`ENG`/`HR` chips), an
   amount and a description.
2. **review** — the submitted values are shown through `${{ … }}`
   templates; the budget code is a ChoicePicker with `OPS`/`ENG` options, so
   the derived decision schema refuses any other value before the decision
   is stored.
3. **gate** — the model decides by amount: **under 5000** the `auto` branch
   records `decision = auto` and the outcome directly and the run settles
   without a parked act; **5000 and up** the `manual` branch parks the
   approval act, which sees the order, takes a remark and accepts/rejects;
   its route records the outcome.

The approval remark is declared with A2UI's `@checks` mixin
(`@call: required`), so the renderer shows the validation error and the
engine's derived decision schema rejects an empty remark (`minLength: 1`)
before the decision is stored. The page registers the basic catalog's
functions (`BASIC_FUNCTIONS`) so the check evaluates client-side.

String inputs (the applicant, department, description, remark) are kept as
strings even when they look numeric — the decision validator decodes each
key by the schema's declared type and writes string fields into the scope
as JSON text, so `remark: "123"` stays the string `"123"` for later steps
and the run's outputs, not the number `123`.

The data-source contract is the UI plugin's: hosts are allowlisted and
private addresses are refused unless explicitly allowed. This demo runs the
engine with `allow_private_addresses` and `allowed_hosts = 127.0.0.1` for the
web server's loopback feed — a demo posture, not a deployment default.

## The page is a vite build, the components are shadcn/ui

The page starts on a **login card** (demo accounts are listed there). After
sign-in it fetches the model catalog, shows a Start button per model (dimmed
when the web user's allowlist does not cover it), opens the session's SSE
stream, and renders each parked act with the official `@a2ui/react` renderer.

`web/` is a vite + React + TypeScript workspace managed with bun:

```sh
cd examples/plugins/a2ui-web/web
bun install
bun run build     # -> web/dist, served by the a2ui-web server
bun run dev       # vite dev server, /api + /events proxied to 127.0.0.1:9900
```

The renderer runs over a **shadcn/ui-backed catalog** rather than the stock
basic-catalog components: `web/src/a2ui/catalog.tsx` takes the basic
catalog's component APIs (`TextApi`, `TextFieldApi`, `ChoicePickerApi`,
`ButtonApi`, `CardApi`, `RowApi`, `ColumnApi` — so declarations validate
against the v1.0 schema unchanged) and implements each one with shadcn/ui
primitives (`Button`, `Card`, `Input`, `Textarea`, `Label`) under tailwind v4:

```tsx
export const shadcnCatalog = new Catalog(SHADCN_CATALOG_ID, "1.0", [
  ShadcnText, ShadcnTextField, ShadcnChoicePicker,
  ShadcnButton, ShadcnCard, ShadcnColumn, ShadcnRow,
]);

const processor = new MessageProcessor([shadcnCatalog], (action) => sendToAgent({ version: "1.0", action }));
await processor.processMessagesAsync(envelope);   // inbound: one wire envelope
<A2uiSurface surface={surface} />                 // the shadcn-rendered surface
```

The catalog claims the basic catalog's id — the `catalogId` the engine's
provider puts on every `createSurface` — so the envelope stream needs no
changes to render through shadcn. The protocol contract with the server does
not change either: SSE envelopes in, `{version: "1.0", action}` wire messages
out.

One caveat: vite's dev server cannot proxy the engine gRPC — it always talks
to the customer web server, which is the only component that speaks the
client-channel protocol.
