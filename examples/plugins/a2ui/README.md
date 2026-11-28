# a2ui example — declared step UI in one process

`Engine::builder().add_plugin(&UiPlugin)` + the model from `model.yml` (the
same two-step asset flow the a2ui-web example drives: `submit` (asset type,
amount, description) → `approve` (the submitted content shown through
`${{ ... }} templates (plain scope names)`, a remark) → `route` on the decision), and a terminal
renderer client:

1. subscribes `type=step`; when an act parks it sends `ui:fetch`
   (`{pid, tid}`);
2. consumes the `type=ui` envelope stream (createSurface → updateComponents
   → updateDataModel) into a small surface state (flat component map +
   data model), and renders it in the terminal — basic-catalog subset
   (Column/Row/Card/Text/TextField/ChoicePicker/Button), ChildList
   templates, `@path` bindings, unknown components as placeholders;
3. maps the renderer's actions back onto the engine: `submit` (step 1's
   form) and `approve`/`reject` (step 2's decision, with `decision` added)
   → `act:complete` (context + dataModel → outputs, which fold up to the
   run root for the next act's templates and the route's guards),
   `refresh` → a new `ui:fetch`; the settled act's `deleteSurface`
   (state=completed) closes the view.

```sh
cargo run -p acts-example-plugin-a2ui
```

Keys: `<n>` pick a numbered entry (a picker option or a button; a picker
option writes the selected value into the data model) · `r <text>` fill the
remark field · `w <path> <value>` write any data-model path · `refresh`
refetch the surface · `q` quit.

A run walks like: `[1]` pick Laptop → `w /amount 1234` →
`w /description dev box` → `[4]` Submit → the approve act parks and renders
the submitted content → `r looks good` → `[1]` Approve → the route records
`approved: laptop for 1234` and the run settles.

The remote variant — the engine on one process and the browser UI on
another — is `examples/plugins/a2ui-web`.
