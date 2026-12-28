# Participant computation rules

Who a human activity is assigned to comes from two declarations:

- `assign.owner`: a **single owner**, resolved locally by the kernel; the
  resolution must contain exactly one participant;
- `assign.candidates` (and named pools under `assign`): a **candidate pool**
  that may contain business data, computed from a `CandidateExpr` and used for
  container fan-out or to derive a single owner.

`CandidateExpr` is the data contract between the engine and the business
system. The engine resolves only the local atoms (users, context variables,
user-valued variables, set operations and `${{ }}` strings); business atoms
such as roles, groups, resource owners and relations are sent by the `uses`
package (default `acts.core.users`) to the business system.

## Expression syntax

`assign.candidates.params` (and a named pool's `params`) accepts a string (a
user id or `${{ }}` expression) or a `kind`-tagged object:

```yml
assign:
  candidates:
    params:
      kind: owners_of
      resource: { resource: team, name: platform }
      duty: principal
```

| `kind` | Fields | Meaning |
| ------ | ------ | ------- |
| `user` | `name` | One static business user |
| `role` | `name` | Role members (resolved by the business system) |
| `group` | `name` | Group members (resolved by the business system) |
| `owners_of` | `resource`, `duty` | Resource owners/members (resolved by the business system) |
| `context` | `var` | Runtime context variable (see below) |
| `relate` | `from`, `rel`, `duty?` | Apply a relation to every participant of `from`; `rel` is a string or `{ rel, value }` |
| `any_of` | `operands` | Union |
| `all_of` | `operands` | Intersection |
| `except` | `base`, `minus` | Difference (`base - minus`) |

### `owners_of.resource` and `duty`

`ResourceRef`'s `resource` values are:

| `resource` | Example | Meaning |
| ---------- | ------- | ------- |
| `project` | `{ resource: project, name: P1 }` | Project |
| `department` | `{ resource: department, name: rd-dept }` | Department |
| `unit` | `{ resource: unit, name: HQ }` | Company/unit |
| `team` | `{ resource: team, name: platform }` | Team (new) |

`duty` defaults to `all`; the built-in words are `all`, `principal`, `deputy`
and `member`. Any other bare word (for example `assistant`) parses as
`Custom`, whose meaning the business directory decides; the explicit form is
`{ custom: on_call }`. `ResourceRef::new(kind, name)` also accepts `team` and
`kind()` returns `"team"`.

### Context variable `context.var`

```json
{ "kind": "context", "var": { "type": "initiator" } }
{ "kind": "context", "var": { "type": "current_actor" } }
{ "kind": "context", "var": { "type": "previous_approver" } }
{ "kind": "context", "var": { "type": "previous_approver_nth", "back": 1 } }
{ "kind": "context", "var": { "type": "var", "name": "owner_unit", "ty": "unit", "duty": "principal" } }
```

| Variable | Meaning | Resolved by |
| -------- | ------- | ----------- |
| `initiator` | Run initiator: the business variable `actor` at start; empty when absent. Not the ACL user | kernel |
| `current_actor` | The latest decision's business actor (the `actor` option of `act:*`); equals `initiator` before any decision | kernel |
| `previous_approver` | The decision actor before the current actor; counted by decisions, not deduplicated by person | kernel |
| `previous_approver_nth` | An earlier decision: `back: 0` equals `previous_approver`, `back: 1` is one decision further back | kernel |
| `var`, `ty` of `user`/`users` (default `user`) | The workflow variable itself holds a user or user list | kernel |
| `var`, `ty` of `role`/`group`/`project`/`department`/`unit` | Resolve members/owners by `duty` | `uses` package / business system |

> `team` is currently available through `owners_of`'s `ResourceRef`;
> `context.var`'s `ty` list remains `user`, `users`, `role`, `group`,
> `project`, `department`, `unit`.

Expressions also accept `$initiator`, `$actor`, `$previous_approver(n)`. Their
values come from the **business variable `actor`** (start vars or `act:*`
options) and have nothing to do with the ACL subject.

### `relate`

`relate` resolves `from`, then applies the relation to each participant:

- named strings: `department_of`, `unit_of`, `project_of`, `manager_of`,
  `reports_of`, `assistant_of`;
- deployment-defined: `{ rel: resource, value: department_of }` (`rel` is the
  namespace and `value` the relation name).

When a relation yields a resource (for example `department_of` yields a
department), `duty` (default `all`) selects that resource's participants. When
it yields people they are merged and deduplicated. The business system owns
the exact boundary of each relation.

## Computation rules

### 1. Local first, then `uses`

When an act starts, the engine first checks whether the expression consists of
**local atoms only**:

- local atoms: a string (user id or `${{ }}`), `user`, the `context` variables
  `initiator`/`current_actor`/`previous_approver*`, `context.var` with
  `user`/`users`, and `any_of`/`all_of`/`except` over local operands;
- business atoms: `role`, `group`, `owners_of`, `relate`, and `context.var`
  with `role`/`group`/`project`/`department`/`unit`.

When everything is local the kernel computes the pool directly without any
request. As soon as one business atom is present, the whole pool is computed
through the `uses` package (default `acts.core.users`):

1. the engine runs `prepare_params`: local atoms and `${{ }}` strings are
   replaced with the resolved user nodes (`user`/`any_of`); business atoms stay
   as written;
2. the `uses` package is an IRQ act that sends the prepared expression to the
   business system, which resolves it with its own directory;
3. the business system answers the participants; the pool answer lands under
   the declaring act.

A fully local expression that fails to resolve (for example an unknown
variable or a participant without an id) fails the act at start: the engine
never invents an empty pool or sends a value it already knows is absent. With
business atoms, the act waits while the business system is offline (like any
IRQ approval), and the engine still starts normally.

### 2. Union, intersection and difference

Participants are compared by `id`; a `Participant` has at least an `id`
(`code`/`name` default to `id`). Outputs are always deduplicated while keeping
the first-seen order:

| Expression | Rule |
| ---------- | ---- |
| `any_of` | Union: merge operands in order, deduplicate by `id`, keep first occurrence; empty `operands` is the empty set |
| `all_of` | Intersection: keep the `id`s present in the first operand and in every other operand (preserving the first operand's order); any empty operand produces empty; empty `operands` is the empty set |
| `except` | Difference: remove the `id`s present in `minus` from `base`, preserving `base`'s order |

The merged result is deduplicated by `id` again; a participant without an `id`
is invalid and fails the act. **An empty set is not itself an error**: a
candidate pool may be empty (no child acts to fan out), but `assign.owner`
requires exactly one participant.

### 3. Single owner (`assign.owner`)

`assign.owner` is a string: a user id or a `${{ }}` expression resolved locally
by the kernel. An empty result, more than one participant, or an expression
that cannot be evaluated fails the act (it never degrades into "nobody
approves"). For example:

```text
assign.owner resolved to 2 participants (u1, u2); a human act has exactly one
owner — declare assign.candidates and fan out with block/parallel/sequence for
a multi-approver step
```

When business data is needed, compute a pool first and take the single result:

```yml
- id: owner
  uses: acts.core.users
  params:
    kind: relate
    from: { kind: context, var: { type: current_actor } }
    rel: department_of
    duty: principal

- id: approve
  uses: acts.core.irq
  assign:
    owner: "${{ owner.participants[0].id }}"
```

If the business system may answer several participants, the workflow should
choose one explicitly or fan out; do not rely on `assign.owner` to silently
pick one.

### 4. Business system answer contract

`acts.core.users` receives the expression with its local parts already
resolved and answers:

```json
{
  "participants": [
    { "id": "u1", "code": "alice", "name": "Alice" },
    { "id": "u2", "code": "bob", "name": "Bob" }
  ],
  "ids": ["u1", "u2"],
  "count": 2
}
```

- `participants` are optional participant records (`id` is required;
  `code`/`name` may be omitted and fall back to `id`); `ids` is the convenience
  id list; `count` is the number.
- Return only `ids` when the workflow only needs fan-out; return `participants`
  when display names/employee codes matter. When both are present, fan-out and
  `$assign` expose `users`/`ids`/`count`.
- `assign` validates a single owner and non-empty `id`s; membership, roles and
  relations belong to the business system. The engine keeps no user directory
  and has no `[owner]` configuration.

### 5. Where a pool lands and inheritance

- `assign.candidates` (the canonical pool) lands on the declaring act:
  `$assign.candidates.users`, `$assign.candidates.ids`,
  `$assign.candidates.count`, plus the compatibility aliases `$assign.ids`,
  `$assign.participants` and `$assign.count`. A fan-out container reads
  `$assign.candidates.ids` (or the bare `@candidates`) to drive its children.
- Every other key under `assign` is a **named pool** computed with the same
  rules, landing under `$assign.<key>.users`/`.ids`/`.count`.
- A container computes its pool once; generated child acts inherit the computed
  result along the scope chain instead of sending another `#cand` request. A
  child that declares its own pool key uses its declaration; keys it does not
  declare are filled from the nearest non-container ancestor.
- Pool answer variables are inheritable `@` variables: visible only to the
  declaring act and its descendants, never folded upward and never leaking to
  later steps.

### 6. Relation to `rules`, transfer and delegation

- `assign.owner` resolves before step `rules`; an owner failure is
  `assignment_failed`, which a rule does not absorb.
- A candidate pool only decides who may be assigned; it does not change
  decision authorization, which still follows the task's
  `#assignment`/`#delegation`.
- Transfer and delegation change runtime assignment state only; they do not
  change participant expressions in the model.

## Examples

### Approve by team owner

```yml
- id: approve
  uses: acts.core.irq
  assign:
    candidates:
      params:
        kind: owners_of
        resource: { resource: team, name: platform }
        duty: principal
    owner: "${{ $assign.candidates.ids[0] }}"
```

### Role candidate pool with any-of

```yml
- id: review
  uses: acts.core.parallel
  assign:
    candidates:
      params:
        kind: role
        name: reviewer
  params:
    in: "${{ $assign.candidates.ids }}"
    join: any
    steps:
      - uses: acts.core.irq
        assign:
          owner: "${{ $item.value }}"
```

### Context, relations and set algebra

```yml
assign:
  candidates:
    params:
      kind: any_of
      operands:
        - { kind: context, var: { type: initiator } }
        - kind: all_of
          operands:
            - kind: owners_of
              resource: { resource: department, name: rd-dept }
              duty: principal
            - kind: context
              var: { type: var, name: owner_unit, ty: unit, duty: principal }
        - kind: except
          base:
            kind: owners_of
            resource: { resource: project, name: P1 }
            duty: member
          minus: { kind: context, var: { type: current_actor } }
```

The locally computable parts (`initiator`, `owner_unit`, `current_actor`) are
replaced with `user` nodes before the business system is called;
`role`/`group`/`owners_of`/`relate` remain for the business system.

### Named pools and direct `acts.core.users`

```yml
- id: prepare
  uses: acts.core.users
  params:
    kind: relate
    from: { kind: context, var: { type: current_actor } }
    rel: { rel: resource, value: department_of }
    duty: principal

- id: approve
  uses: acts.core.irq
  assign:
    owner: "${{ prepare.participants[0].id }}"

- id: finance
  uses: acts.core.irq
  assign:
    owner: "${{ $assign.finance.ids[0] }}"
    finance:
      kind: owners_of
      resource: { resource: team, name: finance }
      duty: member
```
