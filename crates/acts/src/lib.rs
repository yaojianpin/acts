//! A lightweight, fast, tiny, extensiable workflow engine
//!
//! [`Engine::builder`] starts an engine from a workflow model. The started
//! [`Engine`] owns its runtime, and the runtime owns the durable store and the
//! kernel that drives every run: a run is an aggregate in the store, and each
//! transition (an act's effect, a client action, a timer) is a commit against
//! that aggregate. The `procs`/`tasks`/`vars` rows are a read model projected
//! from the aggregates; `proc:get` answers from those rows, and its task read
//! re-projects a run whose rows lag its aggregate first.
//!
//! `cache_cap` bounds the runs in flight at once — runs started and not yet
//! terminal. A start beyond it is parked (its aggregate and `None` process row
//! exist, but it runs no hop) until a settled run frees a slot; the parked run
//! with the oldest `#created` stamp is admitted first. A negative value means
//! no bound.

// `include_str!` is resolved against this file when the crate is built, and the
// crate is also built from the tarball `cargo package` makes — whose root is
// `crates/acts`, where `../../../README.md` does not exist. The README the crate
// ships is the one beside its manifest.
#![doc = include_str!("../README.md")]

mod acl;
mod builder;
pub mod caps {
    pub use crate::scheduler::shell::caps::Capability;
    pub use crate::scheduler::shell::caps::effect::{
        DefinitionBinding, EffectKey, EffectObservation, EffectOutcome, EffectRequest,
        EffectRunner, ResolvedEffect,
    };
    pub use crate::scheduler::shell::caps::services::CapServices;
}

/// The stable read surface of a running evaluation.
///
/// A port or package receives these values from the kernel; an embedder reads
/// them, but the kernel remains their only constructor. The surface is
/// deliberately narrower than the shell: it names the run/scope/task types a
/// port may inspect, not the internal handles they are built over.
pub mod runtime {
    pub use crate::scheduler::{Context, Scope, ScopeNode, ScopeSpec, ScopeTask, TaskState};
}

mod channel;
mod config;
mod engine;
mod env;
mod error;
mod event;
pub mod export;
mod ingress;
mod model;
mod package;
mod plugin;
mod scheduler;
mod signal;
#[cfg(feature = "snap")]
mod snap;
mod store;
#[cfg(any(test, feature = "test-utils"))]
pub mod testing;
/// The declared-UI request pipeline: the [`UiProvider`] abstraction, the
/// provider registry and the gated `ui:fetch`/`ui:data` forwards. The
/// dialects themselves are plugins (`acts-plugin-ui`); the `ui` feature
/// compiles this surface in (default) — `default-features = false` builds
/// an engine that carries no ui code at all.
#[cfg(feature = "ui")]
pub mod ui;
mod utils;
mod validator;

#[cfg(test)]
mod tests;

use parking_lot::RwLock;
use std::sync::Arc;

/// The engine crate's version (`CARGO_PKG_VERSION`) — what `sys:status`
/// reports as `version`, and what an external report (a benchmark, a
/// deployment probe) can label its numbers with without re-deriving it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub use crate::scheduler::{Context, HealthState, SchedulerHealth};
#[cfg(feature = "acl")]
pub use acl::user::{
    ACCESS_TOKEN_TTL_SECS, ADMIN_PASSWORD_ENV, ADMIN_USER, AclOptions, AclSession, AclTombstone,
    AclUser, AclUsers, DEFAULT_ADMIN_PASSWORD, REFRESH_TOKEN_TTL_SECS, SessionState, UserAcl,
};
pub use acl::{
    ACTION_DISABLE_USER, ACTION_ENABLE_USER, ACTION_LOGIN, ACTION_LOGOUT, ACTION_LOGOUT_USER,
    ACTION_REFRESH, ACTION_SETUSER, ACTION_SUBSCRIBE, ACTION_WHOAMI, ANONYMOUS_ROLE, AccessControl,
    AclError, AnonymousAcl, AuthenticationResult, CATALOG_GROUPS, DisabledAcl, LoginTokens,
    Principal, ScopePolicy, UserPolicy, UserSpec, action_catalog, carries_own_credential,
};
#[cfg(feature = "ui")]
pub use acl::{ACTION_UI_DATA, ACTION_UI_FETCH, ACTION_UI_GET, ACTION_UI_PUBLISH, ACTION_UI_RM};
pub use builder::EngineBuilder;
pub use caps::Capability;
pub use config::{Config, ConfigLog, DEFAULT_LOG_MAX_FILES, MissingParamAction};
pub use engine::{EffectResolution, EffectUnknown, Engine, ShadowDeliveryAudit};
pub use env::{ActFunction, ActUserVar};
pub use error::{ActError, Error};
pub use event::{Action, Event, Message, MessageState};
pub use export::actions;
pub use export::error::{
    ExternalCode, ExternalError, INTERNAL_MESSAGE, new_correlation_id, safe_text,
};
pub use export::{
    CpuStatus, Executor, HealthStatus, LoopStatus, MemoryStatus, ProcessCounts, RunHandle,
    RunOutcome, StorageStatus, StoreWriterStatus, SystemStatus,
};
pub use ingress::{
    ActionPermit, AdmissionReject, Ingress, IngressConfig, Level, Metrics, ParsePermit, Profile,
    ProfileOverride, SecurityConfig, SubscriptionKey, SubscriptionLease, SubscriptionLimitsConfig,
    SubscriptionRegistry, SubscriptionReject, TRANSPORT_GRPC, TRANSPORT_NATS, TRANSPORT_WEB,
    class_of, resolve_level,
};
pub use model::*;
pub use package::{
    ActPackage, ActPackageCatalog, ActPackageDefinition, ActPackageRuntime, ActResource, ActRunAs,
};
pub use plugin::{
    ActPlugin, InflightCounter, InflightGuard, RunningTransport, ShutdownConfig,
    TransportDrainReport,
};
pub use signal::Signal;
#[cfg(feature = "snap")]
pub use snap::{
    DEFAULT_TIMEOUT_MS, MAX_NAME_BYTES, MAX_TIMEOUT_MS, MIN_TIMEOUT_MS, SnapProvider,
    SnapProviderSpec,
};
pub use store::*;
pub use tokio_util::sync::CancellationToken;
#[cfg(feature = "ui")]
pub use ui::{UiAccess, UiContext, UiProvider, UiRequest, UiSource};
pub type Result<T> = std::result::Result<T, ActError>;

pub(crate) use crate::scheduler::NodeKind;
#[cfg(test)]
pub(crate) use crate::scheduler::TaskState;
pub(crate) type ShareLock<T> = Arc<RwLock<T>>;
pub(crate) use package::Package;

pub use channel::{Channel, ChannelOptions};
