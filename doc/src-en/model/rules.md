# Step rules (`rules`)

`rules` declares input validation and start-time short circuits on a **step**.
It answers "should this act fail, be skipped, or decide on the client's behalf?"
when the act starts, before any `Created` message is announced. Rules are
evaluated in declaration order; the **first rule whose condition holds** runs its
`action` and the later rules are skipped.

```yml
id: expense-approval
steps:
  - id: review
    uses: acts.core.irq
    vars:
      - { name: amount, value: 0 }
    params:
      key: review
    rules:
      - if: "amount <= 0"                    # holds: the act fails (default action: error)
        message: amount must be positive
      - if: "$parent.approver == $root.director"  # holds: drop the duplicate approval
        action: skip
        message: the director post is the same person as the manager
      - if: "$root.amount <= $root.limit"    # holds: submit automatically
        action: submit
        message: within the auto-approval limit
        params:
          auto_approved: true
```

Rules are part of the model: they are persisted by `model:deploy` and evaluated
again on replay/restart. They introduce no new state machine and do not replace
`if` (step guard), `catches` (error handling) or `join` (multi-approver quorum).

## Declaration

```rust
pub struct ValidationRule {
    /// condition expression (required)
    pub r#if: String,
    /// failure message / skip reason / decision message (optional)
    pub message: Option<String>,
    /// action to run when the condition holds; defaults to `error`
    pub action: EventAction,
    /// decision inputs or failure/skip facts (optional, literal)
    pub params: Option<Vars>,
}
```

Each entry of `rules` takes two forms:

- **bare string**: `"amount > 0"`, equivalent to
  `{ if: "amount > 0", action: error }`;
- **object**: `{ if, message?, action?, params? }`; `if` is required and must
  not be blank, and unknown fields are rejected while deserializing.

| Key | Required | Meaning |
| --- | --- | --- |
| `if` | yes | Condition expression, same syntax as a branch guard; write plain names and operators (`amount > 0`, `$root.amount <= $root.limit`), not `${{ }}` |
| `message` | no | Failure message for `error` (default `validation failed: <if>`), skip reason for `skip`, or the `message` input a decision action records |
| `action` | no | Action when the condition holds, default `error`; see the table |
| `params` | no | Literal object, not templated (`${{ }}` is not evaluated); decision inputs, or the string `ecode`/`message` facts read by `error`/`skip` |

## Actions

| `action` | Result when the condition holds | Client visibility |
| -------- | ------------------------------- | ----------------- |
| `error` (default) | The act fails with code `validation_failed`; the message is `params.message` > rule `message` > `validation failed: <if>`; `params.ecode` overrides the code | No `Created`; the client sees the failure/error (a matching `catches` may handle it) |
| `skip` | The act becomes `Skipped` and the flow continues to the next step | No `Created` |
| `next` | Start the act and record `Complete` as its first durable decision (auto-approve) | No `Created`; only the completed/terminal record |
| `submit` | Start the act and record `Submit` as the first decision | No `Created`; only the submitted/terminal record |
| `abort` | Start the act and record `Abort` as the first decision | No `Created`; only the aborted record |
| `remove` | Start the act and record `Remove` as the first decision | No `Created`; only the removed record |

- Decision actions (`next`/`submit`/`abort`/`remove`) use the rule's `params` as
  the decision inputs, through the same path as client inputs: they land on the
  act's own scope (same-named entries override step vars). The rule's `message`
  is persisted as a `message` input unless `params.message` is already present.
- `error` reads the string `ecode` and `message` entries from `params`
  (`params.message` wins over the rule `message`); other keys and non-string
  values are ignored. `error` does not write `params` to the scope.
- `skip` reads the string `message` from `params` as the skip reason (winning
  over the rule `message`).
- `back`/`cancel`/`push`/`transfer`/`delegate`/`undelegate`/`remind` need a
  target or extra context and cannot run when an act starts: if such a rule
  holds, the act fails with `validation_failed` naming the action as "cannot be
  applied when the act starts".

## Evaluation timing and order

When an act starts (`ExecuteTask`):

1. step guards `if`/`while` and the generation limit;
2. `assign.owner` resolution, when declared;
3. package parameter resolution/validation (`rules` see the resolved params);
4. evaluate `rules` in declaration order;
5. no rule holds: start normally and announce `Created`;
6. the first holding rule runs its action and **no `Created` is announced**.

`true` holds; `false` and `null` do not hold and the next rule is evaluated. A
condition that **cannot be evaluated** (compile error, unknown variable,
non-boolean value, expression budget exceeded) fails the act with
`validation_failed` **whatever the declared `action` is** — a configuration
mistake cannot be swallowed by the action. Rules stop at the first hit and have
no `else`, weight or explicit priority: declaration order is priority.

Rules are evaluated once per start generation; a `back` re-entry or retry
evaluates them again against the snapshot in hand.

## Expression scope

`if` uses the same expression language as branch guards and can read:

- the step's `vars` and ancestor scopes;
- resolved package parameters, **winning over same-named variables**;
- `$parent` (the previous step's execution data) and `$root` (the run root);
- built-ins such as `$get`, `$data`, `$inputs`, `$step_*`, `$env` (see the
  expression reference).

Rules are evaluated when the act starts, before the package runs, so they must
not depend on package outputs; `$data`/`$inputs` only hold what was resolved
before the start. Evaluation obeys the `acts-expr` budget.

## Terminal records and persistence

A triggered rule announces no `Created` but always produces a terminal record
that explains why:

- `error`: the failed record's `outputs` carry `ecode` (default
  `validation_failed`) and `message`;
- `skip`: the skipped record's `outputs.message` carries the reason (omitted
  when there is none);
- decision actions: `outputs.message` and the fields from the rule's `params`.

An automatic decision is not an in-memory state edit: the start plan maps the
action to a durable operation (`next`→`Complete`, `submit`→`Submit`,
`abort`→`Abort`, `remove`→`Remove`), writes the `#action@<sequence>` fact and
seeds `ApplyAction`, so replay does not append the decision twice. The action is
initiated by the engine with no authenticated subject and leaves the assignment
unchanged.

## Relation to assign and authorization

- `assign.owner` resolves before rules. An act declaring `assign` must still
  resolve its owner even if a rule later skips or fails it; an invalid owner
  fails with `assignment_failed`, which rules do not absorb.
- Rules do not change authorization: client decisions still go through
  `#assignment`/`#delegation`; a rule-triggered `next`/`submit` is an engine
  decision and does not impersonate the owner.
- A pushed act is not declared in the model and has no `rules`; it may still
  carry `assign`.

## Examples

### Input validation (default `error`)

```yml
- id: review
  uses: acts.core.irq
  vars:
    - { name: amount, value: 0 }
  rules:
    - if: "amount <= 0"
      message: amount must be positive
```

When it holds the act fails before `Created`; the code is `validation_failed`
and the message is `amount must be positive`. To name a custom code:

```yml
    - if: "amount <= 0"
      message: amount must be positive
      params:
        ecode: AMOUNT_INVALID
```

### Skip a duplicate post (`skip`)

```yml
steps:
  - id: manager_approval
    uses: acts.core.irq
    vars:
      - { name: approver, value: u1 }
  - id: director_approval
    uses: acts.core.irq
    vars:
      - { name: approver, value: u1 }
    rules:
      - if: "$parent.approver == $root.director"
        action: skip
        message: the manager already holds the director post
  - id: final
```

`director_approval` is skipped with no `Created` message; its `Skipped` record
carries the reason in `outputs.message` and the flow continues to `final`.

### Auto-approval within a limit (`submit` / `next`)

```yml
- id: approval
  uses: acts.core.irq
  rules:
    - if: "$root.amount <= $root.limit"
      action: submit
      message: within the auto-approval limit
      params:
        auto_approved: true
```

When the condition holds, the act does not wait for a client: it completes with
the rule's `params` (and `message`) as decision inputs, and later steps read
`auto_approved` as `true`.

### A catchable failure

`error` follows the standard error walk and, like a package failure, can be
handled by `catches`:

```yml
- id: review
  uses: acts.core.irq
  rules:
    - if: "amount <= 0"
      message: amount must be positive
  catches:
    - id: handle_invalid
      uses: acts.transform.set
      params:
        outcome: retry
```

## Edge cases

| Case | Behavior |
| ---- | -------- |
| Blank `if` | Rejected while deserializing |
| Unknown field | Rejected while deserializing; only `if`/`message`/`action`/`params` |
| Condition cannot be evaluated | `validation_failed`, text names the expression and the evaluation error |
| Unsupported `action` | `validation_failed` when it holds, naming the action; never silently downgraded |
| No rule holds | Normal start, identical to a step without `rules` |
| A rule holds | No `Created`; clients read the reason from the terminal/error record |

`Step.rules` defaults to an empty list, so an existing model without `rules`
keeps its behavior.
