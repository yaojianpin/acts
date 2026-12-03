pub const ACT_USE_PARENT_PROC_ID: &str = "$parent_pid";
pub const ACT_USE_PARENT_TASK_ID: &str = "$parent_tid";

pub const STEP_NODE_ID: &str = "node_id";
pub const STEP_NODE_NAME: &str = "node_name";
pub const STEP_TASK_ID: &str = "task_id";
pub const STEP_KEY: &str = "step";
pub const WORKFLOW_MODEL_KEY: &str = "model";
pub const ACT_OPTIONS_KEY: &str = "options";
pub const ACT_PARAMS_KEY: &str = "params";

pub const ACT_ERR_MESSAGE: &str = "message";
pub const ACT_ERR_CODE: &str = "ecode";

/// The business actor variable: the run's `actor` start input names the
/// business initiator (what `$initiator` reads), and an act action's `actor`
/// option names its decision maker (what `$actor` reads). Business
/// attribution only — the ACL subject stays the authorization gate, and the
/// two are deliberately not the same concept.
pub const ACT_ACTOR: &str = "actor";

pub const TASK_COST: &str = "#cost";

/// Node ids of the timeout branches that already fired for one task (the
/// one-shot guard a timeout branch's evaluation keeps in the run's own
/// state).
pub const TASK_TIMEOUTS: &str = "#timeouts";

/// The per-item bindings a param fan-out (`acts.core.parallel{in}` /
/// `acts.core.sequence{in}`) pins on each item's template execution: the
/// item's position and value.
///
/// They are private (`#`-prefixed) on purpose — engine facts, not run data:
/// they never fold into an ancestor scope (`PropagateTask` skips private
/// names), never reach a task's projected row, a run's outputs or a message's
/// `inputs`. Expressions read them through the `$item` built-in
/// (`$item.value`/`$item.index`), never as bare variables.
pub(crate) const FANOUT_INDEX_VAR: &str = "#fanout_index";
pub(crate) const FANOUT_VALUE_VAR: &str = "#fanout_value";

pub const ACT_TO: &str = "to";

pub const TASK_ROOT_TID: &str = "$";

pub const PROCESS_ID: &str = "pid";
pub const MODEL_ID: &str = "mid";

/// Process env key holding the owner's [`crate::acl::ScopePolicy`] as json.
/// Private (see [`is_private_key`]): `$env` never exposes it, so a workflow
/// cannot read or forge its own scope authority.
pub const PROC_OWNER: &str = "#owner";

/// Task-scope key holding the *acting* execution's own sealed
/// [`crate::acl::ScopePolicy`] as json: the caller whose external action
/// created the execution (`act:push`), which may be someone other than the
/// run's owner. The secure-variable (`snap`) fetch reads its provider, token
/// and business scope from here when present, falling back to
/// [`PROC_OWNER`] — the run's — when the execution carries no policy of its
/// own. Private like [`PROC_OWNER`]: `$env` never exposes it.
pub const TASK_OWNER: &str = "#task_owner";

/// Process env key holding the stable idempotency key of the effect currently
/// executing. Private (see [`is_private_key`]): `$env` never exposes it and it
/// is never written back as run data. Packages read it through
/// `Context::effect_key`.
pub const EFFECT_KEY: &str = "#effect_key";

/// Process env key holding the process's own directory
/// (`<workdir>/<pid>`). Private like [`PROC_OWNER`]: `$env` never exposes it,
/// and packages read it through `Context::workdir`.
pub const PROC_WORKDIR: &str = "#workdir";

/// The name a workflow reads its process directory under: `$env.WORK_DIR` is
/// the same `<root>/<pid>` that `Context::workdir()` answers, not the root the
/// engine config declares. Engine-owned and read-only: `Context::get_env`
/// answers it from the process itself (never a stored value or an OS variable
/// of the same name), and the env has no run-time setter.
pub const ENV_WORK_DIR: &str = "WORK_DIR";

/// Key delimiter for constructing store keys and composite IDs.
/// Must be valid across all backends (NATS KV, SQL LIKE, Redis).
/// NATS KV allows: [-/_=\.a-zA-Z0-9]
/// SQL LIKE wildcards are _ and %, so these must be escaped or avoided.
///
/// `-` is the *only* delimiter byte below the value charset: index-key value
/// segments are encoded (see `encode_key_str`) to never contain `-`, and ids
/// are alphanumeric, so every key char after the value segment is either the
/// `-` separator or a byte > `-`. That keeps each value group a contiguous,
/// monotonic key range addressable by sentinel bounds built from
/// [`KEY_SEP_SUCC`].
pub const KEY_SEP: &str = "-";

/// The byte immediately after [`KEY_SEP`] (`-` = 0x2D -> `.` = 0x2E), used as
/// an exclusive upper bound that covers a whole value group: all keys of
/// value `v` are `..<v>-<id>` < `..<v>.<suffix>`, while the first char of any
/// larger value (`0`..`9`, `A`..`Z`, `a`..`z`, `=`) is strictly greater, so
/// nothing outside the group falls inside the bound.
///
/// `.` never occurs inside an encoded value (`.` maps to `=2E`) or an id.
pub const KEY_SEP_SUCC: &str = ".";

/// check if the key is private
/// these keys can only be as local data
///
/// `#`-prefixed names are the engine's own facts: hidden from expressions,
/// from the read model, from outputs/inputs and from every upward fold.
pub fn is_private_key(key: &str) -> bool {
    key.starts_with('#')
}

/// Whether a variable is *inheritable* (`@`-prefixed): visible to the scope
/// that declared it and everything below it, but never passed onward — it
/// does not fold into a parent scope when the declaring execution settles
/// ([`super::scheduler::core::commit::command::propagate`]) and is not
/// carried onto a re-entered ancestor (the fan-out's turn, a `back`/`cancel`
/// rewind). A successor task therefore never sees it: the `assign` answers
/// (`@candidates` and friends) stop at the declaring step instead of riding
/// every later task's scope.
pub fn is_inheritable_key(key: &str) -> bool {
    key.starts_with('@')
}
