//! Secure (`snap`) variables: provider registrations and fetch-on-demand.
//!
//! A business system registers the variables it serves through
//! `snap:add` (or the in-process [`Engine::register_snap`]): a provider
//! identity (a tenant id, a business-unit id, …), the variable names it
//! answers (`profile`, `securets`, …), a fetch timeout, the miss policy and a
//! secret. The registration, [`SnapProvider`], is persisted in the `snap`
//! collection and replayed on engine start. **Values are never persisted**:
//! a resolved answer lives in the snap variable cache — in memory, keyed by
//! `(pid, provider, name)` — for the registration's fetch timeout, so the
//! effect's `resolve` and `run` prepares and the expressions between them
//! read the same value. It is never written to the headless task or the
//! durable aggregate.
//!
//! A run reads `$profile.x` only when its sealed owner context names a
//! provider (`context.provider`) whose registration lists `profile`. A value
//! in the snap cache is reused; otherwise the engine emits a `type: "req"`
//! message to the provider, waits `timeout_ms` and remembers the matching
//! `snap:reply` data in the same cache. A timeout folds into `on_missing`.
//! Task data and the owner context are never read as secure variables.
//!
//! ```text
//! inputs.params = { name, scope, provider, token }
//! ```
//!
//! `name` is the variable name, `provider` the registration key, `token` the
//! business credential the acts user was created with (both travel in the
//! acts user's `context`), and `scope` the rest of that context
//! (`{ subject, tenant, unit, … }`, credentials excluded). The provider
//! validates the credential before it answers. The engine's req gate admits
//! a `type: "req"` envelope only to a subscriber whose `context.provider`
//! names the same provider, so the token never reaches an unrelated channel.
//!
//! `shell/context` no longer loads snapshot data at every prepare: the
//! reference-driven load lives in `Environment::resolve`, which scans the
//! act's declaration for the names the registered provider answers and
//! resolves only those. The snap cache is per run and refreshed by each
//! prepare; nothing about a fetched value rides the durable aggregate.

use crate::{
    ActError, Context, Result, ScopePolicy, ShareLock, Vars,
    config::MissingParamAction,
    event::{Message, MessageState},
    scheduler::Runtime,
    store::DbCollectionIden,
    utils::time,
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

/// The default single-fetch wait when `snap:add` does not name one.
pub const DEFAULT_TIMEOUT_MS: u64 = 3_000;
/// The fetch wait bounds: below 100 ms no remote round trip completes
/// reliably; above 30 s an outage would hold every cold act of the run.
pub const MIN_TIMEOUT_MS: u64 = 100;
pub const MAX_TIMEOUT_MS: u64 = 30_000;
/// The longest provider identity and variable name accepted.
pub const MAX_NAME_BYTES: usize = 128;

/// The write half of a `snap:add` (and `Engine::register_snap`): the
/// plaintext secret is hashed before anything is stored. The persisted form
/// is [`SnapProvider`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapProviderSpec {
    /// Provider identity. Any stable business key: tenant id, unit id, …
    pub provider: String,
    /// Variable names this provider answers (`profile`, `securets`, …).
    pub vars: Vec<String>,
    /// How long one engine-to-provider fetch may wait.
    pub timeout_ms: u64,
    /// What a timeout does: skip the variable or fail the effect.
    pub on_missing: MissingParamAction,
    /// Registration secret. It is hashed with the provider identity and the
    /// hash alone is stored; the same secret is required to update or remove
    /// the registration.
    pub secret: String,
}

impl SnapProviderSpec {
    /// Build and validate a registration request.
    pub fn new(
        provider: impl Into<String>,
        vars: Vec<String>,
        timeout_ms: u64,
        on_missing: MissingParamAction,
        secret: impl Into<String>,
    ) -> Result<Self> {
        let spec = Self {
            provider: provider.into(),
            vars,
            timeout_ms,
            on_missing,
            secret: secret.into(),
        };
        spec.validate()?;
        Ok(spec)
    }

    pub(crate) fn from_vars(options: &mut Vars) -> Result<Self> {
        let provider = options
            .pop::<String>("provider")
            .ok_or_else(|| ActError::Config("provider is required".to_string()))?;
        let vars = options
            .pop::<Vec<String>>("vars")
            .ok_or_else(|| ActError::Config("vars is required".to_string()))?;
        let secret = options
            .pop::<String>("secret")
            .ok_or_else(|| ActError::Config("secret is required".to_string()))?;
        let timeout_ms = options
            .get::<u64>("timeout_ms")
            .unwrap_or(DEFAULT_TIMEOUT_MS);
        let on_missing = match options.get::<String>("on_missing").as_deref() {
            None | Some("skip") => MissingParamAction::Skip,
            Some("error") => MissingParamAction::Error,
            Some(other) => {
                return Err(ActError::Config(format!(
                    "invalid on_missing '{other}' (skip|error)"
                )));
            }
        };
        Self::new(provider, vars, timeout_ms, on_missing, secret)
    }

    pub(crate) fn validate(&self) -> Result<()> {
        validate_name("provider", &self.provider)?;
        if self.vars.is_empty() {
            return Err(ActError::Config(
                "vars must name at least one variable".to_string(),
            ));
        }
        for name in &self.vars {
            validate_name("variable", name)?;
        }
        if self.secret.is_empty() || self.secret.len() > 256 {
            return Err(ActError::Config("secret must be 1..=256 bytes".to_string()));
        }
        Ok(())
    }
}

/// One persisted provider registration, stored in the `snap` collection and
/// replayed into the in-memory registry on engine start.
///
/// The secret field is a hash, never the plaintext. The variable values the
/// provider serves are deliberately absent: they are fetched on demand and
/// live only in the evaluation that asked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapProvider {
    /// Row id — the provider identity (the collection keys documents by it).
    pub id: String,
    /// Provider identity (same value as `id`, kept as the public field name).
    pub provider: String,
    /// Variable names the provider answers.
    pub vars: Vec<String>,
    /// Single-fetch upper bound in milliseconds.
    pub timeout_ms: u64,
    /// What a fetch timeout does.
    pub on_missing: MissingParamAction,
    /// `sha256(provider\0secret)` in lower-case hex.
    pub secret: String,
}

impl SnapProvider {
    /// Build the persisted row from a validated spec. The returned value
    /// carries the hash, never the plaintext secret.
    pub fn from_spec(spec: &SnapProviderSpec) -> Self {
        let secret = hash_secret(&spec.provider, &spec.secret);
        Self {
            id: spec.provider.clone(),
            provider: spec.provider.clone(),
            vars: spec.vars.clone(),
            timeout_ms: spec.timeout_ms,
            on_missing: spec.on_missing,
            secret,
        }
    }

    /// Whether `secret` is the one this registration was created with.
    pub fn verify_secret(&self, secret: &str) -> Result<()> {
        if hash_secret(&self.provider, secret) == self.secret {
            Ok(())
        } else {
            Err(ActError::Denied(format!(
                "provider '{}' already exists and the secret does not match",
                self.provider
            )))
        }
    }

    /// The clamped wait. Below 100 ms no remote round trip completes
    /// reliably; above 30 s an outage would hold every cold act of the run.
    pub fn timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_ms.clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS))
    }

    /// Whether this provider answers `name`.
    pub fn serves(&self, name: &str) -> bool {
        self.vars.iter().any(|listed| listed == name)
    }
}

impl DbCollectionIden for SnapProvider {
    fn iden() -> String {
        "snap".to_string()
    }
}

fn hash_secret(provider: &str, secret: &str) -> String {
    let digest = Sha256::digest(format!("{provider}\0{secret}").as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// The name rules of a provider or a snapshot variable: 1..=128 bytes, no
/// `/`, no whitespace.
pub(crate) fn validate_name(kind: &str, name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > MAX_NAME_BYTES
        || name.contains('/')
        || name.chars().any(char::is_whitespace)
    {
        return Err(ActError::Config(format!(
            "invalid {kind} '{name}': it must be 1..={MAX_NAME_BYTES} bytes \
             without '/' or whitespace"
        )));
    }
    Ok(())
}

/// Replay the persisted registrations into the in-memory registry. Runs on
/// engine start, before any plugin serves a request: a row that cannot be
/// loaded is store corruption and fails the start naming the row rather than
/// silently un-registering a variable.
pub(crate) async fn load_snaps(runtime: &Arc<Runtime>) -> Result<()> {
    let rows = runtime
        .snap_providers()
        .query_all(&crate::query::Query::new())
        .await?;
    for row in rows {
        if row.id != row.provider {
            return Err(ActError::Store(format!(
                "snap provider row '{}' carries a mismatched provider '{}'",
                row.id, row.provider
            )));
        }
        runtime.snap_registry().insert(row);
    }
    Ok(())
}

/// Register or update one provider.
///
/// A new provider stores the hash of the supplied secret. An existing
/// provider accepts the update only when the supplied secret hashes to the
/// stored one; a different secret is [`ActError::Denied`]. The registration
/// itself is persisted before the in-memory registry is updated.
pub(crate) async fn add_provider(runtime: &Runtime, spec: SnapProviderSpec) -> Result<()> {
    spec.validate()?;
    let _write = runtime.snap_write().lock().await;
    let registry = runtime.snap_registry();
    let row = match registry.get(&spec.provider) {
        Some(existing) => {
            existing.verify_secret(&spec.secret)?;
            SnapProvider {
                id: existing.id,
                provider: existing.provider,
                vars: spec.vars,
                timeout_ms: spec.timeout_ms,
                on_missing: spec.on_missing,
                secret: existing.secret,
            }
        }
        None => SnapProvider::from_spec(&spec),
    };
    runtime.snap_providers().upsert(&row).await?;
    runtime.fetch_registry().forget_provider(&row.provider);
    registry.insert(row);
    Ok(())
}

/// Remove one provider registration. The secret must match; an unknown
/// provider is [`ActError::NotFound`].
pub(crate) async fn remove_provider(runtime: &Runtime, provider: &str, secret: &str) -> Result<()> {
    let _write = runtime.snap_write().lock().await;
    let registry = runtime.snap_registry();
    let existing = registry.get(provider).ok_or_else(|| {
        ActError::NotFound(format!("snap provider '{provider}' is not registered"))
    })?;
    existing.verify_secret(secret)?;
    runtime.snap_providers().delete(provider).await?;
    runtime.fetch_registry().forget_provider(provider);
    registry.remove(provider);
    Ok(())
}

/// The business identity a secure-variable fetch is answered for: the
/// subject plus the whole sealed context — provider and token included. The
/// snap cache and the fetch dedup key on it, so one requester's answer is
/// never served to another's: two executions of one run may carry different
/// caller authorities (an `act:push` by another user, see
/// `consts::TASK_OWNER`), and each asks the provider as itself.
pub(crate) fn scope_identity(owner: &ScopePolicy) -> String {
    let mut identity = owner.subject.clone();
    for (key, value) in &owner.context {
        identity.push('\u{1}');
        identity.push_str(key);
        identity.push('\u{1}');
        identity.push_str(value);
    }
    identity
}

/// The user scope a provider receives: the subject plus the organization
/// vocabulary of the run's owner context, with the credential fields
/// (`provider`, `token`) kept out of it — they travel as their own params.
pub(crate) fn user_scope(owner: &ScopePolicy) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    map.insert(
        "subject".to_string(),
        serde_json::Value::String(owner.subject.clone()),
    );
    for (key, value) in &owner.context {
        if matches!(key.as_str(), "provider" | "token") {
            continue;
        }
        map.insert(key.clone(), serde_json::Value::String(value.clone()));
    }
    serde_json::Value::Object(map)
}

/// The resolved secure-variable value of this run: the snap cache, and
/// nothing else. A cache miss answers `None`; a value the run's task data or
/// owner context carries is not a secure variable and must never be read as
/// one.
pub(crate) fn direct_value(ctx: &Context, owner: &ScopePolicy, name: &str) -> Option<Vars> {
    let provider = owner.context.get("provider")?.trim();
    if provider.is_empty() {
        return None;
    }
    ctx.runtime
        .fetch_registry()
        .var(ctx.proc.id(), provider, name, &scope_identity(owner))
}

/// Whether `declared` names `$name`. The reference must end at an identifier
/// boundary: `$profile_1` is a different variable, and a match followed by
/// `.uid` (or space/brace/end) is one.
pub(crate) fn referenced(declared: &str, name: &str) -> bool {
    let token = format!("${name}");
    declared.match_indices(&token).any(|(at, _)| {
        declared[at + token.len()..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric() && c != '_')
    })
}

/// Single-flight coordinator of the fetch path and the in-memory cache of
/// the values it resolves.
///
/// One prepare per `(provider, name, scope)` becomes the **leader**: it
/// emits the request message and waits a bounded time; concurrent prepares
/// of the same key **join** the same wait instead of calling out again. The
/// reply resolves the slot with the provider's data; a late reply after the
/// leader gave up finds no waiter and answers `false`.
///
/// The resolved values live here, keyed by `(pid, provider, name)`, never on
/// the headless task — the task's scope is what gets folded into the
/// aggregate, so a secure value must not travel there. An entry expires with
/// the registration's fetch window and is never written to the store.
#[derive(Clone, Default)]
pub(crate) struct SnapFetchRegistry {
    pending: ShareLock<HashMap<FetchKey, Arc<FetchWaiter>>>,
    /// Answers just landed, keyed by the same request key. This is the
    /// effect's `resolve` → `run` bridge, not a data cache: an entry lives
    /// only for the registration's fetch timeout, is never persisted, and is
    /// bounded (the oldest entries are dropped when the map fills).
    completed: ShareLock<HashMap<FetchKey, (Vars, std::time::Instant)>>,
    /// Resolved values of a run, keyed by `(pid, provider, name)`. The
    /// expression seam and `Environment::resolve` read the value from here;
    /// no headless-task variable carries it. Entries expire with the
    /// registration's fetch window and are bounded like `completed`.
    vars: ShareLock<HashMap<VarKey, (Vars, std::time::Instant)>>,
}

type FetchKey = (String, String, String, String);
type VarKey = (String, String, String, String);

#[derive(Debug)]
struct FetchWaiter {
    req_id: String,
    tx: tokio::sync::watch::Sender<Option<Vars>>,
    /// the deduplication window an answer is remembered for
    ttl: Duration,
    /// how many prepares still wait on this slot; the last one out removes it
    waiters: AtomicUsize,
}

impl SnapFetchRegistry {
    pub(crate) fn new() -> Self {
        Self {
            pending: Arc::new(RwLock::new(HashMap::new())),
            completed: Arc::new(RwLock::new(HashMap::new())),
            vars: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// One bounded fetch. `Some` = a provider answered: the caller remembers
    /// the data in the run's snap cache. `emit` runs once, on the leader only,
    /// with the request id.
    async fn fetch(
        &self,
        key: FetchKey,
        timeout: Duration,
        emit: impl FnOnce(&str),
    ) -> Option<Vars> {
        if let Some(data) = self.cached(&key) {
            return Some(data);
        }
        let (waiter, rx, is_leader) = {
            let mut pending = self.pending.write();
            match pending.get(&key) {
                Some(waiter) => (waiter.clone(), waiter.tx.subscribe(), false),
                None => {
                    let (tx, rx) = tokio::sync::watch::channel(None);
                    let waiter = Arc::new(FetchWaiter {
                        req_id: crate::utils::shortid(),
                        tx,
                        ttl: timeout,
                        waiters: AtomicUsize::new(0),
                    });
                    pending.insert(key.clone(), waiter.clone());
                    (waiter, rx, true)
                }
            }
        };
        waiter.waiters.fetch_add(1, Ordering::SeqCst);
        let wait = |mut rx: tokio::sync::watch::Receiver<Option<Vars>>| async move {
            // a reply may have landed before this waiter subscribed: the
            // watch channel keeps the latest value, so read it first
            if let Some(data) = rx.borrow_and_update().clone() {
                return Some(data);
            }
            loop {
                if rx.changed().await.is_err() {
                    return None;
                }
                if let Some(data) = rx.borrow_and_update().clone() {
                    return Some(data);
                }
            }
        };
        let data = if is_leader {
            emit(&waiter.req_id);
            let data = tokio::time::timeout(timeout, wait(rx))
                .await
                .unwrap_or(None);
            tracing::debug!(
                provider = key.0,
                name = key.1,
                answered = data.is_some(),
                "snap fetch settled"
            );
            data
        } else {
            tokio::time::timeout(timeout, wait(rx))
                .await
                .unwrap_or(None)
        };
        self.release(&key, &waiter);
        data
    }

    /// The leaving prepare decrements the slot's waiter count; the last one
    /// out removes the slot — but only if it is still that exact waiter (a
    /// later leader may have replaced it after a timeout).
    fn release(&self, key: &FetchKey, waiter: &Arc<FetchWaiter>) {
        if waiter.waiters.fetch_sub(1, Ordering::SeqCst) == 1 {
            let mut pending = self.pending.write();
            if pending
                .get(key)
                .map(|w| Arc::ptr_eq(w, waiter))
                .unwrap_or(false)
            {
                pending.remove(key);
            }
        }
    }

    /// A `snap:reply` landed for `req_id`: hand the data to every waiter of
    /// the slot. When no prepare is counting on the slot, the slot is
    /// released here. `false` — unknown request (the leader gave up), or the
    /// replying provider does not own the request.
    pub(crate) fn resolve(&self, req_id: &str, provider: Option<&str>, data: Vars) -> bool {
        let waiter = self
            .pending
            .read()
            .iter()
            .find(|(_, waiter)| waiter.req_id == req_id)
            .map(|(key, waiter)| (key.clone(), waiter.clone()));
        let Some((key, waiter)) = waiter else {
            return false;
        };
        if let Some(provider) = provider
            && key.0 != provider
        {
            return false;
        }
        self.remember(&key, data.clone(), waiter.ttl);
        let _ = waiter.tx.send(Some(data));
        if waiter.waiters.load(Ordering::SeqCst) == 0 {
            let mut pending = self.pending.write();
            if pending
                .get(&key)
                .map(|w| Arc::ptr_eq(w, &waiter))
                .unwrap_or(false)
            {
                pending.remove(&key);
            }
        }
        true
    }

    /// A just-landed answer inside its deduplication window, if any.
    fn cached(&self, key: &FetchKey) -> Option<Vars> {
        let now = std::time::Instant::now();
        let mut completed = self.completed.write();
        match completed.get(key) {
            Some((data, expires)) if now < *expires => Some(data.clone()),
            Some(_) => {
                completed.remove(key);
                None
            }
            None => None,
        }
    }

    /// Remember one answer for the registration's fetch window.
    fn remember(&self, key: &FetchKey, data: Vars, ttl: Duration) {
        const MAX_COMPLETED: usize = 256;
        let now = std::time::Instant::now();
        let mut completed = self.completed.write();
        completed.retain(|_, (_, expires)| now < *expires);
        if completed.len() >= MAX_COMPLETED
            && let Some(oldest) = completed
                .iter()
                .min_by(|a, b| a.1.1.cmp(&b.1.1))
                .map(|(key, _)| key.clone())
        {
            completed.remove(&oldest);
        }
        completed.insert(key.clone(), (data, now + ttl));
    }

    /// The value resolved for `(pid, provider, name)` under `identity` — the
    /// business scope the fetch asked for — if it has not expired. An expired
    /// entry is dropped on read.
    pub(crate) fn var(
        &self,
        pid: &str,
        provider: &str,
        name: &str,
        identity: &str,
    ) -> Option<Vars> {
        let key = (
            pid.to_string(),
            provider.to_string(),
            name.to_string(),
            identity.to_string(),
        );
        let now = std::time::Instant::now();
        let mut vars = self.vars.write();
        match vars.get(&key) {
            Some((data, expires)) if now < *expires => Some(data.clone()),
            Some(_) => {
                vars.remove(&key);
                None
            }
            None => None,
        }
    }

    /// Remember one resolved value for a run, under the business scope the
    /// fetch asked for. This is the snap cache the expression seam and the
    /// next prepare read; it is never persisted.
    pub(crate) fn remember_var(
        &self,
        pid: &str,
        provider: &str,
        name: &str,
        identity: &str,
        data: Vars,
        ttl: Duration,
    ) {
        const MAX_VARS: usize = 1024;
        let key = (
            pid.to_string(),
            provider.to_string(),
            name.to_string(),
            identity.to_string(),
        );
        let now = std::time::Instant::now();
        let mut vars = self.vars.write();
        vars.retain(|_, (_, expires)| now < *expires);
        if vars.len() >= MAX_VARS
            && let Some(oldest) = vars
                .iter()
                .min_by(|a, b| a.1.1.cmp(&b.1.1))
                .map(|(key, _)| key.clone())
        {
            vars.remove(&oldest);
        }
        vars.insert(key, (data, now + ttl));
    }

    /// Drop the deduplication window and the resolved values of one provider
    /// (its registration changed or was removed).
    pub(crate) fn forget_provider(&self, provider: &str) {
        self.completed.write().retain(|key, _| key.0 != provider);
        self.vars.write().retain(|key, _| key.1 != provider);
    }

    #[cfg(test)]
    pub(crate) fn preannounce(
        &self,
        provider: &str,
        name: &str,
        scope: &str,
        identity: &str,
    ) -> String {
        let req_id = crate::utils::shortid();
        let (tx, _rx) = tokio::sync::watch::channel(None);
        let waiter = Arc::new(FetchWaiter {
            req_id: req_id.clone(),
            tx,
            ttl: Duration::from_secs(1),
            waiters: AtomicUsize::new(0),
        });
        self.pending.write().insert(
            (
                provider.to_string(),
                name.to_string(),
                scope.to_string(),
                identity.to_string(),
            ),
            waiter,
        );
        req_id
    }

    #[cfg(test)]
    pub(crate) fn pending_keys(&self) -> Vec<FetchKey> {
        self.pending.read().keys().cloned().collect()
    }
}

/// Emit one fetch request and wait a bounded time for its answer.
pub(crate) async fn snap_fetch(
    runtime: &Runtime,
    pid: &str,
    provider: &SnapProvider,
    name: &str,
    scope: serde_json::Value,
    token: String,
) -> Option<Vars> {
    let params = Vars::new()
        .with("name", name)
        .with("scope", scope.clone())
        .with("provider", &provider.provider)
        .with("token", &token);
    let key = (
        provider.provider.clone(),
        name.to_string(),
        serde_json::to_string(&scope).unwrap_or_default(),
        // One requester's dedup slot is never another's: the token is the
        // credential the provider validates, so two executions of one run
        // asking under different caller authorities wait on different slots.
        token.clone(),
    );
    let emit = move |req_id: &str| {
        let mut msg = Message {
            id: req_id.to_string(),
            r#type: "req".to_string(),
            name: name.to_string(),
            pid: pid.to_string(),
            uses: Some(provider.provider.clone()),
            state: MessageState::Created,
            timestamp: time::timestamp(),
            ..Default::default()
        };
        msg.inputs.set("params", params);
        runtime.emitter().emit_req(&msg);
        tracing::debug!(
            pid,
            provider = provider.provider,
            name,
            req_id,
            "snap fetch requested"
        );
    };
    runtime
        .fetch_registry()
        .fetch(key, provider.timeout(), emit)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spec_hashes_its_secret_and_verifies_it() {
        let spec = SnapProviderSpec::new(
            "t1",
            vec!["profile".to_string(), "securets".to_string()],
            DEFAULT_TIMEOUT_MS,
            MissingParamAction::Skip,
            "s3cret",
        )
        .unwrap();
        let row = SnapProvider::from_spec(&spec);
        assert_eq!(row.id, "t1");
        assert_eq!(row.provider, "t1");
        assert!(row.serves("profile"));
        assert!(row.serves("securets"));
        assert!(!row.serves("other"));
        assert_ne!(row.secret, "s3cret");
        assert_eq!(row.secret.len(), 64);
        row.verify_secret("s3cret").unwrap();
        assert!(row.verify_secret("wrong").is_err());

        // the provider identity salts the hash: one secret, two providers,
        // two different stored hashes
        let other = SnapProvider::from_spec(
            &SnapProviderSpec::new(
                "t2",
                vec!["profile".to_string()],
                DEFAULT_TIMEOUT_MS,
                MissingParamAction::Skip,
                "s3cret",
            )
            .unwrap(),
        );
        assert_ne!(row.secret, other.secret);
    }

    #[test]
    fn invalid_names_and_empty_lists_are_refused() {
        for (provider, vars, secret) in [
            ("", vec!["profile".to_string()], "s"),
            ("t/1", vec!["profile".to_string()], "s"),
            ("t 1", vec!["profile".to_string()], "s"),
            ("t1", vec![], "s"),
            ("t1", vec!["pro/file".to_string()], "s"),
            ("t1", vec!["profile".to_string()], ""),
        ] {
            assert!(
                SnapProviderSpec::new(
                    provider,
                    vars,
                    DEFAULT_TIMEOUT_MS,
                    MissingParamAction::Skip,
                    secret
                )
                .is_err(),
                "{provider:?}"
            );
        }
    }

    #[test]
    fn the_fetch_timeout_is_clamped() {
        let mut row = SnapProvider::from_spec(
            &SnapProviderSpec::new(
                "t1",
                vec!["profile".to_string()],
                1,
                MissingParamAction::Skip,
                "s",
            )
            .unwrap(),
        );
        assert_eq!(row.timeout(), Duration::from_millis(MIN_TIMEOUT_MS));
        row.timeout_ms = u64::MAX;
        assert_eq!(row.timeout(), Duration::from_millis(MAX_TIMEOUT_MS));
    }

    #[test]
    fn the_reference_check_stops_at_an_identifier_boundary() {
        assert!(referenced("${{ $profile.uid }}", "profile"));
        assert!(referenced("$profile", "profile"));
        assert!(!referenced("${{ $profile_1.uid }}", "profile"));
        assert!(!referenced("${{ profile.uid }}", "profile"));
        assert!(!referenced("${{ $other.uid }}", "profile"));
    }

    #[tokio::test]
    async fn one_reply_wakes_every_waiter_of_the_slot() {
        let registry = Arc::new(SnapFetchRegistry::new());
        let key = (
            "t1".to_string(),
            "profile".to_string(),
            "{}".to_string(),
            "alice".to_string(),
        );
        let req_id = registry.preannounce("t1", "profile", "{}", "alice");
        let resolver = {
            let registry = registry.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                assert!(registry.resolve(&req_id, Some("t1"), Vars::new().with("uid", "u1")));
            })
        };
        let one = registry.fetch(key.clone(), Duration::from_secs(1), |_| {});
        let two = registry.fetch(key, Duration::from_secs(1), |_| {});
        let (one, two) = tokio::join!(one, two);
        resolver.await.unwrap();
        assert_eq!(one.unwrap().get::<String>("uid").as_deref(), Some("u1"));
        assert_eq!(two.unwrap().get::<String>("uid").as_deref(), Some("u1"));
        assert!(registry.pending_keys().is_empty());
    }

    #[test]
    fn a_reply_from_another_provider_is_refused() {
        let registry = SnapFetchRegistry::new();
        let req_id = registry.preannounce("t1", "profile", "{}", "alice");
        assert!(!registry.resolve(&req_id, Some("t2"), Vars::new()));
        assert!(registry.resolve(&req_id, Some("t1"), Vars::new().with("uid", "u1")));
        assert!(!registry.resolve("unknown", None, Vars::new()));
    }

    /// The resolved-value cache is scoped to one run, one provider and one
    /// business identity, expires with its TTL, and is dropped when its
    /// provider changes.
    #[test]
    fn the_var_cache_is_scoped_and_expires() {
        let registry = SnapFetchRegistry::new();
        let value = Vars::new().with("uid", "u1");
        registry.remember_var(
            "p1",
            "t1",
            "profile",
            "alice",
            value,
            Duration::from_secs(60),
        );

        let cached = registry.var("p1", "t1", "profile", "alice").unwrap();
        assert_eq!(cached.get::<String>("uid").as_deref(), Some("u1"));
        assert!(registry.var("p2", "t1", "profile", "alice").is_none());
        assert!(registry.var("p1", "t2", "profile", "alice").is_none());
        // A different business identity (another execution's caller
        // authority) reads nothing of this one's answer.
        assert!(registry.var("p1", "t1", "profile", "bob").is_none());

        registry.forget_provider("t1");
        assert!(registry.var("p1", "t1", "profile", "alice").is_none());

        registry.remember_var(
            "p1",
            "t1",
            "profile",
            "alice",
            Vars::new().with("uid", "u2"),
            Duration::ZERO,
        );
        assert!(registry.var("p1", "t1", "profile", "alice").is_none());
    }

    #[test]
    fn the_user_scope_keeps_credentials_out() {
        let owner = ScopePolicy {
            subject: "u1".into(),
            context: [
                ("provider".to_string(), "t1".to_string()),
                ("token".to_string(), "tok".to_string()),
                ("tenant".to_string(), "t1".to_string()),
                ("unit".to_string(), "u9".to_string()),
            ]
            .into_iter()
            .collect(),
            ..ScopePolicy::default()
        };
        let scope = user_scope(&owner);
        assert_eq!(scope["subject"], serde_json::json!("u1"));
        assert_eq!(scope["tenant"], serde_json::json!("t1"));
        assert_eq!(scope["unit"], serde_json::json!("u9"));
        assert!(scope.get("provider").is_none());
        assert!(scope.get("token").is_none());
    }
}
