# a2ui web example — the engine's `ui` stream to a customer web server, then SSE

Two processes, two roles:

```
acts engine (a2ui-web-server)            customer web server (a2ui-web)
  engine + gRPC plugin                     gRPC client: login + OnMessage
  model deployed (m-a2ui)        ──────►   re-broadcasts step/ui/done
        ▲ actions                          over SSE /events
        └──── ui:fetch / act:* ◄───── browser (@a2ui/react + shadcn/ui page)
```

1. **engine** — `cargo run --bin a2ui-web-server`: engine + `acts-plugin-grpc`
   (127.0.0.1:10080) and the `alice` account (`alice-pass`, granted `@read` +
   `@execute`) the web server logs in as. It only deploys the model — runs are
   started from the web UI.
2. **customer web server** — `cargo run --bin a2ui-web` (127.0.0.1:9900):
   logs in over gRPC, subscribes to the engine's message stream, and
   - serves the static page (the vite build in `web/dist`) as the fallback of
     everything that is not `/api/*` or `/events`;
   - fans the render stream out over SSE (`/events`): every `type=ui`
     message's `inputs.a2ui` envelope, plus the act-parking and settle
     notices;
   - maps the renderer's actions back (`/api/agent`): `submit` (step 1's
     form) and `approve`/`reject` (step 2's decision) → `act:complete` with
     the action context as outputs (`approve`/`reject` add `decision`),
     `refresh` → `ui:fetch`.

## The flow

The model (`model.yml`) is a two-act asset flow:

1. **submit** — the applicant picks an asset type (ChoicePicker), types the
   amount and a description, and presses Submit. The action context binds the
   three data-model paths, and the mapping above turns it into
   `act:complete { pid, tid, outputs }` — the outputs become process vars.
2. **approve** — the approver's act reads the submitted content through
   `${{ ... }} templates (plain scope names)` templates resolved at `ui:fetch` time, adds a remark, and
   presses Approve/Reject; `outputs.decision` drives the model's route.

## The page is a vite build, the components are shadcn/ui

`web/` is a vite + React + TypeScript workspace managed with bun:

```sh
cd examples/plugins/a2ui-web/web
bun install
bun run build     # -> web/dist, served by the a2ui-web server
bun run dev       # vite dev server, /api + /events proxied to 127.0.0.1:9900
```

The page mounts the official `@a2ui/react` renderer, but **not** its stock
basic-catalog components: `web/src/a2ui/catalog.tsx` takes the basic catalog's
component APIs (`TextApi`, `TextFieldApi`, `ChoicePickerApi`, `ButtonApi`,
`CardApi`, `RowApi`, `ColumnApi` — so declarations validate against the v1.0
schema unchanged) and implements each one with shadcn/ui primitives
(`Button`, `Card`, `Input`, `Textarea`, `Label`) under tailwind v4:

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
