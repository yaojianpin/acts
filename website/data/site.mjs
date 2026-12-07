/* Site content data — consumed by website/build.mjs.
   Strings may contain minimal inline HTML (<code class="inline">, accent
   markers written as [word] inside hero title). Code snippets are raw text;
   the build script highlights them. */

export const meta = {
  title: "Acts — a fast, lightweight, extensible workflow engine",
  description:
    "Acts is a fast, lightweight, extensible workflow engine for workflows defined in YAML. It runs as an embedded Rust library or as a server, and it is durable by design.",
};

export const nav = {
  links: [
    { label: "Home", href: "index.html", key: "home" },
    { label: "Examples", href: "examples.html", key: "examples" },
    { label: "Download", href: "download.html", key: "download" },
    {
      label: "Docs",
      href: "docs/index.html",
      key: "docs",
    },
    {
      label: "GitHub",
      href: "https://github.com/yaojianpin/acts",
      key: "github",
      external: true,
    },
  ],
};

export const hero = {
  badge: "v0.26.1 · durable by design",
  title: "Run fast, [durable] workflows in Rust.",
  lead: "Acts is a fast, lightweight, extensible workflow engine for workflows defined in YAML. It runs as an embedded Rust library or as a server: every run is a transactional aggregate, and an interrupted engine resumes exactly where its aggregate left off.",
  ctas: [
    { label: "Get started", href: "#quickstart", primary: true },
    { label: "Browse examples", href: "examples.html", primary: false },
  ],
  stats: [
    { value: "v0.26.1", label: "on crates.io" },
    { value: "Apache-2.0", label: "license" },
    { value: "Rust 1.91", label: "MSRV · edition 2024" },
    { value: "5 backends", label: "memory · sled · RocksDB · SQLite · Postgres" },
  ],
  codeTabs: [
    {
      id: "main",
      label: "main.rs",
      lang: "rust",
      code: `use acts::{Engine, Principal, Vars, Workflow};

#[tokio::main]
async fn main() {
    // one call starts the kernel, the runtime and the store
    let engine = Engine::builder().start().await.unwrap();

    // a workflow is a yaml model: steps, branches, timers, human acts
    let model = r#"
    id: my_model
    steps:
      - name: step 1
        uses: acts.transform.set
        params:
          a: 10
      - name: step 2
        uses: acts.app.javascript
        params: |
          return { data: a + 10 };
    "#;
    let workflow = Workflow::from_yml(model).unwrap();

    let executor = engine.executor(&Principal::unrestricted());
    executor.model().deploy(&workflow, None).await.unwrap();

    let chan = engine.channel();
    chan.on_start(|e| async move { println!("start: {}", e.start_time); });
    chan.on_complete(|e| async move { println!("outputs: {:?}", e.outputs); });

    let mut vars = Vars::new();
    vars.set("a", 0);
    executor.proc().start(&workflow.id, vars).await.unwrap();
}`,
    },
    {
      id: "cargo",
      label: "Cargo.toml",
      lang: "toml",
      code: `[dependencies]
acts = "0.26.1"
tokio = { version = "1", features = ["full"] }`,
    },
    {
      id: "model",
      label: "model.yml",
      lang: "yaml",
      code: `# the model is a yaml file
name: my model
steps:
  - name: step 1
    uses: acts.core.irq   # wait for a human act

  - name: step 2
    branches:
      - if: value > 100
        steps:
          - uses: acts.core.msg
      - else: true
        steps:
          - uses: acts.core.parallel
            params:
              in: \${{ list }}
              acts:
                - uses: acts.core.irq

  - name: final step`,
    },
  ],
};

export const features = {
  eyebrow: "Capabilities",
  title: "Built for durable, high-throughput runs.",
  lead: "The machinery real workflows need is integrated into one kernel — no virtual machine, no mandatory broker.",
  cards: [
    {
      title: "Durable by design",
      text: "Every run is a transactional aggregate: the state transition, its log entry and the derived indexes commit together — or not at all.",
      pills: ["Aggregate", "Outbox", "CAS"],
    },
    {
      title: "Crash-safe resume",
      text: "Recovery scans the same durable indexes the run wrote; the outbox delivers at least once, with claims and quarantine.",
      pills: ["Recovery", "At-least-once", "Quarantine"],
    },
    {
      title: "Message-driven kernel",
      text: "A run advances by claiming an operation and applying one deterministic transition — never by mutating an in-memory process object.",
      pills: ["Scheduler", "Lanes", "Backpressure"],
    },
    {
      title: "Pluggable stores",
      text: "One <code class=\"inline\">KvStore</code> port: memory by default, with sled, RocksDB, SQLite and Postgres behind it, sharded by pid-consistent hash.",
      pills: ["KvStore", "ShardedStore", "Snapshot reads"],
    },
    {
      title: "YAML workflows",
      text: "Steps and branches select the path; joins, subflows, timers, human acts and message acts are part of the same kernel.",
      pills: ["Workflow", "Branch", "Subflow", "Timer"],
    },
    {
      title: "Packages",
      text: "Declare <code class=\"inline\">uses</code> in YAML and implement the effect in Rust, JavaScript, HTTP, shell or state.",
      pills: ["uses", "JavaScript", "HTTP", "Shell"],
    },
    {
      title: "Plugins & channels",
      text: "gRPC, web and NATS integrations, with durable delivery rows, persisted subscriptions and an unacked-message retry timer.",
      pills: ["gRPC", "Web", "NATS", "delivery"],
    },
    {
      title: "Access control",
      text: "A <code class=\"inline\">Principal</code> decides every operation: the <code class=\"inline\">acl</code> feature ships a store-backed user registry, <code class=\"inline\">snap</code> adds secure variables.",
      pills: ["acl", "snap", "Principal"],
    },
    {
      title: "Versioned read model",
      text: "<code class=\"inline\">procs</code>, <code class=\"inline\">tasks</code> and <code class=\"inline\">vars</code> are a projection: every row records the revision it was derived from, so a slow writer cannot overwrite a newer one.",
      pills: ["Projection", "Revision", "proc:get"],
    },
  ],
};

export const quickstart = {
  eyebrow: "Quickstart",
  title: "From <code class=\"inline\">cargo add</code> to a running workflow.",
  lead: "The engine is a library. Five calls take a YAML model to a completed run with events on the way out.",
  steps: [
    "Start the engine with <code class=\"inline\">Engine::builder().start()</code> — kernel, runtime and store come up together.",
    "Load a YAML model into a <code class=\"inline\">Workflow</code> with <code class=\"inline\">Workflow::from_yml(model)</code>.",
    "Deploy it: <code class=\"inline\">executor.model().deploy(&amp;workflow, None)</code>.",
    "Wire events on <code class=\"inline\">engine.channel()</code> — start, message, complete, error.",
    "Start a run: <code class=\"inline\">executor.proc().start(&amp;workflow.id, vars)</code>.",
  ],
  install: "$ cargo add acts",
  note: "Building from source needs Rust 1.91 or newer — the floor every crate promises.",
  eventsCode: {
    id: "chan",
    label: "events.rs",
    lang: "rust",
    code: `let chan = engine.channel();

chan.on_start(|e| async move {
    println!("start: {}", e.start_time);
});

chan.on_message(|e| async move {
    println!("message: {:?}", e);
});

chan.on_complete(|e| async move {
    println!("outputs: {:?} end_time: {}", e.outputs, e.end_time);
});

chan.on_error(|e| async move {
    println!("error on proc id: {} model id: {}", e.pid, e.mid);
});`,
  },
};

export const layers = {
  eyebrow: "One kernel. Three ways to run it.",
  title: "Embed it, serve it, extend it.",
  lead: "The core engine is one crate. Everything else — stores, transports, packages — plugs in behind the same seams.",
  cards: [
    {
      crate: "acts",
      title: "Embed the engine",
      text: "One Rust library with no virtual machine and no mandatory broker. <code class=\"inline\">Engine::builder().start()</code> is the whole setup.",
      codeLang: "rust",
      code: `let engine = Engine::builder()
    .start()
    .await?;`,
      bullets: [
        "Memory store by default; durability is a backend choice",
        "Finished runs reclaimed — nothing resident per completed run",
        "Bounded queues slow intake instead of losing work",
      ],
      cta: { label: "Get started", href: "#quickstart" },
    },
    {
      crate: "acts-server",
      title: "Serve it",
      text: "The gRPC, web and NATS plugins turn the engine into a service; <code class=\"inline\">acts-cli</code> is the client built against the same server.",
      codeLang: "rust",
      code: `let engine = Engine::builder()
    .add_plugin(&GrpcPlugin::new())
    .start()
    .await?;`,
      bullets: [
        "gRPC, web and NATS transports",
        "Durable delivery rows, acks and the retry timer",
        "CLI tested against the server it ships with",
      ],
      cta: { label: "Read the docs", href: "docs/en/index.html" },
    },
    {
      crate: "packages · plugins",
      title: "Extend it",
      text: "Declare <code class=\"inline\">uses</code> in YAML; implement the effect in Rust, JavaScript, HTTP, shell or state. Integrations stay separate crates.",
      codeLang: "yaml",
      code: `steps:
  - name: step 1
    uses: pack1
    params:
      v1: \${{ input }}`,
      bullets: [
        "Effects in Rust, JavaScript, HTTP, shell, state",
        "Roles and principals via the <code class=\"inline\">acl</code> feature",
        "Secure variables via <code class=\"inline\">snap</code> providers",
      ],
      cta: { label: "Browse examples", href: "examples.html" },
    },
  ],
};

export const quote = {
  html: "One operation, one commit.<br>The aggregate, its log entry and the derived indexes <span class=\"accent\">move together — or not at all.</span>",
  attr: "The kernel's first principle — <code class=\"inline\">acts / scheduler</code>",
};

export const footer = {
  tagline:
    "A fast, lightweight, extensible workflow engine for workflows defined in YAML. Embedded library or server, durable by design.",
  columns: [
    {
      title: "Project",
      links: [
        { label: "Get started", href: "#quickstart" },
        { label: "Examples", href: "examples.html" },
        { label: "Download", href: "download.html" },
        {
          label: "Documentation",
          href: "docs/en/index.html",
        },
        {
          label: "文档",
          href: "docs/zh/index.html",
        },
        {
          label: "English docs",
          href: "docs/en/index.html",
        },
      ],
    },
    {
      title: "Crates",
      links: [
        { label: "acts", href: "https://crates.io/crates/acts", external: true },
        { label: "acts-store", href: "https://crates.io/crates/acts-store", external: true },
        { label: "acts-server", href: "https://crates.io/crates/acts-server", external: true },
        { label: "acts-cli", href: "https://crates.io/crates/acts-cli", external: true },
      ],
    },
    {
      title: "Community",
      links: [
        { label: "GitHub", href: "https://github.com/yaojianpin/acts", external: true },
        { label: "Issues", href: "https://github.com/yaojianpin/acts/issues", external: true },
        {
          label: "examples/",
          href: "https://github.com/yaojianpin/acts/tree/main/examples",
          external: true,
        },
      ],
    },
  ],
  bottom: {
    left: "© 2026 Yao · Acts is available under the Apache-2.0 license.",
    right: "yaojianpin/acts · v0.26.1",
  },
};
