pub mod core;
pub mod transform;

#[cfg(test)]
mod tests;

use crate::{
    ActError, Config, Engine, Result, Store, Vars, Workflow, data, scheduler::Context,
    store::DbCollectionIden,
};
use dashmap::DashMap;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::{fmt, sync::Arc};
use tracing::debug;

struct PackageEntry {
    register: ActPackageRegister,
    instance: Mutex<Option<Arc<dyn ActPackage>>>,
}

type SharedPackageEntry = Arc<PackageEntry>;

impl fmt::Debug for PackageEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PackageEntry")
            .field("register", &self.register)
            .finish()
    }
}

#[derive(Clone)]
pub struct Package {
    packages: Arc<DashMap<String, SharedPackageEntry>>,
}

impl fmt::Debug for Package {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Package")
            .field("packages", &self.packages)
            .finish()
    }
}

/// The narrow slice of the runtime a package hook may use when it starts work
/// without a task context ([`ActPackage::start`]).
///
/// A hook does not get the engine. It needs two things: the handle it reads its
/// subject through, and the ability to start a run — and a started run is
/// reported by its process id, the shape `proc:start` returns and the value a
/// hook writes back as [`crate::utils::consts::PROCESS_ID`].
///
/// The concrete runtime type is not part of the public surface, so a signature
/// that named it could not be implemented by a package outside this crate; this
/// trait is what makes the hook implementable at all, and keeps the package API
/// from naming the engine.
#[async_trait::async_trait]
pub trait ActPackageRuntime: Send + Sync {
    /// The store this runtime reads through.
    fn store(&self) -> Arc<Store>;

    /// Start `model` with `options` and return the new process id.
    async fn start(&self, model: &Workflow, options: Vars) -> Result<String>;
}

#[async_trait::async_trait]
pub trait ActPackage: Send + Sync {
    /// create package instance with config
    fn new(config: &Config) -> Result<Self>
    where
        Self: Sized;
    /// get package meta definition
    fn definition() -> ActPackageDefinition
    where
        Self: Sized;
    /// Whether executing this package twice with the same effect key is
    /// provably harmless.
    ///
    /// The declaration is the package author's assertion, and the kernel only
    /// uses it for the A1c recovery path: an executor observation that proves
    /// the effect did not run may re-queue a *declared idempotent* effect.
    /// The default is "not provable", so a package that does not answer keeps
    /// every ambiguous effect in manual reconciliation.
    fn idempotent() -> bool
    where
        Self: Sized,
    {
        false
    }
    /// Normalize the resolved params before they are sent to the client (an
    /// `Irq` act) or handed to [`Self::execute`] (a `Func` act). The default
    /// returns them unchanged.
    ///
    /// A package uses this when a param is a document whose local parts the
    /// engine can fill in: `acts.core.owner` replaces the owner expression's
    /// context atoms with the users they resolved to, so the business system
    /// receives a self-contained request. Validation runs on the declared
    /// params, before this hook.
    async fn prepare_params(
        &self,
        _ctx: &Context,
        params: serde_json::Value,
    ) -> Result<serde_json::Value> {
        Ok(params)
    }

    /// executing with task context
    async fn execute(&self, _ctx: &Context, _params: &serde_json::Value) -> Result<Option<Vars>> {
        Ok(None)
    }
    /// start with non-context, such as workflow event
    async fn start(
        &self,
        _rt: &dyn ActPackageRuntime,
        _params: &serde_json::Value,
        _options: &Vars,
    ) -> Result<Option<Vars>> {
        Ok(None)
    }
}

#[derive(
    Serialize,
    Deserialize,
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    strum::AsRefStr,
    strum::EnumString,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum ActRunAs {
    /// only used internally
    Func,
    /// interrupt request, need to response
    #[default]
    Irq,
    /// message without response
    Msg,
}

#[derive(
    Serialize,
    Deserialize,
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    strum::AsRefStr,
    strum::EnumString,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum ActPackageCatalog {
    /// acts core packages
    Core,

    /// workflow event
    Event,

    /// workflow trace package
    Output,

    /// data transform
    Transform,

    /// form submition
    Form,

    /// AI related for LLMs
    Ai,

    /// the other applications to integrate into acts
    /// such as Store, State, Observability, Pubsub
    #[default]
    App,

    /// the packages for UI, such as Web, Terminal, Mobile
    Ui,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ActPackageDefinition {
    /// package id, used to identify the package
    pub id: &'static str,

    /// package simple name
    pub name: &'static str,

    /// package description
    pub desc: &'static str,

    /// icon name to display in the editor ui
    pub icon: &'static str,

    /// releated doc url to show the help
    pub doc: &'static str,

    /// package version
    pub version: &'static str,

    /// json schema for package params
    pub schema: serde_json::Value,

    /// extra options
    #[serde(default)]
    pub options: Option<serde_json::Value>,

    /// package run as Irq, Msg or Func
    /// Func is only used internally
    pub run_as: ActRunAs,

    /// package resources to the orgnize multiple resources
    /// it is used for the editor ui to search and select the resources
    /// each resource value can fill the special value into the UI
    pub resources: Vec<ActResource>,

    /// package catalog
    pub catalog: ActPackageCatalog,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ActResource {
    pub name: String,
    pub desc: String,
    pub value: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct ActPackageRegister {
    pub meta: fn() -> ActPackageDefinition,
    pub create: fn(config: &Config) -> Result<Arc<dyn ActPackage>>,
    /// The package's own A1c idempotency declaration (`ActPackage::idempotent`).
    pub idempotent: fn() -> bool,
}

impl ActPackageRegister {
    pub(crate) const fn new<T>() -> Self
    where
        T: ActPackage + 'static,
    {
        Self {
            meta: T::definition,
            idempotent: T::idempotent,
            create: (|config: &Config| {
                // let meta = T::definition();
                // jsonschema::validate(&meta.schema, params).map_err(|err| {
                //     ActError::Package(format!(
                //         "package({}) schema validation error: {}",
                //         meta.id, err
                //     ))
                // })?;

                let ret = T::new(config)?;
                Ok(Arc::new(ret) as Arc<dyn ActPackage>)
            }),
        }
    }
}

impl Default for Package {
    fn default() -> Self {
        Self::new()
    }
}

impl Package {
    pub fn new() -> Self {
        Self {
            packages: Arc::new(DashMap::new()),
        }
    }

    pub fn register(&self, id: &str, register: &ActPackageRegister) {
        // Replacing the entry also replaces its instance slot, so an old
        // registration can never initialize a cache entry for a new one.
        self.packages.insert(
            id.to_string(),
            Arc::new(PackageEntry {
                register: register.clone(),
                instance: Mutex::new(None),
            }),
        );
    }

    pub fn get(&self, id: &str) -> Option<ActPackageRegister> {
        self.packages.get(id).map(|entry| entry.register.clone())
    }

    /// Every registration the runtime holds. The start pass uses it to
    /// publish the packages plugins registered from `prepare` (the registry
    /// itself is the record; no second queue exists).
    pub(crate) fn registers(&self) -> Vec<ActPackageRegister> {
        self.packages
            .iter()
            .map(|entry| entry.value().register.clone())
            .collect()
    }

    /// Return the cached instance for a registration, creating it on first use.
    ///
    /// Package constructors are intended to initialize reusable resources (or
    /// leave them to async execution), so this avoids rebuilding a package for
    /// every act/event and lets async packages keep one connection alive.
    pub(crate) fn create(&self, id: &str, config: &Config) -> Result<Arc<dyn ActPackage>> {
        let entry = self
            .packages
            .get(id)
            .ok_or_else(|| ActError::Runtime(format!("cannot find package '{id}'")))?
            .clone();
        let mut instance = entry.instance.lock();

        if let Some(package) = &*instance {
            return Ok(package.clone());
        }

        let package = (entry.register.create)(config)?;
        *instance = Some(package.clone());
        Ok(package)
    }
}

impl ActPackageDefinition {
    pub fn into_data(&self) -> Result<data::Package> {
        let pack = self.clone();
        Ok(data::Package {
            id: pack.id.to_string(),
            name: pack.name.to_string(),
            desc: pack.desc.to_string(),
            icon: pack.icon.to_string(),
            doc: pack.doc.to_string(),
            version: pack.version.to_string(),
            schema: pack.schema.to_string(),
            options: pack.options.map(|v| v.to_string()),
            run_as: pack.run_as,
            resources: serde_json::to_string(&pack.resources)
                .expect("cannot convert ActPackageMeta.resources to json"),
            catalog: pack.catalog,
            content_hash: String::new(),
            create_time: 0,
            update_time: 0,
            timestamp: 0,
            built_in: false,
            v: data::Package::version(),
        })
    }
}

inventory::collect!(ActPackageRegister);

pub async fn init(engine: &Engine) -> Result<()> {
    // The built-in packages are the engine's own registrations, not requests,
    // so they are published as the unrestricted `system` principal — the
    // deployment's policy governs its callers, not the engine's startup.
    let executor = engine.executor(&crate::Principal::unrestricted());
    for register in inventory::iter::<ActPackageRegister> {
        let meta = (register.meta)();
        debug!("package: {}", meta.name);

        let mut pack = meta.into_data()?;
        pack.built_in = true;
        executor.pack().publish(&pack).await?;
        engine.runtime().package().register(meta.id, register);
    }
    Ok(())
}

#[cfg(test)]
mod cached_instance_tests {
    use super::*;
    use serde_json::json;
    #[derive(Clone, Debug)]
    struct CachedPackage;

    #[async_trait::async_trait]
    impl ActPackage for CachedPackage {
        fn new(_config: &Config) -> Result<Self> {
            Ok(Self)
        }

        fn definition() -> ActPackageDefinition {
            ActPackageDefinition {
                id: "test.cached",
                name: "Cached",
                desc: "",
                icon: "",
                doc: "",
                version: "0.1.0",
                schema: json!({}),
                options: None,
                run_as: ActRunAs::Func,
                resources: vec![],
                catalog: ActPackageCatalog::Core,
            }
        }
    }

    #[test]
    fn create_reuses_instance_until_registration_is_replaced() {
        let package = Package::new();
        package.register(
            CachedPackage::definition().id,
            &ActPackageRegister::new::<CachedPackage>(),
        );
        let config = Config::default();

        let first = package.create("test.cached", &config).unwrap();
        let second = package.create("test.cached", &config).unwrap();
        assert!(Arc::ptr_eq(&first, &second));

        package.register(
            CachedPackage::definition().id,
            &ActPackageRegister::new::<CachedPackage>(),
        );
        let third = package.create("test.cached", &config).unwrap();
        assert!(!Arc::ptr_eq(&first, &third));
    }

    #[test]
    fn the_registry_debugs_its_entries() {
        let package = Package::new();
        package.register(
            CachedPackage::definition().id,
            &ActPackageRegister::new::<CachedPackage>(),
        );
        let text = format!("{package:?}");
        assert!(text.contains("Package"), "got: {text}");
        assert!(text.contains("test.cached"), "got: {text}");
        // a missing id is a runtime error, not a panic
        let err = package
            .create("test.missing", &Config::default())
            .map(|_| ())
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("cannot find package 'test.missing'")
        );
    }

    #[derive(Clone, Debug)]
    struct DefaultsPackage;

    #[async_trait::async_trait]
    impl ActPackage for DefaultsPackage {
        fn new(_config: &Config) -> Result<Self> {
            Ok(Self)
        }

        fn definition() -> ActPackageDefinition {
            ActPackageDefinition {
                id: "test.defaults",
                name: "Defaults",
                desc: "",
                icon: "",
                doc: "",
                version: "0.1.0",
                schema: json!({}),
                options: None,
                run_as: ActRunAs::Func,
                resources: vec![],
                catalog: ActPackageCatalog::Core,
            }
        }
    }

    /// A package that implements only the required surface: it is not
    /// declared idempotent, and both hooks answer "nothing to add".
    #[tokio::test]
    async fn the_trait_defaults_answer_nothing() {
        assert!(!<DefaultsPackage as ActPackage>::idempotent());
        let ctx = crate::package::tests::completed_context().await;
        let package = DefaultsPackage::new(&Config::default()).unwrap();
        assert!(package.execute(&ctx, &json!(null)).await.unwrap().is_none());
        let runtime: Arc<crate::scheduler::Runtime> = ctx.runtime.clone();
        assert!(
            package
                .start(&runtime, &json!(null), &Vars::new())
                .await
                .unwrap()
                .is_none()
        );
    }
}
