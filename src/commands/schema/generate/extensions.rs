//! The extension-file layout's write-time pass (ADR-0031).
//!
//! A module that uses the layout (`generators: extensions: true`) keeps no hand code in a
//! generated file. Two things then have to be declared by the generator, because they live on
//! disk rather than in the schema:
//!
//! - a directory's `mod.ext.rs` is pulled into its generated `mod.rs` (or `lib.rs` for `src/`)
//!   with `include!`, so the `pub mod` and `pub use` lines it holds for the directory's
//!   hand-written files resolve against that directory. Declarations stay explicit there: a
//!   hand file nothing declares is not compiled, and a declaration keeps its attributes;
//! - an item file `<name>.rs` with a `<name>.ext.rs` beside it declares that extension and
//!   re-exports it (`#[path = "<name>.ext.rs"] mod <name>_ext; pub use <name>_ext::*;`).
//!
//! `lib.ext.rs` is wired by the module generator itself, since it extends the module struct.

use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;

use globset::GlobSet;

use crate::generators::GeneratedOutput;

/// Apply the extension layout to the generated files of a module rooted at `output_dir`.
pub(super) fn weave_extensions(generated: &mut GeneratedOutput, output_dir: &Path, _user_owned: &GlobSet) {
    for (path, content) in generated.files.iter_mut() {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        if !name.ends_with(".rs") || !path.starts_with("src") {
            continue;
        }
        let dir = path.parent().unwrap_or(Path::new(""));
        if name == "mod.rs" || name == "lib.rs" {
            if output_dir.join(dir).join("mod.ext.rs").is_file() {
                content.push_str("\n// This directory's extension (hand-written; ADR-0031).\ninclude!(\"mod.ext.rs\");\n");
            }
        } else {
            let stem = &name[..name.len() - 3];
            let ext = format!("{stem}.ext.rs");
            let ext_path = output_dir.join(dir).join(&ext);
            if ext_path.is_file() {
                // An extension holding only impl blocks exports nothing: a glob of it would be an
                // unused import. Unreadable, it is re-exported as before.
                let exports = std::fs::read_to_string(&ext_path).map_or(true, |text| declares_public_item(&text));
                let reexport = if exports { format!("pub use {stem}_ext::*;\n") } else { String::new() };
                content.push_str(&format!(
                    "\n// This file's extension (hand-written; ADR-0031).\n#[path = \"{ext}\"]\nmod {stem}_ext;\n{reexport}"
                ));
            }
        }
    }
}

/// Whether an extension file declares a public item at its top level (`pub fn`, `pub struct`,
/// `pub use`, `pub(crate) ...`), so a glob re-export of it names something.
fn declares_public_item(text: &str) -> bool {
    text.lines().any(|line| line.starts_with("pub ") || line.starts_with("pub("))
}

/// The generated Rust files whose copy on disk still holds hand code in a CUSTOM zone, in any
/// of the merge's marker forms (paired, `START >>>`/`END >>>`, a bare marker running to a blank
/// line, an inline tag): those where merging the disk copy into fresh output would keep
/// anything. A layout module's generated files are written whole, so such a file must not be
/// overwritten until its hand code has moved to an extension file. Run before
/// [`strip_custom_markers`], while the fresh output still carries the zones the merge anchors on.
pub(super) fn files_with_hand_code(generated: &GeneratedOutput, output_dir: &Path, user_owned: &GlobSet) -> Vec<String> {
    let mut out = Vec::new();
    for (path, content) in &generated.files {
        let rel = path.to_string_lossy().replace('\\', "/");
        if !rel.ends_with(".rs") || rel.ends_with(".ext.rs") || user_owned.is_match(&rel) {
            continue;
        }
        let disk = output_dir.join(path);
        if !disk.is_file() {
            continue;
        }
        if let Ok(existing) = std::fs::read_to_string(&disk) {
            if !super::super::merge::hand_code_regions(&existing, content).is_empty() {
                out.push(rel);
            }
        }
    }
    out.sort();
    out
}

/// The generated row-rule guards (`<Entity>RowRules`) a hand-owned `src/lib.rs` never attaches.
/// The generated build attaches each one; a module that owns its build must attach them itself,
/// by building the service with its generated `build_<entity>_service` or with
/// `.with_guard(Arc::new(<Entity>RowRules))`, or the entity's declared rules check nothing.
pub(in crate::commands::schema) fn unattached_guards(
    generated: &GeneratedOutput,
    output_dir: &Path,
    user_owned: &GlobSet,
) -> Vec<String> {
    if !user_owned.is_match("src/lib.rs") {
        return Vec::new();
    }
    let build: String = ["src/lib.rs", "src/lib.ext.rs"]
        .iter()
        .filter_map(|f| std::fs::read_to_string(output_dir.join(f)).ok())
        .collect();
    let mut missing: Vec<String> = generated
        .files
        .values()
        .flat_map(|content| {
            content.lines().filter_map(|l| {
                l.strip_prefix("pub struct ").and_then(|r| r.strip_suffix("RowRules;")).map(|e| format!("{e}RowRules"))
            })
        })
        .filter(|guard| {
            // Whole names only: `MFASessionRowRules` is no mention of `SessionRowRules`.
            let entity = guard.trim_end_matches("RowRules");
            let named = |pattern: String| regex::Regex::new(&pattern).expect("an escaped name is a valid pattern").is_match(&build);
            !named(format!(r"\b{}\b", regex::escape(guard)))
                && !named(format!(r"\bbuild_{}_service\(", regex::escape(&crate::utils::to_snake_case(entity))))
        })
        .collect();
    missing.sort();
    missing.dedup();
    missing
}

/// Remove the CUSTOM marker lines from a layout module's generated files: its hand code lives
/// in extension files, so a generated file carries no zone to edit (ADR-0031). A zone the
/// generator itself fills is never emitted between markers, so only empty markers are removed,
/// together with the comments between them: a zone's own instructions ("add code here",
/// "preserved during regeneration") are false once the zone is gone.
pub(super) fn strip_custom_markers(generated: &mut GeneratedOutput) {
    for (path, content) in generated.files.iter_mut() {
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        if !content.contains("CUSTOM") {
            continue;
        }
        let is_start = |l: &str| l.trim_start().starts_with("// <<< CUSTOM");
        let is_end = |l: &str| l.trim_start().starts_with("// END CUSTOM");
        let lines: Vec<&str> = content.lines().collect();
        let mut kept: Vec<&str> = Vec::with_capacity(lines.len());
        let mut i = 0;
        while i < lines.len() {
            if is_start(lines[i]) {
                // A zone holding nothing but comments goes whole, up to its end marker.
                let body = lines[i + 1..].iter().take_while(|l| l.trim_start().starts_with("//") && !is_end(l) && !is_start(l)).count();
                if lines.get(i + 1 + body).is_some_and(|l| is_end(l)) {
                    i += body + 2;
                    continue;
                }
            }
            if !(is_start(lines[i]) || is_end(lines[i])) {
                kept.push(lines[i]);
            }
            i += 1;
        }
        let mut out = kept.join("\n");
        if content.ends_with('\n') {
            out.push('\n');
        }
        *content = out;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An empty zone's own instructions ("add code here", "preserved during regeneration") go
    /// with its markers: on the layout nothing between them survives a regeneration.
    #[test]
    fn stripping_an_empty_zone_removes_its_instructions_too() {
        let mut generated = GeneratedOutput::new();
        generated.add_file(
            std::path::PathBuf::from("src/presentation/dto/job_dto.rs"),
            "pub struct A;\n\n// <<< CUSTOM DTOs\n// Add custom DTOs specific to Job here.\n// This section will be preserved during regeneration.\n// END CUSTOM\n\npub struct B;\n".to_string(),
        );
        strip_custom_markers(&mut generated);
        let content = &generated.files[&std::path::PathBuf::from("src/presentation/dto/job_dto.rs")];
        assert_eq!(content, "pub struct A;\n\n\npub struct B;\n");
    }

    #[test]
    fn a_hand_owned_build_attaches_a_guard_through_its_guarded_constructor() {
        let dir = std::env::temp_dir().join(format!("unattached-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/lib.rs"),
            "let a = build_post_tag_service(repo.clone());\nlet b = BlogService::with_repository(r).with_guard(Arc::new(BlogRowRules));\n",
        )
        .unwrap();
        let mut generated = GeneratedOutput::new();
        generated.add_file(
            std::path::PathBuf::from("src/application/service/guards.rs"),
            "pub struct PostTagRowRules;\npub struct BlogRowRules;\npub struct TagRowRules;\n".to_string(),
        );
        let mut owned = globset::GlobSetBuilder::new();
        owned.add(globset::Glob::new("src/lib.rs").unwrap());
        let missing = unattached_guards(&generated, &dir, &owned.build().unwrap());
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(missing, ["TagRowRules"]);
    }

    #[test]
    fn a_guard_whose_name_ends_another_is_not_taken_as_attached() {
        let dir = std::env::temp_dir().join(format!("unattached-suffix-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/lib.rs"),
            "let m = MFASessionService::with_repository(r).with_guard(Arc::new(MFASessionRowRules));\nlet s = SessionService::with_repository(r2);\n",
        )
        .unwrap();
        let mut generated = GeneratedOutput::new();
        generated.add_file(std::path::PathBuf::from("src/application/service/guards.rs"), "pub struct MFASessionRowRules;\npub struct SessionRowRules;\n".to_string());
        let mut owned = globset::GlobSetBuilder::new();
        owned.add(globset::Glob::new("src/lib.rs").unwrap());
        let missing = unattached_guards(&generated, &dir, &owned.build().unwrap());
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(missing, ["SessionRowRules"]);
    }
    use globset::{Glob, GlobSetBuilder};

    #[test]
    fn a_directorys_extension_is_included_and_an_items_extension_attached() {
        let root = tempfile::tempdir().unwrap();
        let svc = root.path().join("src/application/service");
        std::fs::create_dir_all(svc.join("verbs")).unwrap();
        for f in ["period_close_service.rs", "user_service.ext.rs", "mod.ext.rs", "verbs/mod.rs", "stray.rs"] {
            std::fs::write(svc.join(f), "").unwrap();
        }
        std::fs::write(svc.join("user_service.ext.rs"), "pub fn user_extra() {}\n").unwrap();
        let mut owned = GlobSetBuilder::new();
        for g in ["src/application/service/period_close_service.rs", "src/application/service/verbs/**", "src/**/*.ext.rs"] {
            owned.add(Glob::new(g).unwrap());
        }
        let owned = owned.build().unwrap();
        let mut generated = GeneratedOutput::new();
        generated.add_file(PathBuf::from("src/application/service/mod.rs"), "pub mod user_service;\n");
        generated.add_file(PathBuf::from("src/application/service/user_service.rs"), "pub type UserService = ();\n");

        weave_extensions(&mut generated, root.path(), &owned);
        let m = &generated.files[&PathBuf::from("src/application/service/mod.rs")];
        assert!(!m.contains("pub mod period_close_service;") && !m.contains("pub mod stray;"), "nothing is declared implicitly: {m}");
        assert!(m.ends_with("include!(\"mod.ext.rs\");\n"), "{m}");
        let u = &generated.files[&PathBuf::from("src/application/service/user_service.rs")];
        assert!(u.contains("#[path = \"user_service.ext.rs\"]\nmod user_service_ext;\npub use user_service_ext::*;"), "{u}");
    }

    #[test]
    fn an_extension_of_impl_blocks_only_is_attached_without_a_glob_re_export() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("src/domain/entity");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("message.ext.rs"), "use super::Message;\n\nimpl Message {\n    pub fn is_read(&self) -> bool { true }\n}\n").unwrap();
        let mut generated = GeneratedOutput::new();
        generated.add_file(PathBuf::from("src/domain/entity/message.rs"), "pub struct Message;\n");
        weave_extensions(&mut generated, root.path(), &GlobSetBuilder::new().build().unwrap());
        let m = &generated.files[&PathBuf::from("src/domain/entity/message.rs")];
        assert!(m.contains("#[path = \"message.ext.rs\"]\nmod message_ext;\n"), "{m}");
        assert!(!m.contains("pub use message_ext::*;"), "an impl-only extension exports nothing: {m}");
    }

    #[test]
    fn a_generated_file_still_holding_hand_code_in_any_zone_form_is_found() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("src/exports")).unwrap();
        let fresh = "pub mod types;\n// <<< CUSTOM SERVICES START >>>\n// <<< CUSTOM SERVICES END >>>\n";
        std::fs::write(root.path().join("src/exports/services.rs"), "pub mod types;\n// <<< CUSTOM SERVICES START >>>\npub trait QueryService {}\n// <<< CUSTOM SERVICES END >>>\n").unwrap();
        std::fs::write(root.path().join("src/exports/events.rs"), fresh).unwrap();
        let mut generated = GeneratedOutput::new();
        generated.add_file(PathBuf::from("src/exports/services.rs"), fresh);
        generated.add_file(PathBuf::from("src/exports/events.rs"), fresh);
        let none = globset::GlobSetBuilder::new().build().unwrap();
        assert_eq!(files_with_hand_code(&generated, root.path(), &none), vec!["src/exports/services.rs".to_string()]);
    }

    #[test]
    fn a_layout_modules_generated_file_carries_no_custom_zone() {
        let mut generated = GeneratedOutput::new();
        generated.add_file(PathBuf::from("src/lib.rs"), "pub mod domain;\n// <<< CUSTOM MODULES\n// END CUSTOM\n    // <<< CUSTOM FIELDS\n    // END CUSTOM\n/// Extend in the `// <<< CUSTOM` zone.\n");
        generated.add_file(PathBuf::from("migrations/x.up.sql"), "-- <<< CUSTOM\n");
        strip_custom_markers(&mut generated);
        assert_eq!(generated.files[&PathBuf::from("src/lib.rs")], "pub mod domain;\n/// Extend in the `// <<< CUSTOM` zone.\n");
        assert_eq!(generated.files[&PathBuf::from("migrations/x.up.sql")], "-- <<< CUSTOM\n", "only Rust files");
    }
}
