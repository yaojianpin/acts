/* Download page data — consumed by website/build.mjs. Versions reflect the
   latest stable releases on crates.io. */

export const downloadsPage = {
  eyebrow: "Download",
  title: "Get Acts.",
  lead: "Everything ships as a crate on crates.io under the Apache-2.0 license: the engine as an embedded library, a standalone workflow server and a CLI client — with the stores behind feature flags.",

  installSection: {
    eyebrow: "Install",
    title: "Three entry points, one engine.",
    lead: "Embed the library in your own binary, or run the server and drive it with the CLI — the client is tested against the server it ships with.",
    crates: [
      {
        name: "acts",
        tag: "library",
        version: "0.26.0",
        desc: "The workflow engine itself: <code class=\"inline\">Engine::builder().start()</code> boots kernel, runtime and store inside your process.",
        install: "cargo add acts",
        links: [
          { label: "crates.io", href: "https://crates.io/crates/acts" },
          { label: "docs.rs", href: "https://docs.rs/acts" },
          { label: "repository", href: "https://github.com/yaojianpin/acts" },
        ],
      },
      {
        name: "acts-server",
        tag: "server",
        version: "0.26.0",
        desc: "A simple, fast, tiny workflow server. Assembles the engine with the gRPC/web/NATS transports and takes an exclusive lease on the database.",
        install: "cargo install acts-server",
        script: "curl -fsSL https://yaojianpin.github.io/acts/install.sh | sh",
        scriptLabel: "or the install script (macOS / Linux)",
        links: [
          { label: "crates.io", href: "https://crates.io/crates/acts-server" },
          { label: "docs.rs", href: "https://docs.rs/acts-server" },
          { label: "releases", href: "https://github.com/yaojianpin/acts/releases" },
        ],
      },
      {
        name: "acts-cli",
        tag: "cli",
        version: "0.26.0",
        desc: "The workflow CLI client: deploy models, start runs, subscribe to events and administer a running server from the terminal.",
        install: "cargo install acts-cli",
        script: "curl -fsSL https://yaojianpin.github.io/acts/install.sh | sh",
        scriptLabel: "or the install script (macOS / Linux)",
        links: [
          { label: "crates.io", href: "https://crates.io/crates/acts-cli" },
          { label: "docs.rs", href: "https://docs.rs/acts-cli" },
          { label: "releases", href: "https://github.com/yaojianpin/acts/releases" },
        ],
      },
    ],
  },

  featuresSection: {
    eyebrow: "Features",
    title: "Opt in with feature flags.",
    lead: "The default build stays lean: transient channels, no delivery machinery, no registry code. Turn on what a deployment needs.",
    features: [
      {
        name: "stores",
        desc: "Sled, RocksDB, SQLite or Postgres behind the same <code class=\"inline\">KvStore</code>. RocksDB builds bundled C++ sources — bindgen needs libclang.",
        install: "cargo add acts-store --features rocksdb",
      },
      {
        name: "delivery",
        desc: "Durable delivery rows, persisted subscriptions, the unacked-message retry timer and the <code class=\"inline\">msg:*</code> actions.",
        install: "cargo add acts --features delivery",
      },
      {
        name: "acl",
        desc: "The store-backed user registry (<code class=\"inline\">UserAcl</code>): users, login sessions and per-principal policies.",
        install: "cargo add acts --features acl",
      },
      {
        name: "snap",
        desc: "The secure-variable registry: provider registrations via <code class=\"inline\">snap:add</code> and the env resolver.",
        install: "cargo add acts --features snap",
      },
      {
        name: "assign",
        desc: "The assignment surface: <code class=\"inline\">act:transfer</code>, <code class=\"inline\">act:delegate</code>, <code class=\"inline\">act:undelegate</code> and <code class=\"inline\">act:remind</code>.",
        install: "cargo add acts --features assign",
      },
    ],
  },

  sourceSection: {
    eyebrow: "From source",
    title: "Build it yourself.",
    lead: "Building from source needs Rust 1.91 or newer — the floor every crate promises.",
    steps: [
      "git clone https://github.com/yaojianpin/acts.git",
      "cd acts",
      "cargo build --release -p acts-server -p acts-cli",
    ],
  },

  requirements: ["Rust 1.91+ · edition 2024", "Apache-2.0", "Windows · macOS · Linux", "no mandatory broker"],
};
