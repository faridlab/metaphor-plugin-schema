//! Codegen manifest (`metaphor.codegen.yaml`) loading.
//!
//! Declares which files the generator must NEVER touch (`user_owned`). The
//! manifest lives at the codegen output root; consumers adopt it by dropping
//! a `metaphor.codegen.yaml` next to their generated tree. Repos that haven't
//! adopted it get an empty [`GlobSet`] and the legacy behavior — generated
//! files are written unconditionally.

use anyhow::{Context, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::Deserialize;
use std::fs;
use std::path::Path;

/// Codegen manifest loaded from `metaphor.codegen.yaml` at the output root.
///
/// Files matching any `user_owned` glob are skipped entirely — the generator
/// does not read, merge, or write them. This is the contract that lets
/// application code own files inside the generator's output tree without
/// losing them on regen.
#[derive(Debug, Default, Deserialize)]
struct CodegenManifest {
    #[serde(default)]
    user_owned: Vec<String>,
    #[serde(default)]
    openapi_vendor: Option<OpenapiVendor>,
    /// The path prefix the app nests the module's generated CRUD routes under, when the app
    /// mounts them itself rather than through the generated routes composer (`""` for the
    /// router's root, `/api` for a prefix). Absent: the composer's `/api/v1/<schema segment>`.
    #[serde(default)]
    crud_mount: Option<String>,
}

/// `openapi_vendor` section of `metaphor.codegen.yaml`. Declares where a consumer
/// app wants its composed modules' generated OpenAPI specs copied to, so they can
/// be embedded and served via Swagger UI. Consumed by `schema openapi-collect`.
#[derive(Debug, Clone, Deserialize)]
pub(super) struct OpenapiVendor {
    /// Destination directory for the vendored specs, relative to the app root.
    pub dest: String,
    /// Module names to vendor (e.g. `backbone-sapiens`). Empty = the app's
    /// `depends_on` from `metaphor.yaml`.
    #[serde(default)]
    pub modules: Vec<String>,
    /// Modules to leave out, applied after the list above is resolved.
    ///
    /// For a module that is pinned but composed nowhere: its generated document
    /// describes routes that do not exist, and a document listing
    /// resolvable-looking paths that 404 is worse than an absent one, because a
    /// consumer cannot tell a wrong path from a permissions problem.
    #[serde(default)]
    pub exclude: Vec<String>,
}

/// Load the `openapi_vendor` section from `metaphor.codegen.yaml` in `output_dir`,
/// or `None` when the manifest or the section is absent.
pub(super) fn load_openapi_vendor(output_dir: &Path) -> Result<Option<OpenapiVendor>> {
    let manifest_path = output_dir.join("metaphor.codegen.yaml");
    if !manifest_path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&manifest_path)
        .with_context(|| format!("Failed to read {}", manifest_path.display()))?;
    let manifest: CodegenManifest = serde_yaml::from_str(&raw)
        .with_context(|| format!("Failed to parse {}", manifest_path.display()))?;
    Ok(manifest.openapi_vendor)
}

/// Load `crud_mount` from `metaphor.codegen.yaml` in `output_dir`, or `None` when the manifest
/// or the key is absent. A prefix must be empty or start with `/`, and must not end with `/`,
/// so a suite path built as `<prefix>/<collection>` is always a well-formed route.
pub(super) fn load_crud_mount(output_dir: &Path) -> Result<Option<String>> {
    let manifest_path = output_dir.join("metaphor.codegen.yaml");
    if !manifest_path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&manifest_path)
        .with_context(|| format!("Failed to read {}", manifest_path.display()))?;
    let manifest: CodegenManifest = serde_yaml::from_str(&raw)
        .with_context(|| format!("Failed to parse {}", manifest_path.display()))?;
    match manifest.crud_mount {
        Some(prefix)
            if !prefix.is_empty() && (!prefix.starts_with('/') || prefix.ends_with('/')) =>
        {
            anyhow::bail!(
                "crud_mount in {} must be \"\" or a path like \"/api\" (leading `/`, no trailing `/`), got {prefix:?}",
                manifest_path.display()
            )
        }
        prefix => Ok(prefix),
    }
}

/// Every extension file (`<name>.ext.rs`, ADR-0031) is user-owned.
const EXTENSION_GLOB: &str = "src/**/*.ext.rs";

fn extension_globs() -> GlobSet {
    let mut builder = GlobSetBuilder::new();
    builder.add(Glob::new(EXTENSION_GLOB).expect("a valid glob"));
    builder.build().expect("a valid glob set")
}

/// Load `metaphor.codegen.yaml` from `output_dir` and compile its
/// `user_owned` patterns into a [`GlobSet`]. Returns an empty `GlobSet` when
/// the manifest is missing — preserving today's behavior for repos that
/// haven't adopted the manifest yet.
pub(super) fn load_user_owned_globs(output_dir: &Path) -> Result<GlobSet> {
    let manifest_path = output_dir.join("metaphor.codegen.yaml");
    if !manifest_path.exists() {
        return Ok(extension_globs());
    }
    let raw = fs::read_to_string(&manifest_path)
        .with_context(|| format!("Failed to read {}", manifest_path.display()))?;
    let manifest: CodegenManifest = serde_yaml::from_str(&raw)
        .with_context(|| format!("Failed to parse {}", manifest_path.display()))?;
    let mut builder = GlobSetBuilder::new();
    // An extension file (ADR-0031) is hand-written by definition, declared or not.
    builder.add(Glob::new(EXTENSION_GLOB).expect("a valid glob"));
    for pattern in &manifest.user_owned {
        let glob = Glob::new(pattern).with_context(|| {
            format!(
                "Invalid user_owned glob in metaphor.codegen.yaml: {}",
                pattern
            )
        })?;
        builder.add(glob);
    }
    builder
        .build()
        .with_context(|| "Failed to compile user_owned glob set")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(body: &str) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("metaphor.codegen.yaml"), body).unwrap();
        root
    }

    /// `crud_mount` is optional: absent means the composer's own mount, `""` the router root,
    /// and a prefix with a trailing slash or no leading one is refused.
    #[test]
    fn crud_mount_is_read_and_checked() {
        let none = manifest("user_owned:\n  - \"src/main.rs\"\n");
        assert_eq!(load_crud_mount(none.path()).unwrap(), None);
        let root = manifest("crud_mount: \"\"\n");
        assert_eq!(load_crud_mount(root.path()).unwrap(), Some(String::new()));
        let api = manifest("crud_mount: \"/api\"\n");
        assert_eq!(
            load_crud_mount(api.path()).unwrap(),
            Some("/api".to_string())
        );
        for bad in ["api", "/api/"] {
            let dir = manifest(&format!("crud_mount: \"{bad}\"\n"));
            assert!(load_crud_mount(dir.path()).is_err(), "{bad}");
        }
        assert_eq!(
            load_crud_mount(tempfile::tempdir().unwrap().path()).unwrap(),
            None
        );
    }
}
