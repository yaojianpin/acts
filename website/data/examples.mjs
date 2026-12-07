/* Examples gallery data — consumed by website/build.mjs. Every card mirrors a
   runnable example in the repository. Code is raw text, highlighted at build. */

export const examplesPage = {
  eyebrow: "Examples",
  title: "Workflow patterns, ready to run.",
  lead: 'Every card mirrors a runnable example in the repository — the model is YAML, the engine is the same embedded library. Clone <a href="https://github.com/yaojianpin/acts/tree/main/examples" target="_blank" rel="noopener" style="color:var(--primary)">examples/</a> and open one to see the client side.',
  cards: [
    {
      title: "Approval chain",
      path: "examples/approve",
      desc: "Human-in-the-loop approvals: auto-submit rules, assigned voters, parallel any-join votes and amount-gated executive steps.",
      tags: ["irq", "parallel", "assign", "rules"],
      lang: "yaml",
      code: `name: Expense approval workflow
id: approve
vars:
  - name: amount
    value: 800
steps:
  - name: submit preparation
    uses: acts.core.irq
    params:
      key: prepare
    rules:
      - if: 'auto_submit'
        action: submit

  - name: Department approval
    uses: acts.core.parallel
    params:
      in: '\${{ $assign.candidates.ids }}'
      join: any
      steps:
        - uses: acts.core.irq
          params:
            key: department_manager_vote`,
    },
    {
      title: "Branches",
      path: "examples/actions",
      desc: "Branch by condition with an <code class=\"inline\">else</code> fallback; every branch carries its own steps.",
      tags: ["branches", "if", "else"],
      lang: "yaml",
      code: `steps:
  - name: condition
    branches:
      - name: cond 1
        if: v > 0
        steps:
          - uses: acts.core.irq
            params:
              key: action1

      - name: cond 2
        else: true
        steps:
          - uses: acts.core.irq
            params:
              key: action3`,
    },
    {
      title: "While loop",
      path: "examples/while",
      desc: "Loop a step with <code class=\"inline\">while:</code> and update vars through expressions; expose the result.",
      tags: ["while", "expressions", "exposes"],
      lang: "yaml",
      code: `vars:
  - name: input
    value: 5
  - name: index
    value: 0
steps:
  - name: init
    uses: acts.transform.set
    params:
      value: 0
      index: 0

  - name: add
    while: index <= input
    uses: acts.transform.set
    params:
      value: '\${{ value + index }}'
      index: '\${{ index + 1 }}'`,
    },
    {
      title: "Timers",
      path: "examples/timeout",
      desc: "Timeout acts fire on cost windows: warn at 2s, escalate at 5s, error the step at 8s.",
      tags: ["timeouts", "$cost_in", "msg"],
      lang: "yaml",
      code: `steps:
  - name: step1
    uses: acts.core.irq
    params:
      key: act1
    timeouts:
      - uses: acts.core.msg
        if: $cost_in('2s', '5s')
        params:
          key: step1_timeout_2s

      - uses: acts.core.action
        if: $cost_in('8s')
        params:
          action: error
          options:
            ecode: err_timeout_8s`,
    },
    {
      title: "Subflows",
      path: "examples/subflow",
      desc: "Hand a step to a child workflow and pass extra vars across the boundary.",
      tags: ["subflow", "vars"],
      lang: "yaml",
      code: `steps:
  - name: prepare
    uses: acts.core.irq
    params:
      key: init

  - name: enter sub workflow
    uses: acts.core.subflow
    params:
      to: sub
      extra:
        v: \${{ v }}`,
    },
    {
      title: "Error handling",
      path: "examples/catches",
      desc: "Catch a step's error and route it: one branch per <code class=\"inline\">$ecode()</code>, an <code class=\"inline\">else</code> for the rest.",
      tags: ["catches", "$ecode", "branches"],
      lang: "yaml",
      code: `steps:
  - name: step1
    uses: acts.core.irq
    params:
      key: act1
    catches:
      - name: gate way
        branches:
          - if: $ecode() == 'err1'
            steps:
              - uses: acts.core.msg
                params:
                  key: catch1
          - else: true
            steps:
              - uses: acts.core.msg
                params:
                  key: others`,
    },
    {
      title: "Triggers & schedules",
      path: "examples/event",
      desc: "Start a workflow manually, by hook, by chat — or on a cron timer armed at deploy.",
      tags: ["on", "manual", "hook", "cron"],
      lang: "yaml",
      code: `on:
  - id: event-manual
    kind: manual
  - id: event-hook
    kind: hook
  - id: event-schedule
    kind: schedule
    schedule: "*/2 * * * * *"   # every 2s
    params:
      result: 0
steps:
  - name: step 1
  - name: step 2
    uses: acts.transform.set
    params:
      result: 100`,
    },
    {
      title: "Messages",
      path: "examples/message",
      desc: "Emit message acts inside a sequenced block — clients answer them through the channel.",
      tags: ["msg", "block", "sequence"],
      lang: "yaml",
      code: `steps:
  - name: step 3
    uses: acts.core.block
    params:
      mode: sequence
      steps:
        - uses: acts.core.msg
          params:
            key: msg1
            a: '\${{ value + 10 }}'
        - uses: acts.core.msg
          params:
            key: msg2
            b: '\${{ value + 20 }}'`,
    },
    {
      title: "HTTP",
      path: "examples/packages/http",
      desc: "Call HTTP endpoints from a step; feed the next request's body from the previous response.",
      tags: ["acts.core.http", "json", "body"],
      lang: "yaml",
      code: `steps:
  - name: http step
    uses: acts.core.http
    params:
      url: http://127.0.0.1:1234/hello
      method: GET
      content-type: text

  - uses: acts.core.http
    params:
      url: http://127.0.0.1:1234/world
      method: POST
      content-type: json
      body:
        data: '\${{ $inputs() }}'`,
    },
    {
      title: "Shell",
      path: "examples/packages/shell",
      desc: "Run a bash script in the run's own virtual directory — a relative path stays inside it.",
      tags: ["acts.app.shell", "bashkit", "sandbox"],
      lang: "yaml",
      code: `vars:
  - name: my_input
    value: "hello, world"
steps:
  - name: shell step
    uses: acts.app.shell
    params:
      shell: bash
      content-type: json
      script: |
        printf '{"data": "%s"}\\n' "\${{ my_input }}"`,
    },
    {
      title: "JavaScript",
      path: "acts.app.javascript",
      desc: "A step's effect can be a script: workflow vars are in scope, the return value folds back in.",
      tags: ["acts.app.javascript", "script", "vars"],
      lang: "yaml",
      code: `vars:
  - name: a
    value: 100
steps:
  - name: step1
    uses: acts.app.javascript
    params: |
      // the workflow vars are in scope
      let v = a + 100;
      return { data: v };`,
    },
    {
      title: "Custom package",
      path: "examples/custom_package",
      desc: "Register your own Rust package on the engine, then name it in <code class=\"inline\">uses</code> like any built-in.",
      tags: ["package", "Rust", "register"],
      lang: "yaml",
      code: `steps:
  - name: step 1
    uses: pack1
    params:
      v1: \${{ input }}
  - name: step 2
    uses: pack2
    params:
      a: \${{ input }}
      b: [ "a", "b" ]`,
    },
  ],
};
