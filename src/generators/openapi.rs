//! OpenAPI specification generator
//!
//! Generates OpenAPI 3.0 specification (JSON/YAML) for the 11 standard Backbone CRUD endpoints.

use super::{GenerateError, GeneratedOutput, Generator};
use crate::ast::{Model, PrimitiveType, TypeRef};
use crate::resolver::ResolvedSchema;
use std::fmt::Write;
use std::path::PathBuf;

/// The read operations of a block of path items, for a model mounted read-only: each item keeps
/// its `get` and its `parameters`, and an item left without a `get` goes whole.
fn reads_only(paths: &str) -> String {
    let indent = |line: &str| line.len() - line.trim_start().len();
    let mut out = String::new();
    let mut items: Vec<Vec<&str>> = Vec::new();
    for line in paths.lines() {
        if !line.trim().is_empty() && indent(line) == 2 {
            items.push(vec![line]);
        } else if let Some(item) = items.last_mut() {
            item.push(line);
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    for item in items {
        let (mut kept, mut keep, mut has_get) = (vec![item[0]], true, false);
        for line in &item[1..] {
            if !line.trim().is_empty() && indent(line) == 4 {
                let key = line.trim();
                keep = key == "get:" || key == "parameters:";
                has_get |= key == "get:";
            }
            if keep {
                kept.push(line);
            }
        }
        if has_get {
            for line in kept {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out
}

/// Generates OpenAPI 3.0 specification
pub struct OpenApiGenerator {
    /// API title
    title: String,
    /// API version
    version: String,
    /// Server URL
    server_url: String,
    /// Split output into multiple files (one per entity)
    split: bool,
}

/// The module segment a Postgres schema's routes mount under (`/api/v1/<segment>/...`): the
/// schema's own name, or none for `public` or a missing or empty schema. Every generator that
/// writes a route path or a client base path reads it from here, so the two cannot disagree.
pub fn mount_segment(schema: Option<&str>) -> Option<&str> {
    schema
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "public")
}

/// The URL path a model's routes are actually mounted under.
///
/// Routes mount beneath their Postgres schema name — `/api/v1/organization/companies`,
/// not `/api/v1/companies` — so a document that omits the segment describes an API
/// that does not answer. The schema is read the same way the SQL generator reads it
/// (`model.schema`), which is what keeps the document and the table in agreement.
///
/// A model in `public` keeps the bare path: it has no module segment to mount under.
fn mounted_base_path(model: &Model, model_plural: &str) -> String {
    mounted_collection_path(model.schema.as_deref(), model_plural)
}

/// The collection path `/api/v1/[<segment>/]<collection>` for a model in `schema`. Other
/// generators that call the routes (the integration-test suites) build their paths here, so
/// they call exactly the path this document lists.
pub(crate) fn mounted_collection_path(schema: Option<&str>, collection: &str) -> String {
    match mount_segment(schema) {
        Some(segment) => format!("/api/v1/{}/{}", segment, collection),
        None => format!("/api/v1/{}", collection),
    }
}

impl OpenApiGenerator {
    pub fn new() -> Self {
        Self {
            title: "Backbone API".to_string(),
            version: "1.0.0".to_string(),
            // A relative base, not an absolute one. No caller configures this,
            // so an absolute default is simply a wrong host in every document
            // it is emitted into; `/` resolves against whatever host serves the
            // document, which is correct everywhere. Override with
            // `with_server_url` when a document must name an external host.
            server_url: "/".to_string(),
            split: false,
        }
    }

    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    pub fn with_version(mut self, version: impl Into<String>) -> Self {
        self.version = version.into();
        self
    }

    pub fn with_server_url(mut self, url: impl Into<String>) -> Self {
        self.server_url = url.into();
        self
    }

    pub fn with_split(mut self, split: bool) -> Self {
        self.split = split;
        self
    }

    fn generate_spec(&self, schema: &ResolvedSchema) -> Result<String, GenerateError> {
        let mut output = String::new();

        // OpenAPI header
        writeln!(output, "openapi: '3.0.3'").unwrap();
        writeln!(output, "info:").unwrap();
        writeln!(output, "  title: {}", self.title).unwrap();
        writeln!(output, "  version: '{}'", self.version).unwrap();
        writeln!(output, "  description: |").unwrap();
        writeln!(output, "    Auto-generated by backbone-cli.").unwrap();
        writeln!(
            output,
            "    This API provides 11 standard CRUD endpoints for each model."
        )
        .unwrap();
        writeln!(output).unwrap();

        // Servers
        writeln!(output, "servers:").unwrap();
        writeln!(output, "  - url: {}", self.server_url).unwrap();
        writeln!(output, "    description: Development server").unwrap();
        writeln!(output).unwrap();

        // Tags
        writeln!(output, "tags:").unwrap();
        for model in &schema.schema.models {
            writeln!(output, "  - name: {}", pluralize(&model.name)).unwrap();
            writeln!(
                output,
                "    description: {} management endpoints",
                model.name
            )
            .unwrap();
        }
        writeln!(output).unwrap();

        // Paths
        writeln!(output, "paths:").unwrap();
        for model in &schema.schema.models {
            let mut paths = String::new();
            self.write_model_paths(&mut paths, model)?;
            output.push_str(&if model.mounts_writes() {
                paths
            } else {
                reads_only(&paths)
            });
        }

        // Components
        writeln!(output, "components:").unwrap();
        writeln!(output, "  schemas:").unwrap();

        // Model schemas FIRST. `write_common_schemas` closes `schemas:` and opens
        // sibling `parameters:`/`responses:`/`requestBodies:` sections, so emitting
        // the model schemas after it would nest them under `requestBodies` instead
        // of `schemas` — leaving every `#/components/schemas/{Model}` $ref dangling.
        for model in &schema.schema.models {
            self.write_model_schemas(&mut output, model, &schema.schema)?;
        }

        // Common schemas (PaginationMeta, Error) + shared parameters/responses/
        // requestBodies. Must come AFTER the model schemas (see note above).
        self.write_common_schemas(&mut output)?;

        // Security schemes
        writeln!(output, "  securitySchemes:").unwrap();
        writeln!(output, "    bearerAuth:").unwrap();
        writeln!(output, "      type: http").unwrap();
        writeln!(output, "      scheme: bearer").unwrap();
        writeln!(output, "      bearerFormat: JWT").unwrap();
        writeln!(output).unwrap();

        // Global security
        writeln!(output, "security:").unwrap();
        writeln!(output, "  - bearerAuth: []").unwrap();

        Ok(output)
    }

    fn write_model_paths(&self, output: &mut String, model: &Model) -> Result<(), GenerateError> {
        let model_snake = to_snake_case(&model.name);
        let model_plural = pluralize(&model_snake);
        let base_path = mounted_base_path(model, &model_plural);
        let tag = pluralize(&model.name);

        // Collection endpoints
        writeln!(output, "  {}:", base_path).unwrap();

        // GET - List
        writeln!(output, "    get:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(output, "      summary: List {}", pluralize(&model.name)).unwrap();
        writeln!(
            output,
            "      description: Get a paginated list of {} with optional filtering and sorting",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(output, "      operationId: list{}", pluralize(&model.name)).unwrap();
        writeln!(output, "      parameters:").unwrap();
        writeln!(
            output,
            "        - $ref: '#/components/parameters/PageParam'"
        )
        .unwrap();
        writeln!(
            output,
            "        - $ref: '#/components/parameters/PerPageParam'"
        )
        .unwrap();
        writeln!(
            output,
            "        - $ref: '#/components/parameters/SortByParam'"
        )
        .unwrap();
        writeln!(
            output,
            "        - $ref: '#/components/parameters/SortOrderParam'"
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Successful response").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(
            output,
            "                $ref: '#/components/schemas/{}List'",
            model.name
        )
        .unwrap();
        writeln!(output, "        '401':").unwrap();
        writeln!(
            output,
            "          $ref: '#/components/responses/Unauthorized'"
        )
        .unwrap();
        writeln!(output).unwrap();

        // POST - Create
        writeln!(output, "    post:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(output, "      summary: Create {}", model.name).unwrap();
        writeln!(output, "      description: Create a new {}", model.name).unwrap();
        writeln!(output, "      operationId: create{}", model.name).unwrap();
        writeln!(output, "      requestBody:").unwrap();
        writeln!(output, "        required: true").unwrap();
        writeln!(output, "        content:").unwrap();
        writeln!(output, "          application/json:").unwrap();
        writeln!(output, "            schema:").unwrap();
        writeln!(
            output,
            "              $ref: '#/components/schemas/Create{}Request'",
            model.name
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '201':").unwrap();
        writeln!(output, "          description: Created").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(
            output,
            "                $ref: '#/components/schemas/{}'",
            model.name
        )
        .unwrap();
        writeln!(output, "        '400':").unwrap();
        writeln!(
            output,
            "          $ref: '#/components/responses/BadRequest'"
        )
        .unwrap();
        writeln!(output, "        '401':").unwrap();
        writeln!(
            output,
            "          $ref: '#/components/responses/Unauthorized'"
        )
        .unwrap();
        writeln!(output).unwrap();

        // Single item endpoint
        writeln!(output, "  {}/{{id}}:", base_path).unwrap();
        writeln!(output, "    parameters:").unwrap();
        writeln!(output, "      - $ref: '#/components/parameters/IdParam'").unwrap();
        writeln!(output).unwrap();

        // GET - Get by ID
        writeln!(output, "    get:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(output, "      summary: Get {} by ID", model.name).unwrap();
        writeln!(output, "      operationId: get{}", model.name).unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Successful response").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(
            output,
            "                $ref: '#/components/schemas/{}'",
            model.name
        )
        .unwrap();
        writeln!(output, "        '404':").unwrap();
        writeln!(output, "          $ref: '#/components/responses/NotFound'").unwrap();
        writeln!(output).unwrap();

        // PUT - Full update
        writeln!(output, "    put:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(output, "      summary: Update {} (full)", model.name).unwrap();
        writeln!(output, "      operationId: update{}", model.name).unwrap();
        writeln!(output, "      requestBody:").unwrap();
        writeln!(output, "        required: true").unwrap();
        writeln!(output, "        content:").unwrap();
        writeln!(output, "          application/json:").unwrap();
        writeln!(output, "            schema:").unwrap();
        writeln!(
            output,
            "              $ref: '#/components/schemas/Update{}Request'",
            model.name
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Updated").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(
            output,
            "                $ref: '#/components/schemas/{}'",
            model.name
        )
        .unwrap();
        writeln!(output, "        '404':").unwrap();
        writeln!(output, "          $ref: '#/components/responses/NotFound'").unwrap();
        writeln!(output).unwrap();

        // PATCH - Partial update
        writeln!(output, "    patch:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(output, "      summary: Update {} (partial)", model.name).unwrap();
        writeln!(output, "      operationId: patch{}", model.name).unwrap();
        writeln!(output, "      requestBody:").unwrap();
        writeln!(output, "        required: true").unwrap();
        writeln!(output, "        content:").unwrap();
        writeln!(output, "          application/json:").unwrap();
        writeln!(output, "            schema:").unwrap();
        writeln!(
            output,
            "              $ref: '#/components/schemas/Patch{}Request'",
            model.name
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Updated").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(
            output,
            "                $ref: '#/components/schemas/{}'",
            model.name
        )
        .unwrap();
        writeln!(output, "        '404':").unwrap();
        writeln!(output, "          $ref: '#/components/responses/NotFound'").unwrap();
        writeln!(output).unwrap();

        // DELETE - Soft delete
        writeln!(output, "    delete:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(output, "      summary: Delete {} (soft)", model.name).unwrap();
        writeln!(output, "      operationId: delete{}", model.name).unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '204':").unwrap();
        writeln!(output, "          description: Deleted").unwrap();
        writeln!(output, "        '404':").unwrap();
        writeln!(output, "          $ref: '#/components/responses/NotFound'").unwrap();
        writeln!(output).unwrap();

        // Bulk create
        writeln!(output, "  {}/bulk:", base_path).unwrap();
        writeln!(output, "    post:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(
            output,
            "      summary: Bulk create {}",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(
            output,
            "      operationId: bulkCreate{}",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(output, "      requestBody:").unwrap();
        writeln!(output, "        required: true").unwrap();
        writeln!(output, "        content:").unwrap();
        writeln!(output, "          application/json:").unwrap();
        writeln!(output, "            schema:").unwrap();
        writeln!(output, "              type: array").unwrap();
        writeln!(output, "              items:").unwrap();
        writeln!(
            output,
            "                $ref: '#/components/schemas/Create{}Request'",
            model.name
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '201':").unwrap();
        writeln!(output, "          description: Created").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(output, "                type: array").unwrap();
        writeln!(output, "                items:").unwrap();
        writeln!(
            output,
            "                  $ref: '#/components/schemas/{}'",
            model.name
        )
        .unwrap();
        self.write_bulk_collection_ops(output, model, &tag);
        writeln!(output).unwrap();

        // Upsert
        writeln!(output, "  {}/upsert:", base_path).unwrap();
        writeln!(output, "    post:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(output, "      summary: Upsert {}", model.name).unwrap();
        writeln!(output, "      operationId: upsert{}", model.name).unwrap();
        writeln!(output, "      parameters:").unwrap();
        writeln!(output, "        - name: key_field").unwrap();
        writeln!(output, "          in: query").unwrap();
        writeln!(output, "          schema:").unwrap();
        writeln!(output, "            type: string").unwrap();
        writeln!(output, "        - name: key_value").unwrap();
        writeln!(output, "          in: query").unwrap();
        writeln!(output, "          required: true").unwrap();
        writeln!(output, "          schema:").unwrap();
        writeln!(output, "            type: string").unwrap();
        writeln!(output, "      requestBody:").unwrap();
        writeln!(output, "        required: true").unwrap();
        writeln!(output, "        content:").unwrap();
        writeln!(output, "          application/json:").unwrap();
        writeln!(output, "            schema:").unwrap();
        writeln!(
            output,
            "              $ref: '#/components/schemas/Update{}Request'",
            model.name
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Upserted").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(
            output,
            "                $ref: '#/components/schemas/{}'",
            model.name
        )
        .unwrap();
        writeln!(output).unwrap();

        // Trash list
        writeln!(output, "  {}/trash:", base_path).unwrap();
        writeln!(output, "    get:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(
            output,
            "      summary: List deleted {}",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(
            output,
            "      operationId: listDeleted{}",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(output, "      parameters:").unwrap();
        writeln!(
            output,
            "        - $ref: '#/components/parameters/PageParam'"
        )
        .unwrap();
        writeln!(
            output,
            "        - $ref: '#/components/parameters/PerPageParam'"
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Successful response").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(
            output,
            "                $ref: '#/components/schemas/{}List'",
            model.name
        )
        .unwrap();
        writeln!(output).unwrap();

        // Restore
        writeln!(output, "  {}/{{id}}/restore:", base_path).unwrap();
        writeln!(output, "    parameters:").unwrap();
        writeln!(output, "      - $ref: '#/components/parameters/IdParam'").unwrap();
        writeln!(output, "    post:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(output, "      summary: Restore deleted {}", model.name).unwrap();
        writeln!(output, "      operationId: restore{}", model.name).unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Restored").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(
            output,
            "                $ref: '#/components/schemas/{}'",
            model.name
        )
        .unwrap();
        writeln!(output, "        '404':").unwrap();
        writeln!(output, "          $ref: '#/components/responses/NotFound'").unwrap();
        writeln!(output).unwrap();

        // Empty trash
        writeln!(output, "  {}/empty:", base_path).unwrap();
        writeln!(output, "    delete:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(
            output,
            "      summary: Empty trash for {}",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(
            output,
            "      operationId: emptyTrash{}",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Trash emptied").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(output, "                type: object").unwrap();
        writeln!(output, "                properties:").unwrap();
        writeln!(output, "                  deleted_count:").unwrap();
        writeln!(output, "                    type: integer").unwrap();
        writeln!(output).unwrap();

        self.write_bulk_trash_paths(output, model, &base_path, &tag);

        Ok(())
    }

    /// Emit the atomic `PUT` (full) and `PATCH` (partial) bulk-update operations
    /// on the collection root. Shared by `write_model_paths` (combined spec) and
    /// `generate_model_spec` (split spec) so both stay in lockstep.
    fn write_bulk_collection_ops(&self, output: &mut String, model: &Model, tag: &str) {
        // PUT - Bulk full update (atomic)
        writeln!(output, "    put:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(
            output,
            "      summary: Bulk update {} (full, atomic)",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(
            output,
            "      operationId: bulkUpdate{}",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(output, "      requestBody:").unwrap();
        writeln!(output, "        required: true").unwrap();
        writeln!(output, "        content:").unwrap();
        writeln!(output, "          application/json:").unwrap();
        writeln!(output, "            schema:").unwrap();
        writeln!(output, "              type: array").unwrap();
        writeln!(output, "              items:").unwrap();
        writeln!(output, "                allOf:").unwrap();
        writeln!(output, "                  - type: object").unwrap();
        writeln!(output, "                    required: [id]").unwrap();
        writeln!(output, "                    properties:").unwrap();
        writeln!(output, "                      id:").unwrap();
        writeln!(output, "                        type: string").unwrap();
        writeln!(
            output,
            "                  - $ref: '#/components/schemas/Update{}Request'",
            model.name
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Updated").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(
            output,
            "                $ref: '#/components/schemas/{}BulkResult'",
            model.name
        )
        .unwrap();
        writeln!(output, "        '400':").unwrap();
        writeln!(
            output,
            "          $ref: '#/components/responses/BadRequest'"
        )
        .unwrap();
        // PATCH - Bulk partial update (atomic; shared or per-id)
        writeln!(output, "    patch:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(
            output,
            "      summary: Bulk partial-update {} (atomic)",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(
            output,
            "      operationId: bulkPatch{}",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(output, "      requestBody:").unwrap();
        writeln!(output, "        required: true").unwrap();
        writeln!(output, "        content:").unwrap();
        writeln!(output, "          application/json:").unwrap();
        writeln!(output, "            schema:").unwrap();
        writeln!(output, "              oneOf:").unwrap();
        writeln!(output, "                - type: object").unwrap();
        writeln!(output, "                  required: [ids, patch]").unwrap();
        writeln!(output, "                  properties:").unwrap();
        writeln!(output, "                    ids:").unwrap();
        writeln!(output, "                      type: array").unwrap();
        writeln!(output, "                      items: {{ type: string }}").unwrap();
        writeln!(output, "                    patch:").unwrap();
        writeln!(output, "                      type: object").unwrap();
        writeln!(output, "                      additionalProperties: true").unwrap();
        writeln!(output, "                - type: object").unwrap();
        writeln!(output, "                  required: [items]").unwrap();
        writeln!(output, "                  properties:").unwrap();
        writeln!(output, "                    items:").unwrap();
        writeln!(output, "                      type: array").unwrap();
        writeln!(output, "                      items:").unwrap();
        writeln!(output, "                        type: object").unwrap();
        writeln!(output, "                        required: [id, patch]").unwrap();
        writeln!(output, "                        properties:").unwrap();
        writeln!(output, "                          id: {{ type: string }}").unwrap();
        writeln!(
            output,
            "                          patch: {{ type: object, additionalProperties: true }}"
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Updated").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(
            output,
            "                $ref: '#/components/schemas/{}BulkResult'",
            model.name
        )
        .unwrap();
        writeln!(output, "        '400':").unwrap();
        writeln!(
            output,
            "          $ref: '#/components/responses/BadRequest'"
        )
        .unwrap();
    }

    /// Emit the atomic id-based batch paths (`/delete/bulk`, `/restore/bulk`,
    /// `/restore/all`, `/trash/bulk`). Shared by `write_model_paths` and
    /// `generate_model_spec` so combined and split specs stay in lockstep.
    fn write_bulk_trash_paths(
        &self,
        output: &mut String,
        model: &Model,
        base_path: &str,
        tag: &str,
    ) {
        // Bulk soft delete by ids (atomic)
        writeln!(output, "  {}/delete/bulk:", base_path).unwrap();
        writeln!(output, "    post:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(
            output,
            "      summary: Bulk soft-delete {} by ids (atomic)",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(
            output,
            "      operationId: bulkDelete{}",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(output, "      requestBody:").unwrap();
        writeln!(
            output,
            "        $ref: '#/components/requestBodies/BatchIds'"
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Soft-deleted").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(output, "                type: object").unwrap();
        writeln!(output, "                properties:").unwrap();
        writeln!(
            output,
            "                  soft_deleted: {{ type: integer }}"
        )
        .unwrap();
        writeln!(output, "        '400':").unwrap();
        writeln!(
            output,
            "          $ref: '#/components/responses/BadRequest'"
        )
        .unwrap();
        writeln!(output).unwrap();

        // Bulk restore by ids (atomic)
        writeln!(output, "  {}/restore/bulk:", base_path).unwrap();
        writeln!(output, "    post:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(
            output,
            "      summary: Bulk restore {} by ids (atomic)",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(
            output,
            "      operationId: bulkRestore{}",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(output, "      requestBody:").unwrap();
        writeln!(
            output,
            "        $ref: '#/components/requestBodies/BatchIds'"
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Restored").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(
            output,
            "                $ref: '#/components/schemas/{}BulkResult'",
            model.name
        )
        .unwrap();
        writeln!(output, "        '400':").unwrap();
        writeln!(
            output,
            "          $ref: '#/components/responses/BadRequest'"
        )
        .unwrap();
        writeln!(output).unwrap();

        // Restore all soft-deleted (atomic)
        writeln!(output, "  {}/restore/all:", base_path).unwrap();
        writeln!(output, "    post:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(
            output,
            "      summary: Restore all soft-deleted {}",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(
            output,
            "      operationId: restoreAll{}",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Restored").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(output, "                type: object").unwrap();
        writeln!(output, "                properties:").unwrap();
        writeln!(output, "                  restored: {{ type: integer }}").unwrap();
        writeln!(output).unwrap();

        // Bulk permanent delete by ids (atomic)
        writeln!(output, "  {}/trash/bulk:", base_path).unwrap();
        writeln!(output, "    delete:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(
            output,
            "      summary: Bulk permanently-delete {} from trash by ids (atomic)",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(
            output,
            "      operationId: bulkPermanentDelete{}",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(output, "      requestBody:").unwrap();
        writeln!(
            output,
            "        $ref: '#/components/requestBodies/BatchIds'"
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Permanently deleted").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(output, "                type: object").unwrap();
        writeln!(output, "                properties:").unwrap();
        writeln!(
            output,
            "                  permanently_deleted: {{ type: integer }}"
        )
        .unwrap();
        writeln!(output, "        '400':").unwrap();
        writeln!(
            output,
            "          $ref: '#/components/responses/BadRequest'"
        )
        .unwrap();
        writeln!(output).unwrap();
    }

    fn write_common_schemas(&self, output: &mut String) -> Result<(), GenerateError> {
        // Pagination response
        writeln!(output, "    PaginationMeta:").unwrap();
        writeln!(output, "      type: object").unwrap();
        writeln!(output, "      properties:").unwrap();
        writeln!(output, "        total:").unwrap();
        writeln!(output, "          type: integer").unwrap();
        writeln!(output, "          example: 100").unwrap();
        writeln!(output, "        page:").unwrap();
        writeln!(output, "          type: integer").unwrap();
        writeln!(output, "          example: 1").unwrap();
        writeln!(output, "        per_page:").unwrap();
        writeln!(output, "          type: integer").unwrap();
        writeln!(output, "          example: 20").unwrap();
        writeln!(output, "        total_pages:").unwrap();
        writeln!(output, "          type: integer").unwrap();
        writeln!(output, "          example: 5").unwrap();
        writeln!(output).unwrap();

        // Error schema
        writeln!(output, "    Error:").unwrap();
        writeln!(output, "      type: object").unwrap();
        writeln!(output, "      required:").unwrap();
        writeln!(output, "        - code").unwrap();
        writeln!(output, "        - message").unwrap();
        writeln!(output, "      properties:").unwrap();
        writeln!(output, "        code:").unwrap();
        writeln!(output, "          type: string").unwrap();
        writeln!(output, "          example: VALIDATION_ERROR").unwrap();
        writeln!(output, "        message:").unwrap();
        writeln!(output, "          type: string").unwrap();
        writeln!(output, "          example: Invalid input data").unwrap();
        writeln!(output, "        details:").unwrap();
        writeln!(output, "          type: object").unwrap();
        writeln!(output, "          additionalProperties: true").unwrap();
        writeln!(output).unwrap();

        // Parameters
        writeln!(output, "  parameters:").unwrap();
        writeln!(output, "    IdParam:").unwrap();
        writeln!(output, "      name: id").unwrap();
        writeln!(output, "      in: path").unwrap();
        writeln!(output, "      required: true").unwrap();
        writeln!(output, "      schema:").unwrap();
        writeln!(output, "        type: string").unwrap();
        writeln!(output, "        format: uuid").unwrap();
        writeln!(output).unwrap();

        writeln!(output, "    PageParam:").unwrap();
        writeln!(output, "      name: page").unwrap();
        writeln!(output, "      in: query").unwrap();
        writeln!(output, "      schema:").unwrap();
        writeln!(output, "        type: integer").unwrap();
        writeln!(output, "        minimum: 1").unwrap();
        writeln!(output, "        default: 1").unwrap();
        writeln!(output).unwrap();

        writeln!(output, "    PerPageParam:").unwrap();
        writeln!(output, "      name: per_page").unwrap();
        writeln!(output, "      in: query").unwrap();
        writeln!(output, "      schema:").unwrap();
        writeln!(output, "        type: integer").unwrap();
        writeln!(output, "        minimum: 1").unwrap();
        writeln!(output, "        maximum: 100").unwrap();
        writeln!(output, "        default: 20").unwrap();
        writeln!(output).unwrap();

        writeln!(output, "    SortByParam:").unwrap();
        writeln!(output, "      name: sort_by").unwrap();
        writeln!(output, "      in: query").unwrap();
        writeln!(output, "      schema:").unwrap();
        writeln!(output, "        type: string").unwrap();
        writeln!(output).unwrap();

        writeln!(output, "    SortOrderParam:").unwrap();
        writeln!(output, "      name: sort_order").unwrap();
        writeln!(output, "      in: query").unwrap();
        writeln!(output, "      schema:").unwrap();
        writeln!(output, "        type: string").unwrap();
        writeln!(output, "        enum: [asc, desc]").unwrap();
        writeln!(output, "        default: asc").unwrap();
        writeln!(output).unwrap();

        // Common responses
        writeln!(output, "  responses:").unwrap();
        writeln!(output, "    BadRequest:").unwrap();
        writeln!(output, "      description: Bad request").unwrap();
        writeln!(output, "      content:").unwrap();
        writeln!(output, "        application/json:").unwrap();
        writeln!(output, "          schema:").unwrap();
        writeln!(output, "            $ref: '#/components/schemas/Error'").unwrap();
        writeln!(output).unwrap();

        writeln!(output, "    Unauthorized:").unwrap();
        writeln!(output, "      description: Unauthorized").unwrap();
        writeln!(output, "      content:").unwrap();
        writeln!(output, "        application/json:").unwrap();
        writeln!(output, "          schema:").unwrap();
        writeln!(output, "            $ref: '#/components/schemas/Error'").unwrap();
        writeln!(output).unwrap();

        writeln!(output, "    NotFound:").unwrap();
        writeln!(output, "      description: Resource not found").unwrap();
        writeln!(output, "      content:").unwrap();
        writeln!(output, "        application/json:").unwrap();
        writeln!(output, "          schema:").unwrap();
        writeln!(output, "            $ref: '#/components/schemas/Error'").unwrap();
        writeln!(output).unwrap();

        // Common request bodies (shared by batch endpoints)
        writeln!(output, "  requestBodies:").unwrap();
        writeln!(output, "    BatchIds:").unwrap();
        writeln!(output, "      required: true").unwrap();
        writeln!(output, "      content:").unwrap();
        writeln!(output, "        application/json:").unwrap();
        writeln!(output, "          schema:").unwrap();
        writeln!(output, "            type: object").unwrap();
        writeln!(output, "            required: [ids]").unwrap();
        writeln!(output, "            properties:").unwrap();
        writeln!(output, "              ids:").unwrap();
        writeln!(output, "                type: array").unwrap();
        writeln!(output, "                items: {{ type: string }}").unwrap();
        writeln!(output).unwrap();

        Ok(())
    }

    fn write_model_schemas(
        &self,
        output: &mut String,
        model: &Model,
        module: &crate::ast::ModuleSchema,
    ) -> Result<(), GenerateError> {
        // Main entity schema
        writeln!(output, "    {}:", model.name).unwrap();
        writeln!(output, "      type: object").unwrap();
        writeln!(output, "      required:").unwrap();
        for field in &model.fields {
            if !field.type_ref.is_optional() && field.name != "deleted_at" {
                writeln!(output, "        - {}", field.name).unwrap();
            }
        }
        writeln!(output, "      properties:").unwrap();
        for field in &model.fields {
            self.write_field_schema(output, field, 8)?;
        }
        writeln!(output).unwrap();

        // Bulk result schema (returned by bulk restore / update / patch)
        writeln!(output, "    {}BulkResult:", model.name).unwrap();
        writeln!(output, "      type: object").unwrap();
        writeln!(output, "      properties:").unwrap();
        writeln!(output, "        items:").unwrap();
        writeln!(output, "          type: array").unwrap();
        writeln!(output, "          items:").unwrap();
        writeln!(
            output,
            "            $ref: '#/components/schemas/{}'",
            model.name
        )
        .unwrap();
        writeln!(output, "        total: {{ type: integer }}").unwrap();
        writeln!(output, "        failed: {{ type: integer }}").unwrap();
        writeln!(output, "        errors:").unwrap();
        writeln!(output, "          type: array").unwrap();
        writeln!(output, "          items: {{ type: string }}").unwrap();
        writeln!(output).unwrap();

        // Request schemas: the fields the Create, Update and Patch DTOs take, by the same filters.
        let born = super::dto::born_values(module, model);
        let create: Vec<&crate::ast::Field> = model
            .fields
            .iter()
            .filter(|f| !super::dto::excluded_from_create(f, &born))
            .collect();
        let update: Vec<&crate::ast::Field> = model
            .fields
            .iter()
            .filter(|f| !super::dto::excluded_from_update(f))
            .collect();
        // A create may leave out an optional field and one with a literal default; a full update
        // states every field but the optional ones.
        let create_required: Vec<&str> = create
            .iter()
            .filter(|f| {
                !f.type_ref.is_optional()
                    && !f.has_attribute("audit_metadata")
                    && super::dto::create_default(&module.enums, f).is_none()
            })
            .map(|f| f.name.as_str())
            .collect();
        let update_required: Vec<&str> = update
            .iter()
            .filter(|f| !f.type_ref.is_optional() && !f.has_attribute("audit_metadata"))
            .map(|f| f.name.as_str())
            .collect();
        for (name, fields, required) in [
            (
                format!("Create{}Request", model.name),
                &create,
                Some(&create_required),
            ),
            (
                format!("Update{}Request", model.name),
                &update,
                Some(&update_required),
            ),
            (format!("Patch{}Request", model.name), &update, None),
        ] {
            writeln!(output, "    {name}:").unwrap();
            writeln!(output, "      type: object").unwrap();
            if let Some(required) = required.filter(|r| !r.is_empty()) {
                writeln!(output, "      required:").unwrap();
                for field in required {
                    writeln!(output, "        - {field}").unwrap();
                }
            }
            writeln!(output, "      properties:").unwrap();
            if fields.is_empty() {
                writeln!(output, "        {{}}").unwrap();
            }
            for field in fields.iter() {
                self.write_field_schema(output, field, 8)?;
            }
            writeln!(output).unwrap();
        }

        // List response schema
        writeln!(output, "    {}List:", model.name).unwrap();
        writeln!(output, "      type: object").unwrap();
        writeln!(output, "      properties:").unwrap();
        writeln!(output, "        items:").unwrap();
        writeln!(output, "          type: array").unwrap();
        writeln!(output, "          items:").unwrap();
        writeln!(
            output,
            "            $ref: '#/components/schemas/{}'",
            model.name
        )
        .unwrap();
        writeln!(output, "        meta:").unwrap();
        writeln!(
            output,
            "          $ref: '#/components/schemas/PaginationMeta'"
        )
        .unwrap();
        writeln!(output).unwrap();

        Ok(())
    }

    fn write_field_schema(
        &self,
        output: &mut String,
        field: &crate::ast::Field,
        indent: usize,
    ) -> Result<(), GenerateError> {
        let spaces = " ".repeat(indent);
        writeln!(output, "{}{}:", spaces, field.name).unwrap();

        let (schema_type, format) = self.type_to_openapi(&field.type_ref);

        if field.type_ref.is_optional() {
            writeln!(output, "{}  nullable: true", spaces).unwrap();
        }

        writeln!(output, "{}  type: {}", spaces, schema_type).unwrap();

        if let Some(fmt) = format {
            writeln!(output, "{}  format: {}", spaces, fmt).unwrap();
        }

        // Add validation from attributes
        for attr in &field.attributes {
            match attr.name.as_str() {
                "min" => {
                    if let Some(val) = attr.first_arg().and_then(|v| v.as_int()) {
                        if schema_type == "integer" || schema_type == "number" {
                            writeln!(output, "{}  minimum: {}", spaces, val).unwrap();
                        } else {
                            writeln!(output, "{}  minLength: {}", spaces, val).unwrap();
                        }
                    }
                }
                "max" => {
                    if let Some(val) = attr.first_arg().and_then(|v| v.as_int()) {
                        if schema_type == "integer" || schema_type == "number" {
                            writeln!(output, "{}  maximum: {}", spaces, val).unwrap();
                        } else {
                            writeln!(output, "{}  maxLength: {}", spaces, val).unwrap();
                        }
                    }
                }
                _ => {}
            }
        }

        Ok(())
    }

    fn type_to_openapi(&self, type_ref: &TypeRef) -> (String, Option<String>) {
        match type_ref {
            TypeRef::Primitive(p) => match p {
                PrimitiveType::String | PrimitiveType::Markdown | PrimitiveType::Html => {
                    ("string".to_string(), None)
                }
                PrimitiveType::Int | PrimitiveType::Int32 => {
                    ("integer".to_string(), Some("int32".to_string()))
                }
                PrimitiveType::Int64 => ("integer".to_string(), Some("int64".to_string())),
                PrimitiveType::Float | PrimitiveType::Float32 => {
                    ("number".to_string(), Some("float".to_string()))
                }
                PrimitiveType::Float64 => ("number".to_string(), Some("double".to_string())),
                PrimitiveType::Bool => ("boolean".to_string(), None),
                PrimitiveType::Uuid => ("string".to_string(), Some("uuid".to_string())),
                PrimitiveType::DateTime | PrimitiveType::Timestamp => {
                    ("string".to_string(), Some("date-time".to_string()))
                }
                PrimitiveType::Date => ("string".to_string(), Some("date".to_string())),
                PrimitiveType::Time => ("string".to_string(), Some("time".to_string())),
                PrimitiveType::Duration => ("string".to_string(), Some("duration".to_string())),
                PrimitiveType::Decimal | PrimitiveType::Money | PrimitiveType::Percentage => {
                    ("string".to_string(), None)
                }
                PrimitiveType::Json => ("object".to_string(), None),
                PrimitiveType::Bytes | PrimitiveType::Binary | PrimitiveType::Base64 => {
                    ("string".to_string(), Some("byte".to_string()))
                }
                PrimitiveType::Email => ("string".to_string(), Some("email".to_string())),
                PrimitiveType::Url => ("string".to_string(), Some("uri".to_string())),
                PrimitiveType::Phone => ("string".to_string(), None),
                PrimitiveType::Slug => ("string".to_string(), None),
                PrimitiveType::Ip | PrimitiveType::IpV4 | PrimitiveType::IpV6 => {
                    ("string".to_string(), None)
                }
                PrimitiveType::Mac => ("string".to_string(), None),
            },
            TypeRef::Custom(_) => ("string".to_string(), None), // Enums treated as strings
            TypeRef::Array(_) => ("array".to_string(), None),
            TypeRef::Optional(inner) => self.type_to_openapi(inner),
            TypeRef::Map { .. } => ("object".to_string(), None),
            TypeRef::ModuleRef { .. } => ("string".to_string(), None),
        }
    }

    /// Generate split OpenAPI specs: index.openapi.yaml + one file per entity
    fn generate_split_spec(
        &self,
        schema: &ResolvedSchema,
        output: &mut GeneratedOutput,
    ) -> Result<(), GenerateError> {
        // Generate index file with shared components and references to entity files
        let index_spec = self.generate_index_spec(schema)?;
        output.add_file(
            PathBuf::from("schema/openapi/index.openapi.yaml"),
            index_spec,
        );

        // Generate one file per model
        for model in &schema.schema.models {
            let model_snake = to_snake_case(&model.name);
            let model_spec = self.generate_model_spec(model, schema)?;
            output.add_file(
                PathBuf::from(format!("schema/openapi/{}.openapi.yaml", model_snake)),
                model_spec,
            );
        }

        Ok(())
    }

    /// Generate the index/root OpenAPI file with shared components
    fn generate_index_spec(&self, schema: &ResolvedSchema) -> Result<String, GenerateError> {
        let mut output = String::new();

        // OpenAPI header
        writeln!(output, "openapi: '3.0.3'").unwrap();
        writeln!(output, "info:").unwrap();
        writeln!(output, "  title: {}", self.title).unwrap();
        writeln!(output, "  version: '{}'", self.version).unwrap();
        writeln!(output, "  description: |").unwrap();
        writeln!(output, "    Auto-generated by backbone-cli.").unwrap();
        writeln!(
            output,
            "    This is the index file that references individual entity OpenAPI files."
        )
        .unwrap();
        writeln!(output).unwrap();

        // Servers
        writeln!(output, "servers:").unwrap();
        writeln!(output, "  - url: {}", self.server_url).unwrap();
        writeln!(output, "    description: Development server").unwrap();
        writeln!(output).unwrap();

        // Tags - list all models
        writeln!(output, "tags:").unwrap();
        for model in &schema.schema.models {
            writeln!(output, "  - name: {}", pluralize(&model.name)).unwrap();
            writeln!(
                output,
                "    description: {} management endpoints",
                model.name
            )
            .unwrap();
        }
        writeln!(output).unwrap();

        // Paths - references to entity files
        writeln!(output, "paths:").unwrap();
        for model in &schema.schema.models {
            let model_snake = to_snake_case(&model.name);
            let model_plural = pluralize(&model_snake);
            let base_path = mounted_base_path(model, &model_plural);

            // One reference per path the entity file lists: only the reads for a model mounted
            // read-only. A JSON pointer spells each `/` of the path as `~1`.
            let suffixes: &[&str] = if model.mounts_writes() {
                &[
                    "",
                    "/{id}",
                    "/bulk",
                    "/upsert",
                    "/trash",
                    "/{id}/restore",
                    "/empty",
                    "/delete/bulk",
                    "/restore/bulk",
                    "/restore/all",
                    "/trash/bulk",
                ]
            } else {
                &["", "/{id}", "/trash"]
            };
            for suffix in suffixes {
                let path = format!("{base_path}{suffix}");
                writeln!(output, "  {path}:").unwrap();
                writeln!(
                    output,
                    "    $ref: './{}.openapi.yaml#/paths/{}'",
                    model_snake,
                    path.replace('/', "~1")
                )
                .unwrap();
            }
        }
        writeln!(output).unwrap();

        // Components - shared schemas
        writeln!(output, "components:").unwrap();
        writeln!(output, "  schemas:").unwrap();

        // Common schemas
        self.write_common_schemas(&mut output)?;

        // Security schemes
        writeln!(output, "  securitySchemes:").unwrap();
        writeln!(output, "    bearerAuth:").unwrap();
        writeln!(output, "      type: http").unwrap();
        writeln!(output, "      scheme: bearer").unwrap();
        writeln!(output, "      bearerFormat: JWT").unwrap();
        writeln!(output).unwrap();

        // Global security
        writeln!(output, "security:").unwrap();
        writeln!(output, "  - bearerAuth: []").unwrap();

        Ok(output)
    }

    /// Generate OpenAPI spec for a single model
    fn generate_model_spec(
        &self,
        model: &Model,
        schema: &ResolvedSchema,
    ) -> Result<String, GenerateError> {
        let mut output = String::new();
        let model_snake = to_snake_case(&model.name);
        let model_plural = pluralize(&model_snake);
        let base_path = mounted_base_path(model, &model_plural);
        let tag = pluralize(&model.name);

        // OpenAPI header
        writeln!(output, "openapi: '3.0.3'").unwrap();
        writeln!(output, "info:").unwrap();
        writeln!(output, "  title: {} API", model.name).unwrap();
        writeln!(output, "  version: '{}'", self.version).unwrap();
        writeln!(output, "  description: |").unwrap();
        writeln!(output, "    Auto-generated by backbone-cli.").unwrap();
        writeln!(output, "    {} entity CRUD endpoints.", model.name).unwrap();
        writeln!(output).unwrap();

        // Servers
        writeln!(output, "servers:").unwrap();
        writeln!(output, "  - url: {}", self.server_url).unwrap();
        writeln!(output, "    description: Development server").unwrap();
        writeln!(output).unwrap();

        // Tags
        writeln!(output, "tags:").unwrap();
        writeln!(output, "  - name: {}", tag).unwrap();
        writeln!(
            output,
            "    description: {} management endpoints",
            model.name
        )
        .unwrap();
        writeln!(output).unwrap();

        // Paths
        writeln!(output, "paths:").unwrap();
        let paths_start = output.len();

        // Collection endpoints
        writeln!(output, "  {}:", base_path).unwrap();

        // GET - List
        writeln!(output, "    get:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(output, "      summary: List {}", pluralize(&model.name)).unwrap();
        writeln!(
            output,
            "      description: Get a paginated list of {} with optional filtering and sorting",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(output, "      operationId: list{}", pluralize(&model.name)).unwrap();
        writeln!(output, "      parameters:").unwrap();
        writeln!(
            output,
            "        - $ref: '#/components/parameters/PageParam'"
        )
        .unwrap();
        writeln!(
            output,
            "        - $ref: '#/components/parameters/PerPageParam'"
        )
        .unwrap();
        writeln!(
            output,
            "        - $ref: '#/components/parameters/SortByParam'"
        )
        .unwrap();
        writeln!(
            output,
            "        - $ref: '#/components/parameters/SortOrderParam'"
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Successful response").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(
            output,
            "                $ref: '#/components/schemas/{}List'",
            model.name
        )
        .unwrap();
        writeln!(output, "        '401':").unwrap();
        writeln!(
            output,
            "          $ref: '#/components/responses/Unauthorized'"
        )
        .unwrap();
        writeln!(output).unwrap();

        // POST - Create
        writeln!(output, "    post:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(output, "      summary: Create {}", model.name).unwrap();
        writeln!(output, "      description: Create a new {}", model.name).unwrap();
        writeln!(output, "      operationId: create{}", model.name).unwrap();
        writeln!(output, "      requestBody:").unwrap();
        writeln!(output, "        required: true").unwrap();
        writeln!(output, "        content:").unwrap();
        writeln!(output, "          application/json:").unwrap();
        writeln!(output, "            schema:").unwrap();
        writeln!(
            output,
            "              $ref: '#/components/schemas/Create{}Request'",
            model.name
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '201':").unwrap();
        writeln!(output, "          description: Created").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(
            output,
            "                $ref: '#/components/schemas/{}'",
            model.name
        )
        .unwrap();
        writeln!(output, "        '400':").unwrap();
        writeln!(
            output,
            "          $ref: '#/components/responses/BadRequest'"
        )
        .unwrap();
        writeln!(output, "        '401':").unwrap();
        writeln!(
            output,
            "          $ref: '#/components/responses/Unauthorized'"
        )
        .unwrap();
        writeln!(output).unwrap();

        // Single item endpoint
        writeln!(output, "  {}/{{id}}:", base_path).unwrap();
        writeln!(output, "    parameters:").unwrap();
        writeln!(output, "      - $ref: '#/components/parameters/IdParam'").unwrap();
        writeln!(output).unwrap();

        // GET - Get by ID
        writeln!(output, "    get:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(output, "      summary: Get {} by ID", model.name).unwrap();
        writeln!(output, "      operationId: get{}", model.name).unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Successful response").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(
            output,
            "                $ref: '#/components/schemas/{}'",
            model.name
        )
        .unwrap();
        writeln!(output, "        '404':").unwrap();
        writeln!(output, "          $ref: '#/components/responses/NotFound'").unwrap();
        writeln!(output).unwrap();

        // PUT - Full update
        writeln!(output, "    put:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(output, "      summary: Update {} (full)", model.name).unwrap();
        writeln!(output, "      operationId: update{}", model.name).unwrap();
        writeln!(output, "      requestBody:").unwrap();
        writeln!(output, "        required: true").unwrap();
        writeln!(output, "        content:").unwrap();
        writeln!(output, "          application/json:").unwrap();
        writeln!(output, "            schema:").unwrap();
        writeln!(
            output,
            "              $ref: '#/components/schemas/Update{}Request'",
            model.name
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Updated").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(
            output,
            "                $ref: '#/components/schemas/{}'",
            model.name
        )
        .unwrap();
        writeln!(output, "        '404':").unwrap();
        writeln!(output, "          $ref: '#/components/responses/NotFound'").unwrap();
        writeln!(output).unwrap();

        // PATCH - Partial update
        writeln!(output, "    patch:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(output, "      summary: Update {} (partial)", model.name).unwrap();
        writeln!(output, "      operationId: patch{}", model.name).unwrap();
        writeln!(output, "      requestBody:").unwrap();
        writeln!(output, "        required: true").unwrap();
        writeln!(output, "        content:").unwrap();
        writeln!(output, "          application/json:").unwrap();
        writeln!(output, "            schema:").unwrap();
        writeln!(
            output,
            "              $ref: '#/components/schemas/Patch{}Request'",
            model.name
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Updated").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(
            output,
            "                $ref: '#/components/schemas/{}'",
            model.name
        )
        .unwrap();
        writeln!(output, "        '404':").unwrap();
        writeln!(output, "          $ref: '#/components/responses/NotFound'").unwrap();
        writeln!(output).unwrap();

        // DELETE - Soft delete
        writeln!(output, "    delete:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(output, "      summary: Delete {} (soft)", model.name).unwrap();
        writeln!(output, "      operationId: delete{}", model.name).unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '204':").unwrap();
        writeln!(output, "          description: Deleted").unwrap();
        writeln!(output, "        '404':").unwrap();
        writeln!(output, "          $ref: '#/components/responses/NotFound'").unwrap();
        writeln!(output).unwrap();

        // Bulk create
        writeln!(output, "  {}/bulk:", base_path).unwrap();
        writeln!(output, "    post:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(
            output,
            "      summary: Bulk create {}",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(
            output,
            "      operationId: bulkCreate{}",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(output, "      requestBody:").unwrap();
        writeln!(output, "        required: true").unwrap();
        writeln!(output, "        content:").unwrap();
        writeln!(output, "          application/json:").unwrap();
        writeln!(output, "            schema:").unwrap();
        writeln!(output, "              type: array").unwrap();
        writeln!(output, "              items:").unwrap();
        writeln!(
            output,
            "                $ref: '#/components/schemas/Create{}Request'",
            model.name
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '201':").unwrap();
        writeln!(output, "          description: Created").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(output, "                type: array").unwrap();
        writeln!(output, "                items:").unwrap();
        writeln!(
            output,
            "                  $ref: '#/components/schemas/{}'",
            model.name
        )
        .unwrap();
        self.write_bulk_collection_ops(&mut output, model, &tag);
        writeln!(output).unwrap();

        // Upsert
        writeln!(output, "  {}/upsert:", base_path).unwrap();
        writeln!(output, "    post:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(output, "      summary: Upsert {}", model.name).unwrap();
        writeln!(output, "      operationId: upsert{}", model.name).unwrap();
        writeln!(output, "      parameters:").unwrap();
        writeln!(output, "        - name: key_field").unwrap();
        writeln!(output, "          in: query").unwrap();
        writeln!(output, "          schema:").unwrap();
        writeln!(output, "            type: string").unwrap();
        writeln!(output, "        - name: key_value").unwrap();
        writeln!(output, "          in: query").unwrap();
        writeln!(output, "          required: true").unwrap();
        writeln!(output, "          schema:").unwrap();
        writeln!(output, "            type: string").unwrap();
        writeln!(output, "      requestBody:").unwrap();
        writeln!(output, "        required: true").unwrap();
        writeln!(output, "        content:").unwrap();
        writeln!(output, "          application/json:").unwrap();
        writeln!(output, "            schema:").unwrap();
        writeln!(
            output,
            "              $ref: '#/components/schemas/Update{}Request'",
            model.name
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Upserted").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(
            output,
            "                $ref: '#/components/schemas/{}'",
            model.name
        )
        .unwrap();
        writeln!(output).unwrap();

        // Trash list
        writeln!(output, "  {}/trash:", base_path).unwrap();
        writeln!(output, "    get:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(
            output,
            "      summary: List deleted {}",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(
            output,
            "      operationId: listDeleted{}",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(output, "      parameters:").unwrap();
        writeln!(
            output,
            "        - $ref: '#/components/parameters/PageParam'"
        )
        .unwrap();
        writeln!(
            output,
            "        - $ref: '#/components/parameters/PerPageParam'"
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Successful response").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(
            output,
            "                $ref: '#/components/schemas/{}List'",
            model.name
        )
        .unwrap();
        writeln!(output).unwrap();

        // Restore
        writeln!(output, "  {}/{{id}}/restore:", base_path).unwrap();
        writeln!(output, "    parameters:").unwrap();
        writeln!(output, "      - $ref: '#/components/parameters/IdParam'").unwrap();
        writeln!(output, "    post:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(output, "      summary: Restore deleted {}", model.name).unwrap();
        writeln!(output, "      operationId: restore{}", model.name).unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Restored").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(
            output,
            "                $ref: '#/components/schemas/{}'",
            model.name
        )
        .unwrap();
        writeln!(output, "        '404':").unwrap();
        writeln!(output, "          $ref: '#/components/responses/NotFound'").unwrap();
        writeln!(output).unwrap();

        // Empty trash
        writeln!(output, "  {}/empty:", base_path).unwrap();
        writeln!(output, "    delete:").unwrap();
        writeln!(output, "      tags:").unwrap();
        writeln!(output, "        - {}", tag).unwrap();
        writeln!(
            output,
            "      summary: Empty trash for {}",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(
            output,
            "      operationId: emptyTrash{}",
            pluralize(&model.name)
        )
        .unwrap();
        writeln!(output, "      responses:").unwrap();
        writeln!(output, "        '200':").unwrap();
        writeln!(output, "          description: Trash emptied").unwrap();
        writeln!(output, "          content:").unwrap();
        writeln!(output, "            application/json:").unwrap();
        writeln!(output, "              schema:").unwrap();
        writeln!(output, "                type: object").unwrap();
        writeln!(output, "                properties:").unwrap();
        writeln!(output, "                  deleted_count:").unwrap();
        writeln!(output, "                    type: integer").unwrap();
        writeln!(output).unwrap();

        self.write_bulk_trash_paths(&mut output, model, &base_path, &tag);
        if !model.mounts_writes() {
            let paths = output.split_off(paths_start);
            output.push_str(&reads_only(&paths));
        }

        // Components
        writeln!(output, "components:").unwrap();
        writeln!(output, "  schemas:").unwrap();

        // Model-specific schemas
        self.write_model_schemas(&mut output, model, &schema.schema)?;

        // Common schemas (shared)
        self.write_common_schemas(&mut output)?;

        // Security schemes
        writeln!(output, "  securitySchemes:").unwrap();
        writeln!(output, "    bearerAuth:").unwrap();
        writeln!(output, "      type: http").unwrap();
        writeln!(output, "      scheme: bearer").unwrap();
        writeln!(output, "      bearerFormat: JWT").unwrap();
        writeln!(output).unwrap();

        // Global security
        writeln!(output, "security:").unwrap();
        writeln!(output, "  - bearerAuth: []").unwrap();

        Ok(output)
    }
}

impl Default for OpenApiGenerator {
    fn default() -> Self {
        Self::new()
    }
}

impl Generator for OpenApiGenerator {
    fn generate(&self, schema: &ResolvedSchema) -> Result<GeneratedOutput, GenerateError> {
        let mut output = GeneratedOutput::new();

        if self.split {
            // Generate split files: index.openapi.yaml + one file per model
            self.generate_split_spec(schema, &mut output)?;
        } else {
            // Generate single combined spec to schema/openapi/ directory
            let spec = self.generate_spec(schema)?;
            output.add_file(PathBuf::from("schema/openapi/openapi.yaml"), spec);
        }

        Ok(output)
    }

    fn name(&self) -> &'static str {
        "openapi"
    }
}

// Helper functions
use crate::utils::to_snake_case;

fn pluralize(name: &str) -> String {
    if name.ends_with('s') || name.ends_with('x') || name.ends_with("ch") || name.ends_with("sh") {
        format!("{}es", name)
    } else if name.ends_with('y')
        && !name.ends_with("ay")
        && !name.ends_with("ey")
        && !name.ends_with("oy")
        && !name.ends_with("uy")
    {
        format!("{}ies", &name[..name.len() - 1])
    } else {
        format!("{}s", name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{Field, Model, ModuleSchema};

    fn create_test_schema() -> ResolvedSchema {
        let mut schema = ModuleSchema::new("test");

        schema.models.push(Model {
            name: "User".to_string(),
            fields: vec![
                Field {
                    name: "id".to_string(),
                    type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                    ..Default::default()
                },
                Field {
                    name: "email".to_string(),
                    type_ref: TypeRef::Primitive(PrimitiveType::Email),
                    ..Default::default()
                },
                Field {
                    name: "name".to_string(),
                    type_ref: TypeRef::Primitive(PrimitiveType::String),
                    ..Default::default()
                },
                Field {
                    name: "age".to_string(),
                    type_ref: TypeRef::Optional(Box::new(TypeRef::Primitive(PrimitiveType::Int))),
                    ..Default::default()
                },
                Field {
                    name: "created_at".to_string(),
                    type_ref: TypeRef::Primitive(PrimitiveType::DateTime),
                    ..Default::default()
                },
                Field {
                    name: "updated_at".to_string(),
                    type_ref: TypeRef::Primitive(PrimitiveType::DateTime),
                    ..Default::default()
                },
                Field {
                    name: "deleted_at".to_string(),
                    type_ref: TypeRef::Optional(Box::new(TypeRef::Primitive(
                        PrimitiveType::DateTime,
                    ))),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });

        ResolvedSchema { schema }
    }

    fn parsed(spec: &str) -> serde_yaml::Value {
        serde_yaml::from_str(spec).unwrap_or_else(|e| panic!("{e}\n{spec}"))
    }

    fn keys(v: &serde_yaml::Value) -> Vec<String> {
        v.as_mapping()
            .map(|m| {
                m.keys()
                    .filter_map(|k| k.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The request schemas list what the Create, Update and Patch DTOs take, from the same
    /// filters: no server-filled `metadata`, no `@exclude_from_dto` field, no hand-set or
    /// projected field on create, no `@immutable` one on update; a field with a literal default
    /// is not required on create.
    #[test]
    fn request_schemas_offer_what_the_dtos_take() {
        let yaml = "models:\n  - name: Job\n    collection: jobs\n    fields:\n      id:\n        type: uuid\n        attributes: [\"@id\"]\n      title:\n        type: string\n      code:\n        type: string\n        attributes: [\"@immutable\"]\n      filled:\n        type: int\n        attributes: [\"@default(0)\"]\n      secret:\n        type: string\n        attributes: [\"@exclude_from_dto\"]\n      total:\n        type: int\n        attributes: [\"@default(0)\"]\n        lifecycle:\n          shape: projection\n      metadata:\n        type: json\n";
        let mut module = ModuleSchema::new("hiring");
        module.models = crate::parser::yaml_parser::parse_model_yaml_str(yaml)
            .unwrap()
            .into_models()
            .unwrap();
        let out = OpenApiGenerator::new()
            .generate(&ResolvedSchema { schema: module })
            .unwrap();
        let doc = parsed(&out.files[&PathBuf::from("schema/openapi/openapi.yaml")]);
        let schemas = &doc["components"]["schemas"];
        assert_eq!(
            keys(&schemas["CreateJobRequest"]["properties"]),
            ["title", "code", "filled"]
        );
        let required: Vec<&str> = schemas["CreateJobRequest"]["required"]
            .as_sequence()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert_eq!(required, ["title", "code"]);
        assert_eq!(
            keys(&schemas["UpdateJobRequest"]["properties"]),
            ["title", "filled", "total"]
        );
        assert_eq!(
            keys(&schemas["PatchJobRequest"]["properties"]),
            ["title", "filled", "total"]
        );
    }

    /// A read-only or hand-set model mounts only its read routes, so the document lists only
    /// those, in the combined and the split form alike.
    #[test]
    fn a_model_mounted_read_only_documents_only_its_reads() {
        let mut schema = create_test_schema();
        schema.schema.models[0].read_only = true;
        let out = OpenApiGenerator::new().generate(&schema).unwrap();
        let doc = parsed(&out.files[&PathBuf::from("schema/openapi/openapi.yaml")]);
        assert_eq!(
            keys(&doc["paths"]),
            ["/api/v1/users", "/api/v1/users/{id}", "/api/v1/users/trash"]
        );
        for (path, item) in doc["paths"].as_mapping().unwrap() {
            let ops: Vec<String> = keys(item)
                .into_iter()
                .filter(|k| k != "parameters")
                .collect();
            assert_eq!(ops, ["get"], "{path:?}");
        }

        let split = OpenApiGenerator::new()
            .with_split(true)
            .generate(&schema)
            .unwrap();
        let model = parsed(&split.files[&PathBuf::from("schema/openapi/user.openapi.yaml")]);
        assert_eq!(
            keys(&model["paths"]),
            ["/api/v1/users", "/api/v1/users/{id}", "/api/v1/users/trash"]
        );
        let index = parsed(&split.files[&PathBuf::from("schema/openapi/index.openapi.yaml")]);
        assert_eq!(
            keys(&index["paths"]),
            ["/api/v1/users", "/api/v1/users/{id}", "/api/v1/users/trash"]
        );

        // A writable model keeps its write routes.
        let full = OpenApiGenerator::new()
            .generate(&create_test_schema())
            .unwrap();
        let doc = parsed(&full.files[&PathBuf::from("schema/openapi/openapi.yaml")]);
        assert!(keys(&doc["paths"]["/api/v1/users"]).contains(&"post".to_string()));
        assert!(keys(&doc["paths"]).contains(&"/api/v1/users/bulk".to_string()));
    }

    #[test]
    fn test_openapi_generator_creates_spec() {
        let schema = create_test_schema();
        let generator = OpenApiGenerator::new();
        let output = generator.generate(&schema).unwrap();

        assert!(output
            .files
            .contains_key(&PathBuf::from("schema/openapi/openapi.yaml")));
    }

    /// A model that names a Postgres schema mounts under it, so the document
    /// has to say so. Without the segment every path it lists returns 404 —
    /// which is worse than an absent document, because a consumer cannot tell a
    /// wrong path from a permissions problem.
    #[test]
    fn paths_carry_the_schema_segment_the_routes_mount_under() {
        let mut schema = create_test_schema();
        for model in &mut schema.schema.models {
            model.schema = Some("organization".to_string());
        }
        let output = OpenApiGenerator::new().generate(&schema).unwrap();
        let spec = output
            .files
            .get(&PathBuf::from("schema/openapi/openapi.yaml"))
            .unwrap();

        assert!(
            spec.contains("/api/v1/organization/users:"),
            "collection path missing its schema segment"
        );
        assert!(
            spec.contains("/api/v1/organization/users/{id}:"),
            "item path missing its schema segment"
        );
        assert!(
            spec.contains("/api/v1/organization/users/trash:"),
            "sub-resource path missing its schema segment"
        );
        // The bare path must be gone, not merely accompanied.
        assert!(
            !spec.contains("\n  /api/v1/users:"),
            "the unmounted path is still emitted"
        );
    }

    /// The default server must not name a host the service does not listen on.
    #[test]
    fn the_default_server_is_relative_not_a_guessed_host() {
        let schema = create_test_schema();
        let output = OpenApiGenerator::new().generate(&schema).unwrap();
        let spec = output
            .files
            .get(&PathBuf::from("schema/openapi/openapi.yaml"))
            .unwrap();
        assert!(spec.contains("- url: /"));
        assert!(
            !spec.contains("localhost:3000"),
            "a guessed host reached the document"
        );
    }

    /// `public` has no module segment to mount under, so it keeps the bare path.
    #[test]
    fn a_public_schema_model_keeps_the_bare_path() {
        let mut schema = create_test_schema();
        for model in &mut schema.schema.models {
            model.schema = Some("public".to_string());
        }
        let output = OpenApiGenerator::new().generate(&schema).unwrap();
        let spec = output
            .files
            .get(&PathBuf::from("schema/openapi/openapi.yaml"))
            .unwrap();
        assert!(spec.contains("/api/v1/users:"));
        assert!(!spec.contains("/api/v1/public/users:"));
    }

    #[test]
    fn test_openapi_contains_all_paths() {
        let schema = create_test_schema();
        let generator = OpenApiGenerator::new();
        let output = generator.generate(&schema).unwrap();

        let spec = output
            .files
            .get(&PathBuf::from("schema/openapi/openapi.yaml"))
            .unwrap();

        // Check all 11 endpoints are present
        assert!(spec.contains("/api/v1/users:"));
        assert!(spec.contains("/api/v1/users/{id}:"));
        assert!(spec.contains("/api/v1/users/bulk:"));
        assert!(spec.contains("/api/v1/users/upsert:"));
        assert!(spec.contains("/api/v1/users/trash:"));
        assert!(spec.contains("/api/v1/users/{id}/restore:"));
        assert!(spec.contains("/api/v1/users/empty:"));

        // Batch endpoints
        assert!(spec.contains("/api/v1/users/delete/bulk:"));
        assert!(spec.contains("/api/v1/users/restore/bulk:"));
        assert!(spec.contains("/api/v1/users/restore/all:"));
        assert!(spec.contains("/api/v1/users/trash/bulk:"));
        assert!(spec.contains("operationId: bulkUpdateUsers"));
        assert!(spec.contains("operationId: bulkPatchUsers"));
        assert!(spec.contains("UserBulkResult"));
    }

    #[test]
    fn test_openapi_contains_schemas() {
        let schema = create_test_schema();
        let generator = OpenApiGenerator::new();
        let output = generator.generate(&schema).unwrap();

        let spec = output
            .files
            .get(&PathBuf::from("schema/openapi/openapi.yaml"))
            .unwrap();

        assert!(spec.contains("User:"));
        assert!(spec.contains("CreateUserRequest:"));
        assert!(spec.contains("UpdateUserRequest:"));
        assert!(spec.contains("PatchUserRequest:"));
        assert!(spec.contains("UserList:"));
    }

    #[test]
    fn test_openapi_version() {
        let schema = create_test_schema();
        let generator = OpenApiGenerator::new()
            .with_title("My API")
            .with_version("2.0.0");
        let output = generator.generate(&schema).unwrap();

        let spec = output
            .files
            .get(&PathBuf::from("schema/openapi/openapi.yaml"))
            .unwrap();

        assert!(spec.contains("title: My API"));
        assert!(spec.contains("version: '2.0.0'"));
    }
}
