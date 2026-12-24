//! Which module segment the generated API paths carry.

use super::*;

/// A workspace with a service that owns `shop` and a shared module that owns `backbone_catalog`,
/// whose tables live in the Postgres schema `catalog`.
fn workspace() -> (tempfile::TempDir, Workspace) {
    let root = tempfile::tempdir().expect("temp dir");
    std::fs::write(
        root.path().join("metaphor.yaml"),
        "projects:\n\
         - { name: shop-service, type: backend-service, path: apps/shop-service }\n\
         - { name: backbone-catalog, type: module, path: modules/backbone-catalog }\n",
    )
    .expect("write manifest");
    for (project, index) in [
        ("apps/shop-service", "module: shop\n"),
        (
            "modules/backbone-catalog",
            "module: backbone_catalog\nschema: catalog\n",
        ),
    ] {
        let models = root.path().join(project).join("schema/models");
        std::fs::create_dir_all(&models).expect("create schema dir");
        std::fs::write(models.join("index.model.yaml"), index).expect("write index");
    }
    let workspace = Workspace::load(root.path()).expect("load workspace");
    (root, workspace)
}

#[test]
fn the_services_own_module_has_no_segment_and_its_dependencies_have_their_schema_name() {
    let (root, ws) = workspace();
    let shop = root.path().join("apps/shop-service/schema");
    let catalog = root.path().join("modules/backbone-catalog/schema");

    assert_eq!(api_segment(Some(&ws), &shop, "shop", true), "");
    assert_eq!(
        api_segment(Some(&ws), &catalog, "backbone_catalog", false),
        "catalog"
    );
    // Asking for a shared module by name does not make it the product's own.
    assert_eq!(
        api_segment(Some(&ws), &catalog, "backbone_catalog", true),
        "catalog"
    );
}

#[test]
fn outside_a_workspace_every_module_has_its_segment() {
    let (root, _) = workspace();
    let shop = root.path().join("apps/shop-service/schema");
    assert_eq!(api_segment(None, &shop, "shop", true), "shop");
}
