---
id: 01M9AHD828FYD296PD6WA7P87R
number: 9
title: "Generated integration tests count a skipped run as a pass, call paths without the module segment, and send no credentials, so they prove nothing"
type: bug
status: done
priority: p3
reporter: faridlab
labels: [schema-generator, tests, integration-test]
created: 2026-12-08T09:58:00Z
updated: 2026-12-08T18:00:00Z
---

Found in v0.44.2 while regenerating a consumer service in full.

## Problem

The integration-test generator writes one live-server CRUD suite per model (`tests/integration/tests/<model>_api_test.rs`) plus a shared harness (`crud_test_base.rs`, `integration/framework.rs`). The suites cannot fail for the reasons a user would want them to fail:

1. **Skipped counts as success.** When the server is unreachable, or `GET <collection>` answers 404, every case is reported as `SKIPPED` through `TestResult::success`. With no server at all, 58 tests passed in 0.01 s. With the stack running but the generic routes not mounted (a 404), they also pass. A green count means nothing, in CI or locally.
2. **The paths omit the module segment.** Suites call `/api/v1/<plural>`. Routes mount under the Postgres schema name (`/api/v1/<schema>/<plural>`), which is what the OpenAPI generator writes. In the real service the OpenAPI document says `/api/v1/reelay/consent_texts` while the suite calls `/api/v1/consent_texts`, so the two disagree. Where the routes are mounted under the segment, the suite gets a 404, which turns into a skip (see 1).
3. **No credentials are sent.** The harness only adds headers a caller passes in, and every generated call passes `None`. Any guarded route answers 401, which is reported as a failure of the route and not of the test setup. There is no token option at all.

## Reproduction

1. Generate with `metaphor-schema generate . --force -t integration-test` for a model in a non-`public` schema.
2. Run `API_BASE_URL=http://127.0.0.1:1 cargo test --test integration_tests`.
3. Result: all tests pass, each with details `SKIPPED: API server not reachable...`. Start the real service (where the generic CRUD routes are not mounted, or are mounted under the module segment) and run again: still all pass, now with `SKIPPED: Routes not registered...`.

Generated code (from `crud_test_base.rs`):

```rust
fn skipped_result(&self, test_name: &str, reason: &str) -> TestResult {
    TestResult::success(test_name, &format!("SKIPPED: {}", reason))
}
```

and in a model suite: `CrudTestConfig::new("/api/v1/consent_texts", "ConsentText")`.

## Where in v0.44.2

All in `src/generators/integration_test.rs`:

- `generate_crud_test_base`, `skipped_result`, lines 418-424: returns `TestResult::success`.
- `check_server_status`, lines 372-398: `routes_registered = response.status_code != 404`.
- `run_all`, lines 769-800: the two early returns that push four `skipped_result` entries each (lines 786-799) when the server is unreachable or the routes are not registered.
- `generate_entity_test`, line 1156: `CrudTestConfig::new("/api/v1/{}", ...)` built from the collection name only; and `generate`, line 1591: `entity_paths` map with `format!("/api/v1/{}", table)`, used to seed parent rows.
- `src/generators/openapi.rs`, `mount_segment` (line 64) and `mounted_base_path` (line 78): the shared helper whose doc comment says every generator that writes a route path or a client path must read the segment from it. The integration-test generator does not call it.
- `integration/framework.rs` template (`generate_framework`), `ApiTest::send`, lines 1481-1496: no `Authorization` header, no token read from the environment.

## Expected

- A run that skipped nothing but could not reach the server fails (or the whole suite is `#[ignore]`d unless an explicit environment variable such as `API_BASE_URL` is set, so no one reads a skip as a pass). A skip is never reported as a success, and a 404 on the collection is a failure.
- Paths use the same module segment as the routes and the OpenAPI document.
- The harness reads a bearer token from the environment (for example `API_TOKEN`) and sends it on every request, and fails with a clear message when the route answers 401.

## Suggested fix

- Add a `TestResult::skipped` (a third state) and make the test function fail when any result is skipped unless `ALLOW_SKIP=1`; or mark the generated tests `#[ignore = "needs a running server"]`.
- Build the base path with `crate::generators::openapi::mount_segment(model.schema.as_deref())` in `generate_entity_test` and in the `entity_paths` map, so the three outputs agree.
- In `ApiTest`, read `API_TOKEN` once and add `Authorization: Bearer <token>` in `send`.
- Add a test that a generated suite for a model in schema `organization` contains `/api/v1/organization/` and no `SKIPPED` success path.

## Resolution

Fixed in commit `e2ad482`, released in 0.44.3. Tests that fail on the old code and pass with the fix:

- generators::integration_test::tests::suite_paths_carry_the_schema_segment_like_the_openapi_document
- generators::integration_test::tests::a_skip_is_never_reported_as_a_success
- generators::integration_test::tests::the_harness_sends_a_bearer_token_from_api_token
