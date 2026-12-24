//! Where the generated tests are written.

use super::*;
use pretty_assertions::assert_eq;

/// Gradle compiles `src/commonTest/kotlin` only, whichever folder of `commonMain` the sources
/// were sent to.
#[test]
fn tests_land_in_the_common_test_source_set() {
    for output in ["commonMain", "commonMain/kotlin"] {
        let src = tempfile::tempdir().expect("temp dir");
        let mut schema = ModuleSchema::new("shop");
        schema.models = vec![Model::new("Widget")];
        let generator = MobileGenerator::new("com.test").expect("templates are valid");

        let result = generate_tests(&generator, &schema, &src.path().join(output))
            .expect("generation succeeds");

        let package = src.path().join("commonTest/kotlin/com/test/generated/shop");
        assert_eq!(
            result.generated_files,
            [
                package.join("application/validators/WidgetValidatorTest.kt"),
                package.join("presentation/state/WidgetListViewModelTest.kt"),
                package.join("infrastructure/api/WidgetApiClientTest.kt"),
            ],
            "sources sent to {output}"
        );
    }
}

#[test]
fn a_kotlin_folder_above_the_project_is_not_a_source_set() {
    assert_eq!(
        test_output_dir(Path::new("/work/kotlin/app/src/commonMain")),
        Path::new("/work/kotlin/app/src/commonTest")
    );
    assert_eq!(
        test_output_dir(Path::new("/app/src/commonMain/kotlin/com/test")),
        Path::new("/app/src/commonTest/kotlin/com/test")
    );
}

#[test]
fn an_output_outside_a_source_set_gets_its_tests_beside_it() {
    assert_eq!(
        test_output_dir(Path::new("/tmp/preview")),
        Path::new("/tmp/commonTest")
    );
}
