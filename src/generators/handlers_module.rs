//! Handlers Module Generator
//!
//! The `handlers-module` target writes no file. It used to write a
//! `src/handlers/custom.rs` stub, but the `src/handlers/mod.rs` the `app-state`
//! target writes never declares `mod custom;`, so no build ever compiled the stub:
//! it was an orphan on every regeneration. Declaring it instead would compile a
//! stub that imports `AppState`, axum and serde into every crate whose handlers
//! index is reached, and would break a crate whose `mod.rs` names a file this
//! target did not write. A `custom.rs` an earlier run left is "Safe to edit"
//! hand code, so a regeneration leaves it in place.
//!
//! The target stays a valid name so configs and scripts that list it keep working.

use super::{GenerateError, GeneratedOutput, Generator};
use crate::resolver::ResolvedSchema;

/// The `handlers-module` target: writes nothing (see the module docs).
pub struct HandlersModuleGenerator;

impl HandlersModuleGenerator {
    pub fn new() -> Self {
        Self
    }
}

impl Default for HandlersModuleGenerator {
    fn default() -> Self {
        Self::new()
    }
}

impl Generator for HandlersModuleGenerator {
    fn generate(&self, _schema: &ResolvedSchema) -> Result<GeneratedOutput, GenerateError> {
        Ok(GeneratedOutput::new())
    }

    fn name(&self) -> &'static str {
        "handlers_module"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No `src/handlers/custom.rs`: nothing declares it, so writing it left a file no
    /// build compiles.
    #[test]
    fn writes_no_undeclared_custom_handlers_stub() {
        let schema = crate::ast::ModuleSchema::new("reelay-service");
        let output = HandlersModuleGenerator::new()
            .generate(&ResolvedSchema { schema })
            .unwrap();
        assert!(
            !output
                .files
                .contains_key(&std::path::PathBuf::from("src/handlers/custom.rs")),
            "{:?}",
            output.files.keys().collect::<Vec<_>>()
        );
        assert!(
            output.files.is_empty(),
            "{:?}",
            output.files.keys().collect::<Vec<_>>()
        );
    }
}
