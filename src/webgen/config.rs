//! Configuration for webapp code generation

use crate::webgen::{Error, Result};
use std::path::{Path, PathBuf};

/// The module segment a module's REST routes mount under, read from its schema index
/// (`<schema_dir>/models/index.model.yaml`).
///
/// The index stamps two names: `module:` (the logical module name) and `schema:` (the Postgres
/// schema the module owns). Routes mount under the schema, as the OpenAPI document says (see
/// [`crate::generators::openapi::mount_segment`]), and the two names differ in places
/// (`module: assets`, `schema: asset`; `module: payment-gateway`, `schema: payment_gateway`),
/// so the schema wins. `module:` is the fallback for an index whose schema is missing, empty or
/// `public`. Returns `None` when the index is missing, unreadable, or declares neither.
///
/// The fallback is spelled the way a mount is: a service nests a module's routes under an
/// identifier (`/api/v1/serpa_service`), never under a dashed project name, so `module:
/// serpa-service` resolves to `serpa_service`. Left dashed, every client of that module would
/// call a path nothing serves.
pub(crate) fn read_schema_module_name(schema_dir: &Path) -> Option<String> {
    let (module, schema) = read_index_names(schema_dir)?;
    crate::generators::openapi::mount_segment(schema.as_deref())
        .map(str::to_string)
        .or_else(|| {
            module
                .map(|m| m.trim().replace('-', "_"))
                .filter(|m| !m.is_empty())
        })
}

/// The `module:` and `schema:` names of a module's schema index, as written.
pub(crate) fn read_index_names(schema_dir: &Path) -> Option<(Option<String>, Option<String>)> {
    #[derive(serde::Deserialize)]
    struct IndexHeader {
        module: Option<String>,
        schema: Option<String>,
    }
    let path = schema_dir.join("models/index.model.yaml");
    let content = std::fs::read_to_string(path).ok()?;
    let header: IndexHeader = serde_yaml::from_str(&content).ok()?;
    Some((header.module, header.schema))
}

/// Code generation target
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Generate all webapp code
    All,
    /// Generate React Query hooks
    Hooks,
    /// Generate Zod validation schemas
    Schemas,
    /// Generate form components
    Forms,
    /// Generate CRUD pages
    Pages,
    /// Generate types from proto (already done by buf)
    Types,
    /// Generate workflow UI components
    Workflows,
    /// Generate state machine UI components
    StateMachines,
    /// Generate routing and navigation
    Routing,
    /// Generate enhanced CRUD (uses YAML schemas)
    EnhancedCrud,
    /// Generate DDD domain layer (entity types, Zod schemas, services, commands, queries, events, specifications)
    Domain,
    /// Generate presentation layer (forms, tables, pages, detail views)
    Presentation,
    /// Generate application layer (use cases, app services)
    Application,
    /// Generate infrastructure layer (API clients, repository implementations)
    Infrastructure,
    /// Generate PURE, framework-free domain contracts (entity types, Zod schemas,
    /// enums, DTOs, repository ports). No React/Mantine/TanStack. Opt-in only —
    /// never included by `all`. Consumed by webapps that hand-write their own
    /// (Mantine/TanStack) phenotype on top of the generated genotype.
    Contracts,
}

impl Target {
    /// Parse target string to Target
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "all" => Some(Self::All),
            "hooks" => Some(Self::Hooks),
            "schemas" | "zod" => Some(Self::Schemas),
            "forms" => Some(Self::Forms),
            "pages" | "crud" => Some(Self::Pages),
            "types" => Some(Self::Types),
            "workflows" | "workflow" => Some(Self::Workflows),
            "state-machines" | "state-machine" | "states" => Some(Self::StateMachines),
            "routing" | "routes" | "nav" => Some(Self::Routing),
            "enhanced" | "enhanced-crud" => Some(Self::EnhancedCrud),
            "domain" | "ddd" => Some(Self::Domain),
            "presentation" | "ui" => Some(Self::Presentation),
            "application" | "app" | "usecases" => Some(Self::Application),
            "infrastructure" | "infra" | "api" => Some(Self::Infrastructure),
            "contracts" | "pure" | "genotype" => Some(Self::Contracts),
            _ => None,
        }
    }

    /// Parse comma-separated targets
    pub fn from_targets(targets: &str) -> Vec<Self> {
        let mut result = Vec::new();
        for target in targets.split(',') {
            let target = target.trim();
            if let Some(t) = Self::parse(target) {
                if !result.contains(&t) {
                    result.push(t);
                }
            }
        }
        // If "all" is specified, return all targets including new Clean Architecture layers
        if result.contains(&Self::All) {
            vec![
                // Legacy basic targets
                Self::Hooks,
                Self::Schemas,
                Self::Forms,
                Self::Pages,
                Self::Types,
                Self::Workflows,
                Self::StateMachines,
                Self::Routing,
                // Clean Architecture layers (schema-driven)
                Self::Domain,
                Self::Application,
                Self::Presentation,
                Self::Infrastructure,
            ]
        } else {
            result
        }
    }

    /// Get target directory name
    pub fn dir_name(&self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Hooks => "hooks",
            Self::Schemas => "validators",
            Self::Forms => "components",
            Self::Pages => "pages",
            Self::Types => "types",
            Self::Workflows => "workflows",
            Self::StateMachines => "state-machines",
            Self::Routing => "routing",
            Self::EnhancedCrud => "enhanced",
            Self::Domain => "domain",
            Self::Presentation => "presentation",
            Self::Application => "application",
            Self::Infrastructure => "infrastructure",
            Self::Contracts => "domain",
        }
    }

    /// Check if target is an enhanced generation target (uses YAML schemas)
    pub fn is_enhanced(&self) -> bool {
        matches!(
            self,
            Self::Workflows
                | Self::StateMachines
                | Self::Routing
                | Self::EnhancedCrud
                | Self::Domain
                | Self::Presentation
                | Self::Application
                | Self::Infrastructure
                | Self::Contracts
        )
    }
}

/// Configuration for webapp code generation
#[derive(Debug, Clone)]
pub struct Config {
    /// Module name (e.g., "sapiens", "katalog")
    pub module: String,

    /// Generation targets
    pub targets: Vec<Target>,

    /// Entity filter (only generate for specific entity)
    pub entity_filter: Option<String>,

    /// Output directory (default: apps/webapp/src)
    pub output_dir: PathBuf,

    /// Proto modules directory (default: libs/modules)
    pub modules_dir: PathBuf,

    /// Explicit schema directory override. When set, this is used directly as
    /// the schema root (containing `models/`, `hooks/`, …) instead of deriving
    /// it from `modules_dir/{module}/schema`. Lets the logical module name stay
    /// clean (e.g. `bersihir`) while the schema lives elsewhere (e.g.
    /// `apps/bersihir-service/schema`).
    pub schema_dir_override: Option<PathBuf>,

    /// Domain import path pattern (default: @webapp/domain/{module})
    pub domain_import_pattern: String,

    /// Import root alias used by generated application/infrastructure code when
    /// referencing the generated tree (default: `@webapp`). Set to the alias the
    /// consuming app exposes for its generated folder, e.g. `@/generated`.
    pub import_root: String,

    /// Whether to also emit gRPC clients (nice-grpc-web). Off by default; the
    /// REST API client is always generated. Enable only for gRPC-web backends.
    pub enable_grpc: bool,

    /// Whether this module's collections mount at the API root
    /// (`/api/v1/{collection}`, no module segment) — true for the product
    /// module, false for backbone modules (`/api/v1/{module}/{collection}`).
    pub api_root: bool,

    /// Dry run - show what would be generated without writing files
    pub dry_run: bool,

    /// Force overwrite existing files
    pub force: bool,

    /// Remove the generated files of this module that the run did not write (on by default;
    /// see [`crate::webgen::prune`]).
    pub prune: bool,
}

impl Config {
    /// Create a new config for a module
    pub fn new(module: impl Into<String>) -> Self {
        let module = module.into();
        Self {
            module,
            targets: vec![Target::All],
            entity_filter: None,
            output_dir: PathBuf::from("apps/webapp/src"),
            modules_dir: PathBuf::from("libs/modules"),
            schema_dir_override: None,
            domain_import_pattern: "@webapp/domain/{module}".to_string(),
            import_root: "@webapp".to_string(),
            enable_grpc: false,
            api_root: false,
            dry_run: false,
            force: false,
            prune: true,
        }
    }

    /// Set generation targets
    pub fn with_targets(mut self, targets: Vec<Target>) -> Self {
        self.targets = targets;
        self
    }

    /// Set generation targets from string
    pub fn with_targets_str(mut self, targets: &str) -> Self {
        self.targets = Target::from_targets(targets);
        self
    }

    /// Set entity filter
    pub fn with_entity(mut self, entity: Option<String>) -> Self {
        self.entity_filter = entity;
        self
    }

    /// Set output directory
    pub fn with_output_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.output_dir = dir.into();
        self
    }

    /// Set modules directory
    pub fn with_modules_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.modules_dir = dir.into();
        self
    }

    /// Set an explicit schema directory override
    pub fn with_schema_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.schema_dir_override = dir;
        self
    }

    /// Set the import root alias for generated app/infrastructure imports
    pub fn with_import_root(mut self, root: impl Into<String>) -> Self {
        self.import_root = root.into();
        self
    }

    /// Enable/disable gRPC client generation
    pub fn with_grpc(mut self, enable: bool) -> Self {
        self.enable_grpc = enable;
        self
    }

    /// Mark this module as the API root (collections at `/api/v1/{collection}`).
    pub fn with_api_root(mut self, api_root: bool) -> Self {
        self.api_root = api_root;
        self
    }

    /// Set domain import pattern
    pub fn with_domain_import_pattern(mut self, pattern: String) -> Self {
        self.domain_import_pattern = pattern;
        self
    }

    /// Set dry run mode
    pub fn with_dry_run(mut self, dry_run: bool) -> Self {
        self.dry_run = dry_run;
        self
    }

    /// Set force mode
    pub fn with_force(mut self, force: bool) -> Self {
        self.force = force;
        self
    }

    /// Set whether stale generated files are removed after generation
    pub fn with_prune(mut self, prune: bool) -> Self {
        self.prune = prune;
        self
    }

    /// Validate the configuration
    pub fn validate(&self) -> Result<()> {
        if self.module.is_empty() {
            return Err(Error::InvalidModule(
                "Module name cannot be empty".to_string(),
            ));
        }

        // Check if module name is valid (alphanumeric and underscores)
        if !self.module.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return Err(Error::InvalidModule(format!(
                "Invalid module name '{}': only alphanumeric characters and underscores allowed",
                self.module
            )));
        }

        Ok(())
    }

    /// Get the proto directory for this module
    pub fn proto_dir(&self) -> PathBuf {
        self.modules_dir.join(&self.module).join("proto")
    }

    /// Get the schema directory for this module
    pub fn schema_dir(&self) -> PathBuf {
        match &self.schema_dir_override {
            Some(dir) => dir.clone(),
            None => self.modules_dir.join(&self.module).join("schema"),
        }
    }

    /// Get the domain import path for this module
    pub fn domain_import_path(&self) -> String {
        self.domain_import_pattern.replace("{module}", &self.module)
    }

    /// The module segment used in generated REST client base paths.
    ///
    /// A module is addressed on the CLI by its crate/project key (e.g.
    /// `backbone_sapiens`, because hyphenated project names must be passed
    /// with underscores), but REST routes are namespaced by the module's
    /// **Postgres schema name** declared in the schema index
    /// (`<schema>/models/index.model.yaml`, its `schema:` field, falling back to
    /// `module:`; e.g. `sapiens`). This resolves the segment from that index, so a generation
    /// invoked as `backbone_sapiens` still emits clients for
    /// `/api/v1/sapiens/{collection}`. When no index declares a name the
    /// configured module name is used as-is.
    ///
    /// Returns an empty string for the API-root (product) module — its
    /// collections mount at `/api/v1/{collection}` with no module segment.
    pub fn url_segment(&self) -> String {
        if self.api_root {
            return String::new();
        }
        read_schema_module_name(&self.schema_dir()).unwrap_or_else(|| self.module.clone())
    }
}

impl Default for Config {
    fn default() -> Self {
        Self::new("sapiens")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Create a unique temp schema dir with the given `models/index.model.yaml`
    /// body (`None` = create the dir without an index). Returns the schema dir.
    fn temp_schema_dir(index_body: Option<&str>) -> PathBuf {
        // A per-process counter, not the clock: tests run in parallel and the clock's
        // resolution lets two of them pick the same directory and read each other's index.
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "webgen-config-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let models = dir.join("models");
        std::fs::create_dir_all(&models).expect("create temp schema models dir");
        if let Some(body) = index_body {
            std::fs::write(models.join("index.model.yaml"), body).expect("write index");
        }
        dir
    }

    #[test]
    fn url_segment_uses_schema_index_module_name_over_crate_key() {
        // Shape mirrors a real backbone module index: comments, both stamped
        // fields, and unrelated keys below the header.
        let dir = temp_schema_dir(Some(
            "# Sapiens User Management System - Module Index Schema\nmodule: sapiens\nversion: 2\nschema: sapiens\n\nshared_types: []\n",
        ));
        let config = Config::new("backbone_sapiens").with_schema_dir(Some(dir.clone()));
        assert_eq!(config.url_segment(), "sapiens");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn url_segment_falls_back_to_schema_field_when_module_missing() {
        let dir = temp_schema_dir(Some("version: 2\nschema: bucket\n"));
        let config = Config::new("backbone_bucket").with_schema_dir(Some(dir.clone()));
        assert_eq!(config.url_segment(), "bucket");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn url_segment_falls_back_to_module_name_without_index() {
        // Schema dir exists but carries no index (product-service shape).
        let with_dir = temp_schema_dir(None);
        let config = Config::new("backbone_selling").with_schema_dir(Some(with_dir.clone()));
        assert_eq!(config.url_segment(), "backbone_selling");
        std::fs::remove_dir_all(with_dir).ok();

        // Schema dir absent entirely (derived default path that doesn't exist).
        let config = Config::new("backbone_catalog");
        assert_eq!(config.url_segment(), "backbone_catalog");
    }

    #[test]
    fn url_segment_follows_the_schema_routes_mount_under() {
        // Where the logical name and the Postgres schema differ, the service mounts by the
        // schema; a client built on the module name calls a path nothing serves.
        for (index, expected) in [
            ("module: assets\nschema: asset\n", "asset"),
            (
                "module: payment-gateway\nschema: payment_gateway\n",
                "payment_gateway",
            ),
            // No usable schema: the module name is the only name there is.
            ("module: orders\nschema: \"\"\n", "orders"),
            ("module: orders\nschema: public\n", "orders"),
            // A dashed module name with no schema mounts as an identifier.
            ("module: serpa-service\nversion: 2\n", "serpa_service"),
            ("module: serpa-service\nschema: public\n", "serpa_service"),
        ] {
            let dir = temp_schema_dir(Some(index));
            let config = Config::new("backbone_x").with_schema_dir(Some(dir.clone()));
            assert_eq!(config.url_segment(), expected, "{index}");
            std::fs::remove_dir_all(dir).ok();
        }
        // The same rule the OpenAPI document mounts its paths by.
        assert_eq!(
            crate::generators::openapi::mount_segment(Some("asset")),
            Some("asset")
        );
        assert_eq!(crate::generators::openapi::mount_segment(Some("")), None);
        assert_eq!(
            crate::generators::openapi::mount_segment(Some("public")),
            None
        );
    }

    #[test]
    fn url_segment_is_empty_for_api_root_module() {
        let dir = temp_schema_dir(Some("module: sapiens\nschema: sapiens\n"));
        let config = Config::new("backbone_sapiens")
            .with_schema_dir(Some(dir.clone()))
            .with_api_root(true);
        assert_eq!(config.url_segment(), "");
        std::fs::remove_dir_all(dir).ok();
    }
}
