//! SQL migration generator
//!
//! Generates PostgreSQL migration files from schema.
//! Supports both single-file and split-by-model output.

use super::{GenerateError, GeneratedOutput, Generator};
use crate::ast::{
    CompanyFence, EnumDef, Field, ForeignKeyAction, Index, IndexType, Model, OrgFence,
    PrimitiveType, RelationType, TypeRef,
};
use crate::resolver::ResolvedSchema;
use crate::utils::{pluralize, to_snake_case};
use std::fmt::Write;
use std::path::PathBuf;

// ============================================================================
// Constants
// ============================================================================

/// Default JSONB value for audit metadata fields.
/// Contains all audit tracking fields initialized to null.
const AUDIT_METADATA_DEFAULT_JSON: &str = r#"'{"created_at":null,"updated_at":null,"deleted_at":null,"created_by":null,"updated_by":null,"deleted_by":null}'::jsonb"#;

/// Postgres *reserved* words (the ones that cannot be identifiers at all,
/// Appendix C) that plausibly collide with snake_case field names. A field
/// named `default` is legal in the schema DSL — and is Odoo's real column on
/// `mail.message.subtype` — but `default BOOLEAN NOT NULL` is a syntax error
/// (found applying backbone-mail's create_mail_message_subtype migration).
/// Quote exactly these, never everything, so regenerated migrations stay
/// byte-identical for every module whose fields are not reserved words.
const PG_RESERVED_IDENTIFIERS: &[&str] = &[
    "all",
    "and",
    "any",
    "array",
    "as",
    "asc",
    "authorization",
    "binary",
    "both",
    "case",
    "cast",
    "check",
    "collate",
    "column",
    "concurrently",
    "constraint",
    "create",
    "cross",
    "current_catalog",
    "current_date",
    "current_role",
    "current_schema",
    "current_time",
    "current_timestamp",
    "current_user",
    "default",
    "deferrable",
    "desc",
    "distinct",
    "do",
    "else",
    "end",
    "except",
    "false",
    "fetch",
    "for",
    "foreign",
    "freeze",
    "from",
    "full",
    "grant",
    "group",
    "having",
    "ilike",
    "in",
    "initially",
    "inner",
    "intersect",
    "into",
    "is",
    "isnull",
    "join",
    "lateral",
    "leading",
    "left",
    "like",
    "limit",
    "localtime",
    "localtimestamp",
    "natural",
    "not",
    "notnull",
    "null",
    "offset",
    "on",
    "only",
    "or",
    "order",
    "outer",
    "overlaps",
    "placing",
    "primary",
    "references",
    "returning",
    "right",
    "select",
    "session_user",
    "similar",
    "some",
    "symmetric",
    "table",
    "then",
    "to",
    "trailing",
    "true",
    "union",
    "unique",
    "user",
    "using",
    "variadic",
    "verbose",
    "when",
    "where",
    "window",
    "with",
];

/// Quote a column identifier iff it is a Postgres reserved word.
pub(crate) fn quote_ident(name: &str) -> String {
    if PG_RESERVED_IDENTIFIERS.contains(&name) {
        format!("\"{}\"", name)
    } else {
        name.to_string()
    }
}

/// Reduce an arbitrary index-field expression to a valid lower-case Postgres
/// identifier segment.
///
/// Index *fields* may be SQL expressions (a JSONB sub-key like
/// `(metadata->>'deleted_at')`), which are legal in an `ON (...)` clause but
/// illegal inside an unquoted identifier. This collapses every run of
/// characters outside `[a-z0-9_]` to a single `_` and trims the ends, so
/// `(metadata->>'deleted_at')` → `metadata_deleted_at` and a plain column
/// `email` → `email`. Used only for *deriving index names*; the `ON` clause
/// keeps the real SQL expression.
fn sanitize_ident_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_under = false;
    for c in input.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c.to_ascii_lowercase());
            prev_under = c == '_';
        } else if !prev_under {
            out.push('_');
            prev_under = true;
        }
    }
    out.trim_matches('_').to_string()
}

#[cfg(test)]
mod ident_segment_tests {
    use super::sanitize_ident_segment;

    #[test]
    fn plain_column_is_unchanged() {
        assert_eq!(sanitize_ident_segment("email"), "email");
        assert_eq!(sanitize_ident_segment("user_id"), "user_id");
    }

    #[test]
    fn jsonb_expression_becomes_valid_identifier() {
        assert_eq!(
            sanitize_ident_segment("(metadata->>'deleted_at')"),
            "metadata_deleted_at"
        );
        assert_eq!(
            sanitize_ident_segment("(metadata->>'created_at')"),
            "metadata_created_at"
        );
    }

    #[test]
    fn mixed_case_is_lowercased() {
        assert_eq!(sanitize_ident_segment("CamelCase"), "camelcase");
    }
}

/// The session company var every fence template reads (ADR-0008).
///
/// The fail-closed shape is load-bearing: `current_setting(.., true)` returns NULL for an
/// unset var instead of erroring, and `NULLIF(.., '')` collapses the empty string a prior
/// `set_config(.., true)` can leave behind — so an unscoped session never sees private rows
/// (and never hits a `''::uuid` cast error).
pub const COMPANY_VAR_SQL: &str = "NULLIF(current_setting('app.company_id', true), '')::uuid";

/// The visibility predicate a [`CompanyFence`] template enforces on `company_id`.
///
/// Pure string — shared by the `USING` and `WITH CHECK` arms of [`company_rls_sql`]. All
/// shapes fail closed for an unset/empty session var: `strict` compares against NULL (zero
/// rows), `shared_blank` keeps only the shared NULL rows, `shared_tree` gets an empty
/// subtree. [`CompanyFence::None`] never reaches a policy (the emitters skip it) but maps to
/// the strict predicate defensively.
fn fence_predicate(fence: &CompanyFence) -> String {
    match fence {
        CompanyFence::Strict | CompanyFence::None => {
            format!("company_id = {COMPANY_VAR_SQL}")
        }
        CompanyFence::SharedBlank => {
            format!("company_id = {COMPANY_VAR_SQL} OR company_id IS NULL")
        }
        CompanyFence::SharedTree => format!(
            "company_id IN (SELECT company_id FROM organization.company_subtree({COMPANY_VAR_SQL}))"
        ),
    }
}

/// The company Row-Level-Security policy statements for one table (ADR-0008, ADR-0014), as
/// `(up, down)`.
///
/// Pure SQL, no provenance comments — the single source of truth for the fence policy, shared by the
/// full-regen migration path (`SqlGenerator::generate_rls_migration`) and the diff-based incremental
/// path (`migration::schema_diff`) so the two can never drift. `table_ref` is written verbatim into
/// the statements (qualified `schema.table` from full regen, or the bare table name the diff path
/// uses); `policy_name` is the per-table policy identifier; `fence` selects the ADR-0014 template
/// (`Strict` is byte-identical to the pre-ADR-0014 output — enforced by test).
///
/// The `FORCE` is load-bearing — see ADR-0008 and the live proof.
pub fn company_rls_sql(
    fence: &CompanyFence,
    table_ref: &str,
    policy_name: &str,
) -> (String, String) {
    let predicate = fence_predicate(fence);
    let mut up = String::new();
    writeln!(up, "ALTER TABLE {} ENABLE ROW LEVEL SECURITY;", table_ref).unwrap();
    writeln!(up, "ALTER TABLE {} FORCE  ROW LEVEL SECURITY;", table_ref).unwrap();
    writeln!(
        up,
        "DROP POLICY IF EXISTS {} ON {};",
        policy_name, table_ref
    )
    .unwrap();
    writeln!(up, "CREATE POLICY {} ON {}", policy_name, table_ref).unwrap();
    writeln!(up, "    FOR ALL").unwrap();
    writeln!(up, "    USING      ({predicate})").unwrap();
    writeln!(up, "    WITH CHECK ({predicate});").unwrap();

    let mut down = String::new();
    writeln!(
        down,
        "DROP POLICY IF EXISTS {} ON {};",
        policy_name, table_ref
    )
    .unwrap();
    writeln!(
        down,
        "ALTER TABLE {} NO FORCE ROW LEVEL SECURITY;",
        table_ref
    )
    .unwrap();
    writeln!(
        down,
        "ALTER TABLE {} DISABLE ROW LEVEL SECURITY;",
        table_ref
    )
    .unwrap();
    (up, down)
}

/// The `organization.company_subtree(uuid)` helper the `shared_tree` fence depends on, as
/// `(up, down)` (ADR-0014).
///
/// Recursive CTE over `organization.companies(parent_company_id)` — no path/ltree column
/// exists, and none is added. Convention: root-inclusive, and `subtree(NULL)` returns no
/// rows (an unscoped session sees nothing — fail-closed like every other template). The
/// CTE column is aliased `node_id` so it can't collide with the `RETURNS TABLE` output
/// parameter name. `CREATE OR REPLACE` + `DROP IF EXISTS` keep re-runs idempotent; emit
/// once per migration, before any `shared_tree` policy.
pub fn company_subtree_helper_sql() -> (String, String) {
    let mut up = String::new();
    writeln!(
        up,
        "-- Company subtree helper (ADR-0014 shared_tree fence)."
    )
    .unwrap();
    writeln!(
        up,
        "-- Root-inclusive closure over organization.companies(parent_company_id);"
    )
    .unwrap();
    writeln!(
        up,
        "-- company_subtree(NULL) returns no rows (fail-closed)."
    )
    .unwrap();
    writeln!(
        up,
        "CREATE OR REPLACE FUNCTION organization.company_subtree(root uuid)"
    )
    .unwrap();
    writeln!(up, "RETURNS TABLE (company_id uuid)").unwrap();
    writeln!(up, "LANGUAGE sql").unwrap();
    writeln!(up, "STABLE").unwrap();
    writeln!(up, "AS $$").unwrap();
    writeln!(up, "    WITH RECURSIVE tree AS (").unwrap();
    writeln!(up, "        SELECT c.id AS node_id").unwrap();
    writeln!(up, "        FROM organization.companies c").unwrap();
    writeln!(up, "        WHERE c.id = root").unwrap();
    writeln!(up, "        UNION ALL").unwrap();
    writeln!(up, "        SELECT c.id").unwrap();
    writeln!(up, "        FROM organization.companies c").unwrap();
    writeln!(up, "        JOIN tree t ON c.parent_company_id = t.node_id").unwrap();
    writeln!(up, "    )").unwrap();
    writeln!(up, "    SELECT node_id FROM tree").unwrap();
    writeln!(up, "$$;").unwrap();

    let mut down = String::new();
    writeln!(
        down,
        "DROP FUNCTION IF EXISTS organization.company_subtree(uuid);"
    )
    .unwrap();
    (up, down)
}

/// The visibility predicate every org fence enforces on `org_unit_id` (ADR-0028).
///
/// The session resolver sets `app.scope_unit_ids` to the comma-joined union of the
/// entitled subtrees (which always includes the root node). Pure string — shared by
/// the `USING` and `WITH CHECK` arms of [`org_rls_sql`]. Fail-closed on both unset
/// and empty shapes: an unset var makes `current_setting(.., true)` NULL, so
/// `string_to_array(NULL, ..)` is NULL and `= ANY(NULL)` matches nothing; an empty
/// string parses to an empty array, and `= ANY('{}')` matches nothing. Proven live
/// against Postgres 16 by backbone-organization's org fence probes.
pub const ORG_SCOPE_PREDICATE_SQL: &str =
    "org_unit_id = ANY(string_to_array(current_setting('app.scope_unit_ids', true), ',')::uuid[])";

/// The org Row-Level-Security policy statements for one table (ADR-0028), as
/// `(up, down)`.
///
/// One template — no postures. Shared rows are not a policy variant (ADR-0028
/// forbids a NULL scoping key): they anchor on the root node, and the
/// entitlement-union always contains the root, so shared visibility emerges from
/// the fence itself. The write-path kind guard ([`org_kind_guard_sql`]) is what
/// separates "root allowed here" (`@org_root_shared`) from "company/branch only"
/// — enforcement that belongs on writes, not in the read predicate.
///
/// Pure SQL, no provenance comments — the single source of truth for the org
/// fence, shared by the full-regen migration path and the diff-based re-key path
/// so the two can never drift (same contract as [`company_rls_sql`]). The
/// `FORCE` is load-bearing for the same reason it is there.
pub fn org_rls_sql(table_ref: &str, policy_name: &str) -> (String, String) {
    let predicate = ORG_SCOPE_PREDICATE_SQL;
    let mut up = String::new();
    writeln!(up, "ALTER TABLE {} ENABLE ROW LEVEL SECURITY;", table_ref).unwrap();
    writeln!(up, "ALTER TABLE {} FORCE  ROW LEVEL SECURITY;", table_ref).unwrap();
    writeln!(
        up,
        "DROP POLICY IF EXISTS {} ON {};",
        policy_name, table_ref
    )
    .unwrap();
    writeln!(up, "CREATE POLICY {} ON {}", policy_name, table_ref).unwrap();
    writeln!(up, "    FOR ALL").unwrap();
    writeln!(up, "    USING      ({predicate})").unwrap();
    writeln!(up, "    WITH CHECK ({predicate});").unwrap();

    let mut down = String::new();
    writeln!(
        down,
        "DROP POLICY IF EXISTS {} ON {};",
        policy_name, table_ref
    )
    .unwrap();
    writeln!(
        down,
        "ALTER TABLE {} NO FORCE ROW LEVEL SECURITY;",
        table_ref
    )
    .unwrap();
    writeln!(
        down,
        "ALTER TABLE {} DISABLE ROW LEVEL SECURITY;",
        table_ref
    )
    .unwrap();
    (up, down)
}

/// The insert-path unit stamp for one org-scoped table (ADR-0029), as `(up, down)`:
/// a trigger function + `BEFORE INSERT` trigger that fills a NULL `org_unit_id`
/// from the acting-unit session variable.
///
/// The column DEFAULT already resolves `app.acting_unit_id`, but a DEFAULT only
/// applies when the INSERT omits the column — a writer that names every column
/// (an ORM mapping the whole row type) inserts an explicit NULL and bypasses it.
/// The stamp runs ahead of the kind guard (this trigger's name sorts first, and
/// same-event triggers fire in name order), so the guard validates the stamped
/// id and the row-level-security `WITH CHECK` — evaluated after BEFORE triggers
/// — sees the final row. An unbound scope leaves the NULL in place, and the
/// NOT NULL constraint or kind guard still refuses loudly: stamping never
/// widens what an unscoped writer can do.
///
/// `table_ref` is the qualified `schema.table`; the function lives in the
/// table's own schema, mirroring the kind guard's placement and naming.
pub fn org_unit_fill_sql(table_ref: &str) -> (String, String) {
    let bare = table_ref.rsplit('.').next().unwrap_or(table_ref);
    let fn_name = format!("{bare}_org_unit_fill");
    let fn_ref = match table_ref.rsplit_once('.') {
        Some((schema, _)) => format!("{schema}.{fn_name}"),
        None => fn_name.clone(),
    };
    let mut up = String::new();
    writeln!(
        up,
        "-- Insert-path unit stamp (ADR-0029): fill a NULL org_unit_id from the"
    )
    .unwrap();
    writeln!(
        up,
        "-- acting-unit session variable before the kind guard runs (trigger"
    )
    .unwrap();
    writeln!(
        up,
        "-- names sort first). Writers that name every column — an ORM mapping"
    )
    .unwrap();
    writeln!(
        up,
        "-- the whole row type — insert an explicit NULL that bypasses the"
    )
    .unwrap();
    writeln!(
        up,
        "-- column DEFAULT; an unbound scope stays NULL and is refused loudly."
    )
    .unwrap();
    writeln!(
        up,
        "CREATE OR REPLACE FUNCTION {fn_ref}() RETURNS trigger AS $$"
    )
    .unwrap();
    writeln!(up, "BEGIN").unwrap();
    writeln!(up, "    IF NEW.org_unit_id IS NULL THEN").unwrap();
    writeln!(
        up,
        "        NEW.org_unit_id := nullif(current_setting('app.acting_unit_id', true), '')::uuid;"
    )
    .unwrap();
    writeln!(up, "    END IF;").unwrap();
    writeln!(up, "    RETURN NEW;").unwrap();
    writeln!(up, "END;").unwrap();
    writeln!(up, "$$ LANGUAGE plpgsql;").unwrap();
    writeln!(up).unwrap();
    writeln!(up, "DROP TRIGGER IF EXISTS {fn_name} ON {table_ref};").unwrap();
    writeln!(up, "CREATE TRIGGER {fn_name}").unwrap();
    writeln!(up, "    BEFORE INSERT ON {table_ref}").unwrap();
    writeln!(up, "    FOR EACH ROW EXECUTE FUNCTION {fn_ref}();").unwrap();

    let mut down = String::new();
    writeln!(down, "DROP TRIGGER IF EXISTS {fn_name} ON {table_ref};").unwrap();
    writeln!(down, "DROP FUNCTION IF EXISTS {fn_ref}();").unwrap();
    (up, down)
}

/// The write-path kind guard for one org-scoped table (ADR-0028), as `(up, down)`:
/// a trigger function + `BEFORE INSERT OR UPDATE OF org_unit_id` trigger that
/// rejects ids not naming a node of the allowed kinds in `organization.org_units`.
///
/// The RLS fence polices *reads and scope*; this guard polices *which nodes may
/// own rows* — a company or branch node by default; the root node additionally
/// for `@org_root_shared` models (the ADR-0028 home for tenant-shared rows: the
/// fence's union always contains the root, so root-anchored rows are visible to
/// every entitled session — the guard is what keeps non-shared tables from
/// anchoring there). Unknown ids are rejected under both postures; a missing
/// `organization.org_units` relation surfaces as the unknown-id error, which is
/// the honest failure for a database without the org spine.
///
/// `table_ref` is the qualified `schema.table`; the function is created in the
/// table's own schema (mirrors the hand-proven pilot migration's naming).
pub fn org_kind_guard_sql(table_ref: &str, allow_root: bool) -> (String, String) {
    let (fn_name, fn_ref) = org_kind_guard_names(table_ref);
    let mut up = String::new();
    writeln!(
        up,
        "-- Write-path kind guard (ADR-0028): org_unit_id must name an"
    )
    .unwrap();
    writeln!(
        up,
        "-- organization.org_units node of an allowed kind; unknown ids and"
    )
    .unwrap();
    writeln!(up, "-- wrong-kind nodes are rejected at write time.").unwrap();
    up.push_str(&org_kind_guard_function_sql(table_ref, allow_root));
    writeln!(up).unwrap();
    writeln!(up, "DROP TRIGGER IF EXISTS {fn_name} ON {table_ref};").unwrap();
    writeln!(up, "CREATE TRIGGER {fn_name}").unwrap();
    writeln!(
        up,
        "    BEFORE INSERT OR UPDATE OF org_unit_id ON {table_ref}"
    )
    .unwrap();
    writeln!(up, "    FOR EACH ROW EXECUTE FUNCTION {fn_ref}();").unwrap();

    let mut down = String::new();
    writeln!(down, "DROP TRIGGER IF EXISTS {fn_name} ON {table_ref};").unwrap();
    writeln!(down, "DROP FUNCTION IF EXISTS {fn_ref}();").unwrap();
    (up, down)
}

/// The kind guard's trigger and function names for `table_ref`: `<table>_org_unit_kind_guard`,
/// the function in the table's own schema whatever the migration's search_path.
fn org_kind_guard_names(table_ref: &str) -> (String, String) {
    let bare = table_ref.rsplit('.').next().unwrap_or(table_ref);
    let fn_name = format!("{bare}_org_unit_kind_guard");
    let fn_ref = match table_ref.rsplit_once('.') {
        Some((schema, _)) => format!("{schema}.{fn_name}"),
        None => fn_name.clone(),
    };
    (fn_name, fn_ref)
}

/// The kind guard's trigger function, `CREATE OR REPLACE`d.
///
/// A refusal carries what the service maps to a coded violation on `org_unit_id`, as the
/// generated state-transition trigger does: an unknown id raises `foreign_key_violation` with
/// constraint `tg_<table>__reference_missing` (the code a missing foreign-key target answers), a
/// node of another kind raises `check_violation` with constraint `tg_<table>__org_kind_refused`;
/// both name `COLUMN = 'org_unit_id'` and the table. A bare `RAISE EXCEPTION` (P0001) maps to
/// nothing and answered a 500.
pub fn org_kind_guard_function_sql(table_ref: &str, allow_root: bool) -> String {
    let bare = table_ref.rsplit('.').next().unwrap_or(table_ref);
    let (_, fn_ref) = org_kind_guard_names(table_ref);
    let (kinds, kind_list) = if allow_root {
        ("('company', 'branch', 'root')", "company, branch or root")
    } else {
        ("('company', 'branch')", "company or branch")
    };
    let mut up = String::new();
    writeln!(
        up,
        "CREATE OR REPLACE FUNCTION {fn_ref}() RETURNS trigger AS $$"
    )
    .unwrap();
    writeln!(up, "DECLARE").unwrap();
    writeln!(up, "    v_kind text;").unwrap();
    writeln!(up, "BEGIN").unwrap();
    writeln!(
        up,
        "    SELECT kind::text INTO v_kind FROM organization.org_units WHERE id = NEW.org_unit_id;"
    )
    .unwrap();
    writeln!(up, "    IF v_kind IS NULL THEN").unwrap();
    writeln!(
        up,
        "        RAISE EXCEPTION '{bare}.org_unit_id % does not reference an organization.org_units node', NEW.org_unit_id\n            USING ERRCODE = 'foreign_key_violation', TABLE = '{bare}', COLUMN = 'org_unit_id', CONSTRAINT = 'tg_{bare}__reference_missing';",
    )
    .unwrap();
    writeln!(up, "    END IF;").unwrap();
    writeln!(up, "    IF v_kind NOT IN {kinds} THEN").unwrap();
    writeln!(
        up,
        "        RAISE EXCEPTION '{bare}.org_unit_id must reference a {kind_list} node, got a % node', v_kind\n            USING ERRCODE = 'check_violation', TABLE = '{bare}', COLUMN = 'org_unit_id', CONSTRAINT = 'tg_{bare}__org_kind_refused';"
    )
    .unwrap();
    writeln!(up, "    END IF;").unwrap();
    writeln!(up, "    RETURN NEW;").unwrap();
    writeln!(up, "END;").unwrap();
    writeln!(up, "$$ LANGUAGE plpgsql;").unwrap();
    up
}

// ── Composition-installed tenancy decorator (ADR-0029) ───────────────────────
//
// Modules ship no scoping columns; the composing backend-service owns a
// `tenancy.yaml` descriptor and the decorator below installs the org-unit fence
// on the tables it lists. Runtime SQL is the ADR-0028 shape verbatim — the
// fence, the kind guard, and the session semantics are the same; what moved is
// the installation owner. The chain is ADDITIVE-ONLY: it knows nothing about
// company artifacts (their removal is the module strip's job) and re-runnable:
// every statement is guarded so a partially-applied file converges on re-run.

/// One per-unit unique the decorator installs: `(org_unit_id, fields...)`,
/// optionally partial on a raw SQL predicate carried verbatim from the
/// descriptor (e.g. a soft-delete nuller).
pub struct TenancyUnique {
    pub fields: Vec<String>,
    pub where_clause: Option<String>,
}

/// One table the service's tenancy descriptor wants org-scoped.
pub struct TenancyTableTarget {
    /// Unqualified schema name (e.g. `party`).
    pub schema: String,
    /// Bare table name (e.g. `parties`).
    pub table: String,
    /// Whether root-node anchoring is allowed on this table (ADR-0028 shared rows).
    pub allow_root: bool,
    pub uniques: Vec<TenancyUnique>,
}

impl TenancyTableTarget {
    pub fn qualified(&self) -> String {
        format!("{}.{}", self.schema, self.table)
    }

    /// Same naming law as the module-emitted org fence, so `--check` finds
    /// decorator policies by the name modules would have used.
    pub fn policy_name(&self) -> String {
        format!("{}_org_unit_isolation", self.table)
    }

    /// Derives the per-unit index name from the unique's fields.
    ///
    /// Fields may be expressions (`lower(name)`) — case-insensitive uniqueness
    /// walls are a legitimate descriptor ask — but an identifier can't carry
    /// the punctuation those bring. Every run of characters outside
    /// `[A-Za-z0-9_]` collapses to a single `_` (edges trimmed), so
    /// `lower(name)` names as `lower_name` while plain columns pass through
    /// untouched. `--check` re-derives through this same method, keeping the
    /// emission and verification laws welded. A table that genuinely has a
    /// column spelled like a sanitized expression would collide — rename one
    /// of the two uniques in the descriptor.
    pub fn unique_index_name(&self, unique: &TenancyUnique) -> String {
        let joined = unique
            .fields
            .iter()
            .map(|f| {
                let mut sanitized = String::new();
                let mut in_run = false;
                for c in f.chars() {
                    if c.is_ascii_alphanumeric() || c == '_' {
                        sanitized.push(c);
                        in_run = false;
                    } else if !in_run {
                        sanitized.push('_');
                        in_run = true;
                    }
                }
                sanitized.trim_matches('_').to_string()
            })
            .collect::<Vec<_>>()
            .join("_");
        // PostgreSQL truncates identifiers to 63 bytes (NAMEDATALEN - 1) when they
        // land in the catalog: a longer CREATE INDEX name is stored truncated, so a
        // check comparing the untruncated derivation would report an existing index
        // as missing. Cap the derivation at the same limit — the emitted name and
        // the verified name stay welded to what the catalog actually holds. The
        // sanitized parts are ASCII, so bytes and chars coincide.
        format!("uq_{}_org_unit_id_{}", self.table, joined)
            .chars()
            .take(63)
            .collect()
    }
}

/// The decorator statements for one table, as `(up, down)`.
///
/// The column lands nullable, is backfilled from `company_id` when that column
/// still exists (the org spine copied company ids verbatim — identity-stable),
/// and is only then sealed `NOT NULL` with the acting-unit DEFAULT. An unbound
/// insert (no `app.acting_unit_id` on the connection) violates NOT NULL loudly —
/// the designed failure for scripts that forgot to bind a scope.
///
/// `allow_root` tables carry an extra backfill arm: shared rows that never had a
/// company (NULL `company_id`) anchor at the tenant's root org node instead of
/// failing the seal — the root is the one node every entitled scope union
/// contains, so a root-anchored row is visible to every scope that should see it.
pub fn tenancy_table_sql(target: &TenancyTableTarget) -> (String, String) {
    let qualified = target.qualified();
    let policy = target.policy_name();
    let (policy_up, policy_down) = org_rls_sql(&qualified, &policy);
    let (guard_up, guard_down) = org_kind_guard_sql(&qualified, target.allow_root);
    let (fill_up, fill_down) = org_unit_fill_sql(&qualified);

    let mut up = String::new();
    writeln!(
        up,
        "-- ══ {qualified}: install the org-unit scoping column (ADR-0029) ══"
    )
    .unwrap();
    writeln!(
        up,
        "ALTER TABLE {qualified} ADD COLUMN IF NOT EXISTS org_unit_id uuid;"
    )
    .unwrap();
    writeln!(up).unwrap();
    writeln!(
        up,
        "-- Backfill only while the module still carries company_id (the org spine"
    )
    .unwrap();
    writeln!(
        up,
        "-- copied company ids verbatim, so values are identity-stable); then seal."
    )
    .unwrap();
    if target.allow_root {
        writeln!(
            up,
            "-- Shared rows anchor at the tenant root (the one node every entitled"
        )
        .unwrap();
        writeln!(
            up,
            "-- scope union contains) when they never carried a company."
        )
        .unwrap();
    }
    writeln!(
        up,
        "-- Stripped and fresh-empty tables have no source column and nothing to move."
    )
    .unwrap();
    writeln!(up, "DO $$").unwrap();
    writeln!(up, "BEGIN").unwrap();
    writeln!(
        up,
        "    IF EXISTS (SELECT 1 FROM information_schema.columns"
    )
    .unwrap();
    writeln!(
        up,
        "               WHERE table_schema = '{}' AND table_name = '{}'",
        target.schema, target.table
    )
    .unwrap();
    writeln!(up, "                 AND column_name = 'company_id') THEN").unwrap();
    writeln!(
        up,
        "        UPDATE {qualified} SET org_unit_id = company_id WHERE org_unit_id IS NULL;"
    )
    .unwrap();
    writeln!(up, "    END IF;").unwrap();
    if target.allow_root {
        // The subquery yields NULL when the spine has no root node — the UPDATE
        // then sets NULL over NULL (a no-op) and the seal below fires loudly, so
        // a mis-provisioned spine cannot pass silently.
        writeln!(up, "    UPDATE {qualified}").unwrap();
        writeln!(
            up,
            "       SET org_unit_id = (SELECT id FROM organization.org_units WHERE kind = 'root' ORDER BY id LIMIT 1)"
        )
        .unwrap();
        writeln!(up, "     WHERE org_unit_id IS NULL;").unwrap();
    }
    writeln!(
        up,
        "    IF EXISTS (SELECT 1 FROM {qualified} WHERE org_unit_id IS NULL) THEN"
    )
    .unwrap();
    if target.allow_root {
        writeln!(
            up,
            "        RAISE EXCEPTION '{qualified}: rows with NULL org_unit_id remain — no company_id to backfill from and no root org node to anchor shared rows; provision the tenant root before this table can be sealed';"
        )
        .unwrap();
    } else {
        writeln!(
            up,
            "        RAISE EXCEPTION '{qualified}: rows with NULL org_unit_id and no company_id to backfill from — the org spine must cover every company before this table can be sealed';"
        )
        .unwrap();
    }
    writeln!(up, "    END IF;").unwrap();
    writeln!(
        up,
        "    ALTER TABLE {qualified} ALTER COLUMN org_unit_id SET NOT NULL;"
    )
    .unwrap();
    writeln!(up, "END $$;").unwrap();
    writeln!(up).unwrap();
    // The migration runs in one transaction, and modules may declare family
    // constraints DEFERRABLE INITIALLY DEFERRED — their checks would fire at
    // COMMIT, outside this migration's own error context. Force them to
    // validate here, right after the rows moved, so a violation names this
    // migration instead of surfacing as an opaque commit-time failure.
    writeln!(up, "SET CONSTRAINTS ALL IMMEDIATE;").unwrap();
    writeln!(up).unwrap();
    writeln!(
        up,
        "ALTER TABLE {qualified} ALTER COLUMN org_unit_id SET DEFAULT nullif(current_setting('app.acting_unit_id', true), '')::uuid;"
    )
    .unwrap();
    writeln!(up).unwrap();
    writeln!(
        up,
        "-- Fence + write-path kind guard + per-unit uniques: the ADR-0028 runtime"
    )
    .unwrap();
    writeln!(up, "-- shape, installed by the composer.").unwrap();
    up.push_str(&policy_up);
    up.push('\n');
    up.push_str(&guard_up);
    up.push_str(&fill_up);
    for unique in &target.uniques {
        let name = target.unique_index_name(unique);
        let where_sql = unique
            .where_clause
            .as_deref()
            .map(|w| format!(" WHERE {w}"))
            .unwrap_or_default();
        writeln!(
            up,
            "CREATE UNIQUE INDEX IF NOT EXISTS {name} ON {qualified} (org_unit_id, {}){};",
            unique.fields.join(", "),
            where_sql
        )
        .unwrap();
    }
    writeln!(up).unwrap();

    let mut down = String::new();
    for unique in &target.uniques {
        writeln!(
            down,
            "DROP INDEX IF EXISTS {};",
            target.unique_index_name(unique)
        )
        .unwrap();
    }
    down.push_str(&guard_down);
    down.push('\n');
    down.push_str(&fill_down);
    down.push('\n');
    down.push_str(&policy_down);
    writeln!(
        down,
        "ALTER TABLE {qualified} ALTER COLUMN org_unit_id DROP DEFAULT;"
    )
    .unwrap();
    writeln!(
        down,
        "ALTER TABLE {qualified} DROP COLUMN IF EXISTS org_unit_id;"
    )
    .unwrap();

    (up, down)
}

/// The deny-by-default coverage event trigger, as `(up, down)`.
///
/// Any table later created in a scoped schema — by a module upgrade, by hand —
/// gets RLS `ENABLE` + `FORCE` and a deny policy (`USING (false) WITH CHECK
/// (false)`): locked for every role without `BYPASSRLS`, the table owner
/// included, until the descriptor covers it. Fail loud, not leak. Recursion is
/// structurally safe: the function's own DDL (ALTER TABLE / CREATE POLICY /
/// COMMENT) carries command tags outside the filter's `IN`-list, so a nested
/// firing is a no-op (proven on PostgreSQL 16). `pg_event_trigger_ddl_commands()`
/// has no `object_name` column — `object_identity` arrives pre-quoted and is
/// used verbatim, and the bare name for the policy comes from `pg_class`.
pub fn tenancy_deny_event_trigger_sql(scoped_schemas: &[String]) -> (String, String) {
    let schemas_sql = scoped_schemas
        .iter()
        .map(|s| format!("'{}'", s.replace('\'', "''")))
        .collect::<Vec<_>>()
        .join(", ");

    let mut up = String::new();
    writeln!(
        up,
        "-- ══ Deny-by-default coverage over the scoped schemas (ADR-0029) ══"
    )
    .unwrap();
    writeln!(up, "CREATE SCHEMA IF NOT EXISTS tenancy;").unwrap();
    writeln!(
        up,
        "CREATE OR REPLACE FUNCTION tenancy.deny_undecorated_table() RETURNS event_trigger"
    )
    .unwrap();
    writeln!(up, "LANGUAGE plpgsql AS $$").unwrap();
    writeln!(up, "DECLARE").unwrap();
    writeln!(up, "    cmd record;").unwrap();
    writeln!(up, "    t text;").unwrap();
    writeln!(up, "BEGIN").unwrap();
    writeln!(
        up,
        "    FOR cmd IN SELECT * FROM pg_event_trigger_ddl_commands()"
    )
    .unwrap();
    writeln!(
        up,
        "             WHERE command_tag IN ('CREATE TABLE', 'CREATE TABLE AS', 'SELECT INTO')"
    )
    .unwrap();
    writeln!(up, "               AND schema_name IN ({schemas_sql})").unwrap();
    writeln!(up, "    LOOP").unwrap();
    writeln!(
        up,
        "        SELECT c.relname INTO t FROM pg_class c WHERE c.oid = cmd.objid;"
    )
    .unwrap();
    writeln!(
        up,
        "        EXECUTE format('ALTER TABLE %s ENABLE ROW LEVEL SECURITY', cmd.object_identity);"
    )
    .unwrap();
    writeln!(
        up,
        "        EXECUTE format('ALTER TABLE %s FORCE ROW LEVEL SECURITY', cmd.object_identity);"
    )
    .unwrap();
    writeln!(
        up,
        "        EXECUTE format('CREATE POLICY %I ON %s FOR ALL USING (false) WITH CHECK (false)', t || '_deny', cmd.object_identity);"
    )
    .unwrap();
    writeln!(
        up,
        "        EXECUTE format('COMMENT ON POLICY %I ON %s IS ''tenancy: table created in a scoped schema without a tenancy descriptor entry — locked until the descriptor covers it (ADR-0029)''', t || '_deny', cmd.object_identity);"
    )
    .unwrap();
    writeln!(up, "    END LOOP;").unwrap();
    writeln!(up, "END $$;").unwrap();
    writeln!(up).unwrap();
    // No CREATE EVENT TRIGGER IF NOT EXISTS exists in PostgreSQL — the drop-first
    // pair keeps an unrecorded re-run from dying on a duplicate object.
    writeln!(
        up,
        "DROP EVENT TRIGGER IF EXISTS tenancy_deny_undecorated_table;"
    )
    .unwrap();
    writeln!(
        up,
        "CREATE EVENT TRIGGER tenancy_deny_undecorated_table ON ddl_command_end"
    )
    .unwrap();
    writeln!(up, "    EXECUTE FUNCTION tenancy.deny_undecorated_table();").unwrap();

    let mut down = String::new();
    writeln!(
        down,
        "DROP EVENT TRIGGER IF EXISTS tenancy_deny_undecorated_table;"
    )
    .unwrap();
    writeln!(
        down,
        "DROP FUNCTION IF EXISTS tenancy.deny_undecorated_table();"
    )
    .unwrap();
    // No CASCADE: if anything else moved into the schema, the drop fails loudly
    // instead of taking it with the decorator.
    writeln!(down, "DROP SCHEMA IF EXISTS tenancy;").unwrap();

    (up, down)
}

/// The full decorator chain for a service, as `(up, down)`.
///
/// Provenance note: this header deliberately does NOT carry the
/// `Generated by metaphor-schema` marker — that exact string is what
/// `schema generate --force` uses to sweep generated migrations, and the
/// decorator is service-owned, not generator-swept.
pub fn tenancy_decorator_chain(
    targets: &[TenancyTableTarget],
    scoped_schemas: &[String],
) -> (String, String) {
    let mut up = String::from(
        "-- Tenancy decorator chain — emitted by `metaphor schema tenancy` from tenancy.yaml.\n\
         -- Composition-installed tenancy (ADR-0029): modules ship no scoping columns; the\n\
         -- composing service installs org-unit fencing on the tables its descriptor lists.\n\
         -- Additive-only (nothing is removed — the module's own strip migration drops the\n\
         -- legacy company artifacts once org_unit_id is populated) and re-runnable (every\n\
         -- statement is guarded; a partially-applied file converges on re-run).\n\n",
    );
    let mut down = String::from(
        "-- Tenancy decorator reversal — emitted by `metaphor schema tenancy`.\n\
         -- Drops the decorator's artifacts. Destructive: org_unit_id and its data are\n\
         -- removed (a dev-stage posture; the up chain can re-backfill from company_id\n\
         -- only while that column still exists).\n\n",
    );

    for target in targets {
        let (t_up, t_down) = tenancy_table_sql(target);
        up.push_str(&t_up);
        down.push_str(&t_down);
        down.push('\n');
    }

    if !scoped_schemas.is_empty() {
        let (e_up, e_down) = tenancy_deny_event_trigger_sql(scoped_schemas);
        up.push_str(&e_up);
        down.push_str(&e_down);
    }

    (up, down)
}

/// Generates SQL migrations from schema
pub struct SqlGenerator {
    version: Option<String>,
    split: bool,
    /// Enum name → Postgres schema, for the enums that declare one. Empty on a
    /// configured generator; `generate` builds a run that owns the map for its
    /// schema, so a column of such an enum names its type with the schema too.
    enum_schemas: std::collections::HashMap<String, String>,
}

impl SqlGenerator {
    pub fn new() -> Self {
        Self {
            version: None,
            split: true, // Default to split by model for readability
            enum_schemas: Default::default(),
        }
    }

    pub fn with_version(mut self, version: impl Into<String>) -> Self {
        self.version = Some(version.into());
        self
    }

    pub fn with_split(mut self, split: bool) -> Self {
        self.split = split;
        self
    }

    fn generate_table(&self, model: &Model) -> Result<String, GenerateError> {
        let mut output = String::new();
        // Bare name for derived identifiers (index/trigger names — Postgres scopes
        // these to the table's schema); qualified name for table references.
        let table_name = model.collection_name();
        let qualified = model.qualified_table_name();

        // Header comment
        writeln!(output, "-- Migration: Create {} table", qualified).unwrap();
        writeln!(output, "-- Generated by metaphor-schema").unwrap();
        writeln!(output).unwrap();

        // Ensure the target schema exists before creating the table in it.
        if let Some(s) = model.schema.as_deref().filter(|s| !s.is_empty()) {
            writeln!(output, "CREATE SCHEMA IF NOT EXISTS {};", s).unwrap();
            writeln!(output).unwrap();
        }

        // Create table
        writeln!(output, "CREATE TABLE IF NOT EXISTS {} (", qualified).unwrap();

        let mut columns = Vec::new();
        let mut primary_key = None;

        for field in &model.fields {
            let column_def = self.generate_column(field)?;
            if field.is_primary_key() {
                primary_key = Some(field.name.clone());
            }
            columns.push(column_def);
        }

        // Add primary key constraint if needed
        if let Some(pk) = &primary_key {
            columns.push(format!("    PRIMARY KEY ({})", quote_ident(pk)));
        }

        writeln!(output, "{}", columns.join(",\n")).unwrap();
        writeln!(output, ");").unwrap();

        // Create indexes
        for index in &model.indexes {
            writeln!(output).unwrap();
            let index_sql = self.generate_index(&table_name, &qualified, index, model)?;
            writeln!(output, "{}", index_sql).unwrap();
        }

        // Create implicit indexes for unique fields, but skip if an explicit
        // unique index already covers the same single field (avoids duplicates)
        let explicit_unique_fields: std::collections::HashSet<&str> = model
            .indexes
            .iter()
            .filter(|idx| matches!(idx.index_type, IndexType::Unique) && idx.fields.len() == 1)
            .map(|idx| idx.fields[0].as_str())
            .collect();

        let unique_names = model_unique_indexes(&table_name, model);
        for field in &model.fields {
            if field.is_unique()
                && !field.is_primary_key()
                && !explicit_unique_fields.contains(field.name.as_str())
            {
                let name = unique_names
                    .iter()
                    .find(|u| u.keys.len() == 1 && u.keys[0] == field.name)
                    .map(|u| u.name.clone())
                    .unwrap_or_else(|| unique_index_name(&table_name, std::slice::from_ref(&field.name), "unique"));
                writeln!(output).unwrap();
                writeln!(
                    output,
                    "CREATE UNIQUE INDEX IF NOT EXISTS {} ON {} ({});",
                    name,
                    qualified,
                    quote_ident(&field.name)
                )
                .unwrap();
            }
        }

        // Create GIN index and expression indexes for audit metadata JSONB fields
        // Also create triggers for automatic timestamp management
        for field in &model.fields {
            if field.has_attribute("audit_metadata") {
                writeln!(output).unwrap();
                writeln!(output, "-- GIN index for audit metadata JSONB queries").unwrap();
                writeln!(
                    output,
                    "CREATE INDEX IF NOT EXISTS {} ON {} USING GIN ({});",
                    index_name(&format!("idx_{}_{}_gin", table_name, field.name)), qualified, field.name
                )
                .unwrap();
                // Expression indexes for the audit timestamps. Stored as ISO-8601
                // strings inside the JSONB, so lex ordering on the text projection
                // matches chronological order — range queries like
                // `(metadata->>'created_at') >= '2026-01-01'` use the index without
                // needing an IMMUTABLE timestamptz cast wrapper.
                writeln!(
                    output,
                    "CREATE INDEX IF NOT EXISTS {} ON {} (({}->>'deleted_at'));",
                    index_name(&format!("idx_{}_{}_deleted_at", table_name, field.name)),
                    qualified,
                    quote_ident(&field.name)
                )
                .unwrap();
                writeln!(
                    output,
                    "CREATE INDEX IF NOT EXISTS {} ON {} (({}->>'created_at'));",
                    index_name(&format!("idx_{}_{}_created_at", table_name, field.name)),
                    qualified,
                    quote_ident(&field.name)
                )
                .unwrap();
                writeln!(
                    output,
                    "CREATE INDEX IF NOT EXISTS {} ON {} (({}->>'updated_at'));",
                    index_name(&format!("idx_{}_{}_updated_at", table_name, field.name)),
                    qualified,
                    quote_ident(&field.name)
                )
                .unwrap();

                // Generate triggers for automatic timestamp management
                writeln!(output).unwrap();
                self.generate_audit_triggers(&mut output, model, field)?;
            }
        }

        Ok(output)
    }

    /// The `company_id` column that fences this model, or `None` if the model is not
    /// company-scoped.
    ///
    /// Mirrors the Rust generator's `company_field()` polarity exactly (rust.rs): a column
    /// literally named `company_id` fences the table **unless** it carries `@global`. A model
    /// with no such column (a child row like `SalesInvoiceItem`, or true reference data) is not
    /// fenced. The polarity is opt-*out*: forgetting leaves the table fenced; only a deliberate
    /// `@global` in a diff unfences it.
    fn company_fence_column(model: &Model) -> Option<&str> {
        model
            .fields
            .iter()
            .find(|f| f.name == "company_id" && !f.has_attribute("global"))
            .map(|f| f.name.as_str())
    }

    /// Emit the Row-Level-Security migration for one model, or `None` when the model is not
    /// company-scoped (no policy is generated — the "silence means fenced" polarity maps 1:1 to
    /// "no `company_id` column ⇒ no policy").
    ///
    /// `module_fence` is the module-level declaration (ADR-0014): `None` (undeclared, legacy)
    /// defaults to `Strict` — byte-identical to pre-ADR-0014 output, enforced by test — and
    /// `Some(CompanyFence::None)` emits nothing for the whole module (validated elsewhere to
    /// never combine with a non-`@global` `company_id` column). Per-model `@global` still
    /// unfences an individual model under any declaration.
    ///
    /// Returns `(up_sql, down_sql)`. The design and every literal here is proven live against
    /// Postgres 16 and recorded in ADR-0008. Load-bearing details:
    ///
    /// - `FORCE ROW LEVEL SECURITY` — a merely-`ENABLE`d policy is bypassed by the table owner;
    ///   `FORCE` fences the owner too. The request role must additionally be a non-superuser
    ///   (superusers always bypass RLS); migrations/seeders run as the owner/superuser and are the
    ///   deliberately-unfenced system path.
    /// - `NULLIF(current_setting('app.company_id', true), '')::uuid` — the `true` makes an unset
    ///   var return NULL rather than erroring, and `NULLIF(..,'')` handles the case where a prior
    ///   `set_config(..,true)` left the session var as `''` (empty string): both collapse to NULL,
    ///   so `company_id = NULL` yields **zero rows** (fail-closed), never a `''::uuid` error.
    /// - `FOR ALL … WITH CHECK` — also rejects write-forgery (a caller scoped to A cannot INSERT a
    ///   B-owned row), giving write-side symmetry at no cost.
    pub fn generate_rls_migration(
        model: &Model,
        module_fence: Option<&CompanyFence>,
    ) -> Option<(String, String)> {
        // Explicit "no company dimension" — nothing is emitted, by declaration.
        if matches!(module_fence, Some(CompanyFence::None)) {
            return None;
        }
        Self::company_fence_column(model)?;
        let fence = module_fence.copied().unwrap_or(CompanyFence::Strict);
        let qualified = model.qualified_table_name();
        let policy = format!("{}_company_isolation", model.collection_name());
        let (mut up, mut down) = company_rls_sql(&fence, &qualified, &policy);
        // Prepend the provenance header (the shared helper emits only the statements so the diff-based
        // migration path can reuse it verbatim).
        up.insert_str(
            0,
            &format!(
                "-- Migration: company row-level-security fence for {qualified}\n\
                 -- Generated by metaphor-schema (ADR-0008). company_id is scoped per request\n\
                 -- via `set_config('app.company_id', <uuid>, true)`; an unset var sees zero rows.\n\n"
            ),
        );
        down.insert_str(
            0,
            &format!("-- Reverse the company RLS fence for {qualified}\n"),
        );
        Some((up, down))
    }

    /// The org twin of [`company_fence_column`](Self::company_fence_column): a column
    /// literally named `org_unit_id` fences the table. There is no opt-out posture to
    /// infer from — a model either carries the scoping key or it doesn't (`@global` on
    /// an `org_unit_id` column is a validation error: the column IS the tenant scoping
    /// key, a global org-scoped row is a contradiction; the filter here is defense in
    /// depth behind that check). Returns the field so callers can read per-model
    /// attributes (`@org_root_shared`) off it.
    fn org_fence_column(model: &Model) -> Option<&Field> {
        model
            .fields
            .iter()
            .find(|f| f.name == "org_unit_id" && !f.has_attribute("global"))
    }

    /// Emit the org fence migration for one model (ADR-0028), or `None` when the model
    /// is not org-scoped.
    ///
    /// Two artifacts per table, both proven live against Postgres 16 by the
    /// backbone-organization / backbone-inventory pilots:
    ///
    /// - the **entitlement-union RLS policy** ([`org_rls_sql`]) — one template, no
    ///   postures: reads and writes must satisfy
    ///   `org_unit_id = ANY(string_to_array(current_setting('app.scope_unit_ids', true), ','))`,
    ///   the union of the session's entitled subtrees (which always contains the root).
    ///   Fail-closed on every unset/empty shape — see [`ORG_SCOPE_PREDICATE_SQL`].
    /// - the **write-path kind guard** ([`org_kind_guard_sql`]) — `org_unit_id` must
    ///   name a company/branch node (`root` additionally when the field carries
    ///   `@org_root_shared`, the home for tenant-shared rows: the union always
    ///   contains the root, so root-anchored rows are shared through the fence
    ///   itself — ADR-0028 forbids the old NULL-arm escape).
    ///
    /// `module_org_fence` undeclared (`None`) + an `org_unit_id` column is a
    /// validation error — unlike the company fence there is no legacy posture to
    /// infer, so emission stays silent rather than guessing a fence; the validator is
    /// what stops that state from reaching codegen.
    ///
    /// Pure strings, shared verbatim with the diff-based re-key path (same contract
    /// as the company twin). Returns `(up_sql, down_sql)`.
    pub fn generate_org_rls_migration(
        model: &Model,
        module_org_fence: Option<&OrgFence>,
    ) -> Option<(String, String)> {
        // No org dimension by declaration — nothing is emitted (validation elsewhere
        // forbids combining this with an org_unit_id column).
        if matches!(module_org_fence, Some(OrgFence::None)) {
            return None;
        }
        let field = Self::org_fence_column(model)?;
        // Undeclared + an org column is a validation error; never infer a fence.
        module_org_fence?;
        let allow_root = field.has_attribute("org_root_shared");
        let qualified = model.qualified_table_name();
        let bare = qualified.rsplit('.').next().unwrap_or(&qualified);
        let policy = format!("{bare}_org_unit_isolation");
        let (policy_up, policy_down) = org_rls_sql(&qualified, &policy);
        let (guard_up, guard_down) = org_kind_guard_sql(&qualified, allow_root);
        let mut up = format!(
            "-- Migration: org row-level-security fence for {qualified}\n\
             -- Generated by metaphor-schema (ADR-0028). org_unit_id is scoped per request\n\
             -- via `set_config('app.scope_unit_ids', <csv>, true)`, the union of the\n\
             -- session's entitled subtrees; unset or empty sees zero rows. Shared rows\n\
             -- anchor on the root node (always in the union), never on a NULL key.\n\n"
        );
        up.push_str(&policy_up);
        up.push('\n');
        up.push_str(&guard_up);
        let mut down = guard_down;
        down.push('\n');
        down.push_str(&policy_down);
        down.insert_str(0, &format!("-- Reverse the org fence for {qualified}\n"));
        Some((up, down))
    }

    fn generate_column(&self, field: &Field) -> Result<String, GenerateError> {
        let mut sql_type = self.type_to_sql(&field.type_ref);
        let mut constraints: Vec<String> = Vec::new();

        // @precision(p, s) → NUMERIC(p, s). Without this the schema attribute was silently dropped and the
        // column emitted as a bare, unbounded NUMERIC (a program-wide gap the 2026-07-11 hardening audit
        // flagged: unbounded scale + no enforced precision). Applies to any type that maps to NUMERIC.
        if sql_type == "NUMERIC" {
            if let Some(prec) = field.find_attribute("precision") {
                let p = prec.args.first().and_then(|(_, v)| v.as_int());
                let s = prec.args.get(1).and_then(|(_, v)| v.as_int());
                if let (Some(p), Some(s)) = (p, s) {
                    sql_type = format!("NUMERIC({}, {})", p, s);
                } else if let Some(p) = p {
                    sql_type = format!("NUMERIC({})", p);
                }
            }
        }

        // Special handling for @audit_metadata: JSONB column with audit fields default
        // This handles its own NOT NULL and DEFAULT, so check first to avoid duplicates
        if field.has_attribute("audit_metadata") {
            constraints.push("NOT NULL".to_string());
            constraints.push(format!("DEFAULT {}", AUDIT_METADATA_DEFAULT_JSON));
        } else {
            // NOT NULL constraint (only for non-audit-metadata fields)
            if field.is_required() && !field.type_ref.is_optional() {
                constraints.push("NOT NULL".to_string());
            }

            // DEFAULT value
            if let Some(default) = field.default_value() {
                let default_sql = self.default_to_sql(default, &field.type_ref);
                constraints.push(format!("DEFAULT {}", default_sql));
            } else if field.has_attribute("id")
                && matches!(field.type_ref, TypeRef::Primitive(PrimitiveType::Uuid))
            {
                constraints.push("DEFAULT gen_random_uuid()".to_string());
            }
        }

        // JSONB type validation CHECK constraint (when field has jsonb_schema attribute)
        // Skip for audit_metadata fields since the default value ensures correct structure
        if field.has_attribute("jsonb_type") && !field.has_attribute("audit_metadata") {
            if let Some(schema_attr) = field.find_attribute("jsonb_schema") {
                if let Some(schema_json) = schema_attr.get_string_arg() {
                    // Generate CHECK constraint for JSONB field validation
                    // This validates required fields and basic structure
                    if let Some(check) = self.generate_jsonb_check(&field.name, schema_json) {
                        constraints.push(check);
                    }
                }
            }
        }

        // @non_negative → a column CHECK. Without this the attribute was enforced only in hand-authored
        // write services, and every OTHER writer (the generic 12-endpoint CRUD stack, a raw INSERT) could
        // write a negative value — the recurring defect the hardening audit found being hand-patched with a
        // DB CHECK module after module. Emitting it here closes every writer for every future module. A
        // column CHECK also passes for NULL, so it is safe on optional fields.
        if field.has_attribute("non_negative") {
            constraints.push(format!("CHECK ({} >= 0)", quote_ident(&field.name)));
        }

        let constraint_str = if constraints.is_empty() {
            String::new()
        } else {
            format!(" {}", constraints.join(" "))
        };

        Ok(format!(
            "    {} {}{}",
            quote_ident(&field.name),
            sql_type,
            constraint_str
        ))
    }

    /// Generate JSONB CHECK constraint for type validation
    fn generate_jsonb_check(&self, field_name: &str, schema_json: &str) -> Option<String> {
        // Parse the schema JSON
        let schema: serde_json::Value = match serde_json::from_str(schema_json) {
            Ok(v) => v,
            Err(_) => return None,
        };

        let obj = schema.as_object()?;
        let mut checks = Vec::new();

        // Generate checks for required fields
        for (name, field_schema) in obj {
            let optional = field_schema
                .get("optional")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            if !optional {
                // Required field must be present
                checks.push(format!("{} ? '{}'", field_name, name));
            }
        }

        if checks.is_empty() {
            return None;
        }

        Some(format!("CHECK ({})", checks.join(" AND ")))
    }

    /// Generate audit metadata triggers for automatic timestamp management
    /// Creates triggers that automatically set created_at and updated_at in the metadata JSONB field
    fn generate_audit_triggers(
        &self,
        output: &mut String,
        model: &Model,
        field: &Field,
    ) -> Result<(), GenerateError> {
        let field_name = &field.name;
        // Table reference is schema-qualified; the trigger function is qualified
        // into the table's schema so two same-named tables in different schemas
        // don't collide on one `public` function. Trigger *names* stay bare —
        // Postgres scopes them to their table.
        let qualified_table = model.qualified_table_name();
        let bare = model.collection_name();
        let trigger_func_name = model.audit_function_name();
        let insert_trigger_name = format!("{}_insert_audit", bare);
        let update_trigger_name = format!("{}_update_audit", bare);

        writeln!(
            output,
            "-- Triggers for automatic {} timestamp management",
            field_name
        )
        .unwrap();
        writeln!(
            output,
            "-- Automatically sets created_at on INSERT and updated_at on UPDATE"
        )
        .unwrap();
        writeln!(output).unwrap();

        // Create trigger function for INSERT (sets created_at)
        writeln!(
            output,
            "-- Function to set {}->'created_at' on INSERT",
            field_name
        )
        .unwrap();
        writeln!(
            output,
            "CREATE OR REPLACE FUNCTION {}() RETURNS trigger AS $$",
            trigger_func_name
        )
        .unwrap();
        writeln!(output, "BEGIN").unwrap();
        writeln!(output, "    IF TG_OP = 'INSERT' THEN").unwrap();
        let q = quote_ident(field_name);
        writeln!(
            output,
            "        NEW.{} = jsonb_set(NEW.{}::jsonb, '{{created_at}}', to_jsonb(NOW()));",
            q, q
        )
        .unwrap();
        writeln!(
            output,
            "        NEW.{} = jsonb_set(NEW.{}::jsonb, '{{updated_at}}', to_jsonb(NOW()));",
            q, q
        )
        .unwrap();
        writeln!(output, "    ELSIF TG_OP = 'UPDATE' THEN").unwrap();
        writeln!(
            output,
            "        NEW.{} = jsonb_set(NEW.{}::jsonb, '{{updated_at}}', to_jsonb(NOW()));",
            q, q
        )
        .unwrap();
        writeln!(output, "    END IF;").unwrap();
        writeln!(output, "    RETURN NEW;").unwrap();
        writeln!(output, "END;").unwrap();
        writeln!(output, "$$ LANGUAGE plpgsql;").unwrap();
        writeln!(output).unwrap();

        // Create INSERT trigger
        writeln!(output, "-- Trigger to set timestamps on INSERT",).unwrap();
        writeln!(
            output,
            "DROP TRIGGER IF EXISTS {} ON {};",
            insert_trigger_name, qualified_table
        )
        .unwrap();
        writeln!(
            output,
            "CREATE TRIGGER {} BEFORE INSERT ON {}",
            insert_trigger_name, qualified_table
        )
        .unwrap();
        writeln!(
            output,
            "    FOR EACH ROW EXECUTE FUNCTION {}();",
            trigger_func_name
        )
        .unwrap();
        writeln!(output).unwrap();

        // Create UPDATE trigger
        writeln!(output, "-- Trigger to set updated_at on UPDATE",).unwrap();
        writeln!(
            output,
            "DROP TRIGGER IF EXISTS {} ON {};",
            update_trigger_name, qualified_table
        )
        .unwrap();
        writeln!(
            output,
            "CREATE TRIGGER {} BEFORE UPDATE ON {}",
            update_trigger_name, qualified_table
        )
        .unwrap();
        writeln!(
            output,
            "    FOR EACH ROW EXECUTE FUNCTION {}();",
            trigger_func_name
        )
        .unwrap();

        Ok(())
    }

    fn generate_index(
        &self,
        table_name: &str,
        qualified_table: &str,
        index: &Index,
        model: &Model,
    ) -> Result<String, GenerateError> {
        // Index *name* derives from the bare table name (Postgres scopes the
        // index to the table's schema); the `ON` target is schema-qualified.
        // Index FIELDS may be SQL expressions (e.g. a JSONB sub-key like
        // `(metadata->>'deleted_at')`), which are valid in the `ON (...)` clause
        // but NOT inside an unquoted identifier — so each field is reduced to a
        // valid identifier segment before it goes into the name. Otherwise the
        // generated `CREATE INDEX` is a syntax error at the first `(`.
        let index_name = declared_index_name(table_name, model, index);

        let index_type = match index.index_type {
            IndexType::Unique => "UNIQUE INDEX",
            IndexType::Index => "INDEX",
            IndexType::Fulltext => "INDEX", // PostgreSQL uses GIN for fulltext
            IndexType::Gin => "INDEX",
        };

        let using_clause = match index.index_type {
            IndexType::Fulltext | IndexType::Gin => " USING GIN",
            _ => "",
        };

        // Resolve index fields: check each field exists as a real column,
        // or rewrite as JSONB expression if it's a sub-key of a JSONB field
        let resolved_fields: Vec<String> = index
            .fields
            .iter()
            .map(|field_name| self.resolve_index_field(field_name, model))
            .collect();

        // Extract optional WHERE clause for partial indexes.
        // Audit-metadata sub-keys (e.g. `deleted_at`) referenced bare in the
        // clause must be rewritten to their JSONB expression form, since they
        // aren't real columns when the model stores audit data in an
        // `@audit_metadata` JSONB field.
        let where_clause = index
            .attributes
            .iter()
            .find(|a| a.name == "where")
            .and_then(|a| a.get_string_arg())
            .map(|w| format!(" WHERE {}", self.resolve_where_clause(w, model)))
            .unwrap_or_default();

        Ok(format!(
            "CREATE {} IF NOT EXISTS {}{} ON {} ({}){};",
            index_type,
            index_name,
            using_clause,
            qualified_table,
            resolved_fields.join(", "),
            where_clause
        ))
    }

    /// Resolve an index field name to its SQL column reference.
    ///
    /// If the field exists as a real column, return it as-is.
    /// If the field is a known sub-key of a JSONB field (e.g., `created_at` inside
    /// `metadata` with `@audit_metadata`), return a JSONB expression like
    /// `((metadata->>'created_at'))`.
    fn resolve_index_field(&self, field_name: &str, model: &Model) -> String {
        // If the field is already a JSONB expression (e.g., "(data->>'field')"), pass through as-is
        if field_name.contains("->>") {
            return format!("({})", field_name);
        }

        // Check if field exists as a real column
        if model.fields.iter().any(|f| f.name == field_name) {
            return quote_ident(field_name);
        }

        // Known sub-keys of audit_metadata JSONB fields
        const AUDIT_METADATA_KEYS: &[&str] = &[
            "created_at",
            "updated_at",
            "deleted_at",
            "created_by",
            "updated_by",
            "deleted_by",
        ];

        // Check if the field is a sub-key of an audit_metadata JSONB field
        if AUDIT_METADATA_KEYS.contains(&field_name) {
            if let Some(jsonb_field) = model
                .fields
                .iter()
                .find(|f| f.has_attribute("audit_metadata"))
            {
                return format!("(({}->>'{}'))", jsonb_field.name, field_name);
            }
        }

        // Check if the field is a sub-key of any JSONB field by inspecting defaults
        for f in &model.fields {
            let is_json = matches!(f.type_ref, TypeRef::Primitive(PrimitiveType::Json))
                || matches!(&f.type_ref, TypeRef::Optional(inner) if matches!(inner.as_ref(), TypeRef::Primitive(PrimitiveType::Json)));
            if is_json {
                if let Some(default_val) = f.default_value() {
                    // Extract the raw string from AttributeValue::String,
                    // matching the validator's extraction logic
                    let default_str = match default_val {
                        crate::ast::AttributeValue::String(s) => s.clone(),
                        other => format!("{:?}", other),
                    };
                    if default_str.contains(field_name) {
                        return format!("(({}->>'{}'))", f.name, field_name);
                    }
                }
            }
        }

        // Field not found — emit as-is (will fail at migration time, alerting the developer)
        eprintln!(
            "WARNING: Index field '{}' not found as a column in model '{}'. \
             This will cause a migration error.",
            field_name, model.name
        );
        field_name.to_string()
    }

    /// Rewrite audit-metadata sub-keys appearing as bare identifiers in a
    /// partial-index `WHERE` clause to their JSONB expression form.
    ///
    /// For models carrying an `@audit_metadata` JSONB field (e.g. `metadata`),
    /// `deleted_at` (and the other audit keys) are stored *inside* that JSONB
    /// rather than as real columns. A clause authored as
    /// `WHERE deleted_at IS NULL` would therefore fail with
    /// `column "deleted_at" does not exist`.
    ///
    /// This rewrites bare audit-key identifiers (whole-word, outside string
    /// literals, not already qualified with `table.`) to
    /// `(metadata->>'deleted_at')`. Real columns shadow the JSONB key, so a
    /// model that declares `deleted_at` as a real column is left untouched.
    pub(crate) fn resolve_where_clause(&self, where_clause: &str, model: &Model) -> String {
        const AUDIT_METADATA_KEYS: &[&str] = &[
            "created_at",
            "updated_at",
            "deleted_at",
            "created_by",
            "updated_by",
            "deleted_by",
        ];

        let Some(jsonb_field) = model
            .fields
            .iter()
            .find(|f| f.has_attribute("audit_metadata"))
        else {
            return where_clause.to_string();
        };

        let keys_to_rewrite: Vec<&str> = AUDIT_METADATA_KEYS
            .iter()
            .copied()
            .filter(|key| !model.fields.iter().any(|f| f.name == *key))
            .collect();

        if keys_to_rewrite.is_empty() {
            return where_clause.to_string();
        }

        let mut out = String::with_capacity(where_clause.len());
        let bytes = where_clause.as_bytes();
        let mut i = 0;
        let mut in_string = false;

        while i < bytes.len() {
            let b = bytes[i];

            if in_string {
                out.push(b as char);
                if b == b'\'' {
                    in_string = false;
                }
                i += 1;
                continue;
            }

            if b == b'\'' {
                in_string = true;
                out.push(b as char);
                i += 1;
                continue;
            }

            if b.is_ascii_alphabetic() || b == b'_' {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let ident = &where_clause[start..i];
                let prev_is_dot = start > 0 && bytes[start - 1] == b'.';
                if !prev_is_dot && keys_to_rewrite.contains(&ident) {
                    write!(out, "({}->>'{}')", jsonb_field.name, ident).unwrap();
                } else {
                    out.push_str(ident);
                }
                continue;
            }

            out.push(b as char);
            i += 1;
        }

        out
    }

    fn generate_enum(&self, enum_def: &EnumDef) -> Result<String, GenerateError> {
        let mut output = String::new();
        let type_name = to_snake_case(&enum_def.name);
        let schema = enum_def.schema.as_deref().filter(|s| !s.is_empty());

        // Create enum type
        writeln!(output, "-- Create {} enum type", enum_def.pg_type_name()).unwrap();
        // A type declared in a schema is created there, and looked for there:
        // a same-named type in another schema must not count as "exists".
        if let Some(s) = schema {
            writeln!(output, "CREATE SCHEMA IF NOT EXISTS {};", s).unwrap();
        }
        writeln!(output, "DO $$").unwrap();
        writeln!(output, "BEGIN").unwrap();
        match schema {
            Some(s) => writeln!(
                output,
                "    IF NOT EXISTS (SELECT 1 FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace WHERE t.typname = '{}' AND n.nspname = '{}') THEN",
                type_name, s
            ),
            None => writeln!(
                output,
                "    IF NOT EXISTS (SELECT 1 FROM pg_type WHERE typname = '{}') THEN",
                type_name
            ),
        }
        .unwrap();
        write!(output, "        CREATE TYPE {} AS ENUM (", enum_def.pg_type_name()).unwrap();

        let variants: Vec<String> = enum_def
            .variants
            .iter()
            .map(|v| format!("'{}'", crate::utils::enum_label(&v.name)))
            .collect();

        writeln!(output, "{});", variants.join(", ")).unwrap();
        writeln!(output, "    END IF;").unwrap();
        writeln!(output, "END").unwrap();
        writeln!(output, "$$;").unwrap();

        Ok(output)
    }

    fn generate_foreign_keys(
        &self,
        model: &Model,
        schema: &ResolvedSchema,
    ) -> Result<String, GenerateError> {
        let mut output = String::new();
        let table_name = model.collection_name();
        let qualified_table = model.qualified_table_name();

        for relation in &model.relations {
            // Skip many-to-many relations here - they need join tables
            if relation.relation_type == RelationType::ManyToMany {
                continue;
            }

            // Skip one-to-many relations - the FK column lives on the CHILD table,
            // not on this (parent) table. The child's @one relation handles the FK.
            if relation.relation_type == RelationType::Many {
                continue;
            }

            // Check if this relation should have a database foreign key
            if !relation.has_database_fk() {
                continue;
            }

            // Determine foreign key column name
            let fk_column = if let Some(explicit_fk) = relation.foreign_key() {
                explicit_fk
            } else {
                // Auto-generate FK column name based on relation name
                // For "user" relation -> "user_id"
                format!("{}_id", to_snake_case(&relation.name))
            };

            // Verify the FK column actually exists in this model's fields
            let column_exists = model.fields.iter().any(|f| f.name == fk_column);
            if !column_exists {
                // FK column doesn't exist on this table - skip this constraint
                continue;
            }

            let target_name = get_relation_target_table_qualified(&relation.target, &schema.schema);
            let references = relation.references();

            // Build constraint name (bare table — constraints are scoped to their table)
            let constraint_name = format!("fk_{}_{}", table_name, fk_column);

            // Build ON DELETE clause
            let on_delete = match relation.on_delete() {
                ForeignKeyAction::Cascade => "ON DELETE CASCADE",
                ForeignKeyAction::SetNull => "ON DELETE SET NULL",
                ForeignKeyAction::SetDefault => "ON DELETE SET DEFAULT",
                ForeignKeyAction::Restrict => "ON DELETE RESTRICT",
                ForeignKeyAction::NoAction => "", // default
            };

            // Build ON UPDATE clause
            let on_update = match relation.on_update() {
                ForeignKeyAction::Cascade => "ON UPDATE CASCADE",
                ForeignKeyAction::SetNull => "ON UPDATE SET NULL",
                ForeignKeyAction::SetDefault => "ON UPDATE SET DEFAULT",
                ForeignKeyAction::Restrict => "ON UPDATE RESTRICT",
                ForeignKeyAction::NoAction => "", // default
            };

            // Combine actions
            let actions = [on_delete, on_update]
                .iter()
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
                .join(" ");

            let actions_sql = if actions.is_empty() {
                String::new()
            } else {
                format!(" {}", actions)
            };

            writeln!(
                output,
                "ALTER TABLE {} ADD CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {} ({}){};",
                qualified_table, constraint_name, fk_column, target_name, references, actions_sql
            )
            .unwrap();
        }

        Ok(output)
    }

    /// Generate join tables for many-to-many relationships
    fn generate_join_tables(&self, schema: &ResolvedSchema) -> Result<String, GenerateError> {
        let mut output = String::new();

        // Collect all many-to-many relations
        let mut m2m_relations: Vec<(String, &crate::ast::Relation)> = Vec::new();

        for model in &schema.schema.models {
            for relation in &model.relations {
                if relation.relation_type == RelationType::ManyToMany {
                    // Track relation with its source model
                    m2m_relations.push((model.name.clone(), relation));
                }
            }
        }

        // Generate join tables (avoiding duplicates)
        let mut processed_tables = std::collections::HashSet::new();

        for (source_model, relation) in m2m_relations {
            let table_name = if let Some(custom_name) = relation.join_table() {
                custom_name
            } else {
                // Auto-generate: combine both model names alphabetically
                let target_name = get_relation_target_table(&relation.target, &schema.schema);
                let source_name = to_snake_case(&source_model);
                let mut names = [source_name.clone(), target_name.clone()];
                names.sort();
                format!("{}_{}", names[0], names[1])
            };

            // Skip if we already processed this join table
            if !processed_tables.insert(table_name.clone()) {
                continue;
            }

            writeln!(
                output,
                "-- Join table for {} <-> {}",
                source_model,
                get_relation_target_table(&relation.target, &schema.schema)
            )
            .unwrap();
            writeln!(output, "CREATE TABLE IF NOT EXISTS {} (", table_name).unwrap();

            // Determine foreign key column names
            let source_fk = relation
                .join_foreign_key()
                .unwrap_or_else(|| format!("{}_id", to_snake_case(&source_model)));

            let target_name = get_relation_target_table(&relation.target, &schema.schema);
            let target_fk = format!("{}_id", target_name.trim_end_matches('s'));

            // Composite primary key
            writeln!(output, "    {} UUID NOT NULL,", source_fk).unwrap();
            writeln!(output, "    {} UUID NOT NULL,", target_fk).unwrap();
            writeln!(output, "    PRIMARY KEY ({}, {}),", source_fk, target_fk).unwrap();

            writeln!(output, ");").unwrap();
            writeln!(output).unwrap();

            // Foreign key to source table
            let fk1_name = format!("fk_{}_{}_fk", table_name, source_fk);
            let source_table = format!("{}s", to_snake_case(&source_model)); // pluralize
            writeln!(
                output,
                "ALTER TABLE {} ADD CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {} (id) ON DELETE CASCADE;",
                table_name, fk1_name, source_fk, source_table
            ).unwrap();
            writeln!(output).unwrap();

            // Foreign key to target table
            let fk2_name = format!("fk_{}_{}_fk", table_name, target_fk);
            writeln!(
                output,
                "ALTER TABLE {} ADD CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {} (id) ON DELETE CASCADE;",
                table_name, fk2_name, target_fk, target_name
            ).unwrap();
            writeln!(output).unwrap();

            // Indexes for join table
            writeln!(
                output,
                "CREATE INDEX IF NOT EXISTS {} ON {} ({});",
                index_name(&format!("idx_{}_{}", table_name, source_fk)), table_name, source_fk
            )
            .unwrap();
            writeln!(
                output,
                "CREATE INDEX IF NOT EXISTS {} ON {} ({});",
                index_name(&format!("idx_{}_{}", table_name, target_fk)), table_name, target_fk
            )
            .unwrap();
            writeln!(output).unwrap();
        }

        Ok(output)
    }

    fn type_to_sql(&self, type_ref: &TypeRef) -> String {
        match type_ref {
            TypeRef::Primitive(p) => p.postgres_type().to_string(),
            // Assume it's an enum; named with its schema when it declares one.
            TypeRef::Custom(name) => match self.enum_schemas.get(name) {
                Some(s) => format!("{}.{}", s, to_snake_case(name)),
                None => to_snake_case(name),
            },
            TypeRef::Array(inner) => format!("{}[]", self.type_to_sql(inner)),
            TypeRef::Optional(inner) => self.type_to_sql(inner),
            TypeRef::Map { .. } => "JSONB".to_string(),
            TypeRef::ModuleRef { .. } => "TEXT".to_string(), // Cross-module refs stored as IDs
        }
    }

    fn default_to_sql(&self, value: &crate::ast::AttributeValue, type_ref: &TypeRef) -> String {
        // Check if this is a JSON/JSONB field type
        let is_json_field = matches!(type_ref, TypeRef::Primitive(PrimitiveType::Json))
            || matches!(type_ref, TypeRef::Optional(inner) if matches!(inner.as_ref(), TypeRef::Primitive(PrimitiveType::Json)));

        match value {
            crate::ast::AttributeValue::String(s) => {
                // For JSON fields, try to validate and cast string as JSONB
                if is_json_field {
                    // Check if string looks like JSON (starts with { or [)
                    let trimmed = s.trim();
                    if trimmed.starts_with('{') || trimmed.starts_with('[') {
                        format!("'{}'::jsonb", s.replace("'", "''"))
                    } else {
                        format!("'{}'", s)
                    }
                } else {
                    format!("'{}'", s)
                }
            }
            crate::ast::AttributeValue::Int(n) => n.to_string(),
            crate::ast::AttributeValue::Float(n) => n.to_string(),
            crate::ast::AttributeValue::Bool(b) => b.to_string().to_uppercase(),
            crate::ast::AttributeValue::Ident(s) => {
                // Handle special defaults
                match s.as_str() {
                    "uuid" => "gen_random_uuid()".to_string(),
                    "now" => "NOW()".to_string(),
                    "true" => "TRUE".to_string(),
                    "false" => "FALSE".to_string(),
                    _ => format!("'{}'", s), // Treat as enum value
                }
            }
            crate::ast::AttributeValue::Array(arr) => {
                // Serialize array to JSON
                if let Ok(json) = serde_json::to_string(arr) {
                    format!("'{}'::jsonb", json.replace("'", "''"))
                } else {
                    "'[]'::jsonb".to_string()
                }
            }
            crate::ast::AttributeValue::Object(obj) => {
                // Serialize object to JSONB
                if let Ok(json) = serde_json::to_string(obj) {
                    format!("'{}'::jsonb", json.replace("'", "''"))
                } else {
                    "'{}'::jsonb".to_string()
                }
            }
        }
    }
}

impl Default for SqlGenerator {
    fn default() -> Self {
        Self::new()
    }
}

impl Generator for SqlGenerator {
    fn generate(&self, schema: &ResolvedSchema) -> Result<GeneratedOutput, GenerateError> {
        // The enum lookup belongs to one run over one schema, so the run owns
        // it: the configured generator stays immutable and can be reused.
        let run = SqlGenerator {
            version: self.version.clone(),
            split: self.split,
            enum_schemas: schema
                .schema
                .enums
                .iter()
                .filter_map(|e| {
                    e.schema
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .map(|s| (e.name.clone(), s.to_string()))
                })
                .collect(),
        };
        let mut output = GeneratedOutput::new();

        if run.split {
            // Split mode: generate separate files for each model
            run.generate_split(&mut output, schema)?;
        } else {
            // Single file mode: generate one migration file
            run.generate_single(&mut output, schema)?;
        }

        Ok(output)
    }

    fn name(&self) -> &'static str {
        "sql"
    }
}

impl SqlGenerator {
    /// Generate split migration files (one per model)
    /// Generate split migration files: one paired `<ts>_<name>.up.sql` /
    /// `<ts>_<name>.down.sql` per migration, with foreign keys inlined into
    /// each table's file when topologically safe.
    ///
    /// Layout:
    /// 1. `<ts>_create_enums.{up,down}.sql` (if any enums)
    /// 2. `<ts>_create_<table>.{up,down}.sql` for each model in dependency order
    ///    — contains `CREATE TABLE`, indexes, audit triggers, and any
    ///    forward/self FK constraints whose target is already created. The
    ///    paired `.down.sql` is `DROP TABLE … CASCADE` (which auto-drops
    ///    constraints from other tables that reference it).
    /// 3. `<ts>_create_join_tables.{up,down}.sql` (if any m2m relations)
    /// 4. `<ts>_add_deferred_foreign_keys.{up,down}.sql` (only if cycles)
    ///    — holds the FK back-edges that close cross-table cycles and
    ///    therefore can't be inlined safely. `.down.sql` drops only the keys
    ///    its up added (marked with a comment, see [`migration_mark`]).
    ///
    /// Timestamps are deterministic (fixed base + 1s offset per migration) so
    /// regenerating produces stable file names; hand-authored migrations
    /// added later should use real wall-clock timestamps to slot in naturally.
    fn generate_split(
        &self,
        output: &mut GeneratedOutput,
        schema: &ResolvedSchema,
    ) -> Result<(), GenerateError> {
        let module_name = to_snake_case(&schema.schema.name);
        let mut counter: usize = 0;

        // 1. Enums
        if !schema.schema.enums.is_empty() {
            let ts = Self::timestamp_for(counter);
            counter += 1;
            let mut up = String::new();
            writeln!(up, "-- Enum types for {} module", module_name).unwrap();
            writeln!(up, "-- Generated by metaphor-schema").unwrap();
            writeln!(up).unwrap();
            for enum_def in &schema.schema.enums {
                let enum_sql = self.generate_enum(enum_def)?;
                writeln!(up, "{}", enum_sql).unwrap();
            }

            let mut down = String::new();
            writeln!(down, "-- Down: drop enum types for {} module", module_name).unwrap();
            for enum_def in schema.schema.enums.iter().rev() {
                writeln!(down, "DROP TYPE IF EXISTS {} CASCADE;", enum_def.pg_type_name()).unwrap();
            }

            output.add_file(
                PathBuf::from(format!("migrations/{}_create_enums.up.sql", ts)),
                up,
            );
            output.add_file(
                PathBuf::from(format!("migrations/{}_create_enums.down.sql", ts)),
                down,
            );
        }

        // 2. Topologically sort models, detecting cycle back-edges to defer
        let (order, deferred) = Self::topo_sort_models(&schema.schema.models, schema);
        let mut deferred_by_model: std::collections::HashMap<
            usize,
            std::collections::HashSet<usize>,
        > = std::collections::HashMap::new();
        for &(model_idx, rel_idx) in &deferred {
            deferred_by_model
                .entry(model_idx)
                .or_default()
                .insert(rel_idx);
        }

        // Set of enum names known to the schema — used below to identify
        // which `TypeRef::Custom(...)` fields are enums (vs models / VOs).
        let enum_by_name: std::collections::HashMap<&str, &EnumDef> = schema
            .schema
            .enums
            .iter()
            .map(|e| (e.name.as_str(), e))
            .collect();

        // 3. Per-model paired migrations
        for &model_idx in &order {
            let model = &schema.schema.models[model_idx];
            let model_snake = to_snake_case(&model.name);
            let ts = Self::timestamp_for(counter);
            counter += 1;

            // Prepend `CREATE TYPE ... IF NOT EXISTS` blocks for every enum
            // this table's fields reference. Makes the per-model migration
            // self-contained: a new enum declared alongside a new model
            // gets created on the next non-`--force` regen (the consolidated
            // `create_enums.up.sql` would otherwise be skipped because it
            // already exists, silently dropping the new enum). The DO-block
            // in `generate_enum` is idempotent so this is safe to re-run.
            // Emit the `-- Generated by metaphor-schema` marker first so it
            // always lives within the first few lines of the file — the
            // `is_generator_authored_migration` check scans the top ~10 lines
            // for the marker, and an enum-heavy prelude can otherwise push it
            // past that window.
            let mut up = String::new();
            writeln!(up, "-- Migration: Create {} table", model.collection_name()).unwrap();
            writeln!(up, "-- Generated by metaphor-schema").unwrap();
            writeln!(up).unwrap();
            let mut seen_enums: std::collections::HashSet<&str> = std::collections::HashSet::new();
            for field in &model.fields {
                if let Some(enum_name) = extract_custom_type_name(&field.type_ref) {
                    if let Some(enum_def) = enum_by_name.get(enum_name) {
                        if seen_enums.insert(enum_name) {
                            up.push_str(&self.generate_enum(enum_def)?);
                            up.push('\n');
                        }
                    }
                }
            }
            // `generate_table` repeats its own header — strip it to avoid
            // a duplicate `-- Migration:` block now that we've emitted one
            // up front.
            let table_sql = self.generate_table(model)?;
            up.push_str(strip_generated_header(&table_sql));
            let inline_fks = self.generate_foreign_keys_filtered(
                model,
                schema,
                deferred_by_model.get(&model_idx),
            )?;
            if !inline_fks.is_empty() {
                writeln!(up).unwrap();
                writeln!(
                    up,
                    "-- Inline foreign key constraints (forward + self refs)"
                )
                .unwrap();
                up.push_str(&inline_fks);
            }

            let mut down = String::new();
            writeln!(down, "-- Down: drop {} table", model.qualified_table_name()).unwrap();
            writeln!(
                down,
                "DROP TABLE IF EXISTS {} CASCADE;",
                model.qualified_table_name()
            )
            .unwrap();
            // Trigger functions are co-located with the table; CASCADE on the
            // table doesn't drop them, so undo them explicitly.
            for field in &model.fields {
                if field.has_attribute("audit_metadata") {
                    writeln!(
                        down,
                        "DROP FUNCTION IF EXISTS {}() CASCADE;",
                        model.audit_function_name()
                    )
                    .unwrap();
                }
            }

            output.add_file(
                PathBuf::from(format!(
                    "migrations/{}_create_{}_table.up.sql",
                    ts, model_snake
                )),
                up,
            );
            output.add_file(
                PathBuf::from(format!(
                    "migrations/{}_create_{}_table.down.sql",
                    ts, model_snake
                )),
                down,
            );
        }

        // 4. Join tables for many-to-many relations
        let join_tables_sql = self.generate_join_tables(schema)?;
        if !join_tables_sql.is_empty() {
            let ts = Self::timestamp_for(counter);
            counter += 1;
            let mut up = String::new();
            writeln!(up, "-- Join tables for {} module", module_name).unwrap();
            writeln!(up, "-- Generated by metaphor-schema").unwrap();
            writeln!(up).unwrap();
            writeln!(up, "{}", join_tables_sql).unwrap();

            let mut down = String::new();
            writeln!(down, "-- Down: drop join tables for {} module", module_name).unwrap();
            let mut seen = std::collections::HashSet::new();
            for model in &schema.schema.models {
                for relation in &model.relations {
                    if relation.relation_type != RelationType::ManyToMany {
                        continue;
                    }
                    let table_name = if let Some(custom) = relation.join_table() {
                        custom
                    } else {
                        let target = get_relation_target_table(&relation.target, &schema.schema);
                        let source = to_snake_case(&model.name);
                        let mut names = [source, target];
                        names.sort();
                        format!("{}_{}", names[0], names[1])
                    };
                    if seen.insert(table_name.clone()) {
                        writeln!(down, "DROP TABLE IF EXISTS {} CASCADE;", table_name).unwrap();
                    }
                }
            }

            output.add_file(
                PathBuf::from(format!("migrations/{}_create_join_tables.up.sql", ts)),
                up,
            );
            output.add_file(
                PathBuf::from(format!("migrations/{}_create_join_tables.down.sql", ts)),
                down,
            );
        }

        // 5. Deferred FKs (cycle back-edges)
        if !deferred.is_empty() {
            let ts = Self::timestamp_for(counter);
            counter += 1;
            let mark = migration_mark("add_deferred_foreign_keys");
            let mut up = String::new();
            let mut down = String::new();
            writeln!(
                up,
                "-- Deferred foreign keys for {} module (cycle back-edges)",
                module_name
            )
            .unwrap();
            writeln!(up, "-- Generated by metaphor-schema").unwrap();
            writeln!(up).unwrap();
            writeln!(
                down,
                "-- Down: drop deferred foreign keys for {} module",
                module_name
            )
            .unwrap();

            for &(model_idx, rel_idx) in &deferred {
                let model = &schema.schema.models[model_idx];
                let qualified_table = model.qualified_table_name();
                if let Some((constraint_name, alter_sql)) =
                    self.foreign_key_alter_sql(model, rel_idx, schema)?
                {
                    // Guarded like the declared keys: on a database that predates this file the
                    // key may exist already, or stored rows may still reference missing parents.
                    let column = model.relations[rel_idx]
                        .foreign_key()
                        .unwrap_or_else(|| format!("{}_id", to_snake_case(&model.relations[rel_idx].name)));
                    writeln!(up, "{}", guarded_foreign_key(&qualified_table, &column, &constraint_name, &alter_sql, &mark)).unwrap();
                    // Only a key this file added: one an older migration created stays.
                    writeln!(down, "{}", drop_marked_constraint(&qualified_table, &constraint_name, &mark)).unwrap();
                }
            }

            output.add_file(
                PathBuf::from(format!(
                    "migrations/{}_add_deferred_foreign_keys.up.sql",
                    ts
                )),
                up,
            );
            output.add_file(
                PathBuf::from(format!(
                    "migrations/{}_add_deferred_foreign_keys.down.sql",
                    ts
                )),
                down,
            );
        }

        // 6. Every declared foreign key the database does not carry yet. A table's create
        // migration is frozen history, so a key declared (or first read) after the table was
        // created reaches an existing database only through a forward migration. Each key is
        // added only when its column has no foreign key, `NOT VALID` so stored rows do not block
        // it, then validated; where stored rows still reference missing parents the validation
        // is skipped with a notice, and the key refuses new orphans all the same. The file name
        // carries a digest of its keys, so a later set of keys lands as a file of its own. The up
        // marks each key it adds; the down drops only marked keys, never an older migration's.
        let mut keys: Vec<String> = Vec::new();
        let mut drops: Vec<(String, String)> = Vec::new();
        for model in &schema.schema.models {
            for rel_idx in 0..model.relations.len() {
                // Only keys to a model of this module: modules compose through ports, never
                // through a database key into another module's tables.
                let same_module = match &model.relations[rel_idx].target {
                    TypeRef::Custom(t) => schema.schema.models.iter().any(|m| &m.name == t),
                    _ => false,
                };
                if !same_module {
                    continue;
                }
                if let Some((constraint_name, alter_sql)) = self.foreign_key_alter_sql(model, rel_idx, schema)? {
                    let table = model.qualified_table_name();
                    let column = model.relations[rel_idx]
                        .foreign_key()
                        .unwrap_or_else(|| format!("{}_id", to_snake_case(&model.relations[rel_idx].name)));
                    keys.push(guarded_foreign_key(&table, &column, &constraint_name, &alter_sql, MARK_SLOT));
                    drops.push((table, constraint_name));
                }
            }
        }
        if !keys.is_empty() {
            // FNV-1a over the keys: a digest that stays the same across toolchains and runs, so
            // the same keys always name the same file.
            let mut h: u64 = 0xcbf29ce484222325;
            for b in without_mark_lines(&keys.concat()).bytes() {
                h ^= b as u64;
                h = h.wrapping_mul(0x100000001b3);
            }
            let digest = format!("{h:016x}");
            let mark = migration_mark(&format!("add_declared_foreign_keys_{}", &digest[..8]));
            let ts = Self::timestamp_for(counter);
            counter += 1;
            let mut up = String::new();
            writeln!(up, "-- Declared foreign keys for {} module, added where the database lacks them", module_name).unwrap();
            writeln!(up, "-- Generated by metaphor-schema").unwrap();
            writeln!(up).unwrap();
            for k in &keys {
                writeln!(up, "{}", k.replace(MARK_SLOT, &mark)).unwrap();
            }
            let mut down = String::new();
            writeln!(down, "-- Down: drop the declared foreign keys for {} module", module_name).unwrap();
            for (table, constraint_name) in drops.iter().rev() {
                writeln!(down, "{}", drop_marked_constraint(table, constraint_name, &mark)).unwrap();
            }
            output.add_file(PathBuf::from(format!("migrations/{}_add_declared_foreign_keys_{}.up.sql", ts, &digest[..8])), up);
            output.add_file(PathBuf::from(format!("migrations/{}_add_declared_foreign_keys_{}.down.sql", ts, &digest[..8])), down);
        }

        // 7. The rules the write guard refuses, as database constraints too, so a raw-SQL writer
        // or a hand-written service cannot store a row the schema forbids: a CHECK per row rule
        // and field check with an SQL form, a partial unique index per uniqueness rule. Each is
        // added only when its table exists, it is not there yet, and no stored row breaks it; a
        // rule the stored rows still break is skipped with a notice (the guard still refuses new
        // breaks), so a constraint never refuses an unrelated edit of an old row. Names carry the
        // rule's code after `__`, which is how a database refusal maps back to it. Like the declared
        // keys, each object the up adds or renames carries the migration's mark, and the down
        // drops or renames back only a marked one: what older migrations made stays.
        let mut checks: Vec<String> = Vec::new();
        let mut check_drops: Vec<String> = Vec::new();
        for model in &schema.schema.models {
            let table = model.qualified_table_name();
            let bare = model.collection_name();
            // Unique indexes the table's migration created under their `idx_` name before the
            // `uq_` convention: renamed, so a duplicate maps to its code and field.
            for u in model_unique_indexes(&bare, model).into_iter().filter(|u| u.legacy != u.name) {
                checks.push(rename_index_sql(&table, &u.legacy, &u.name, RENAMED_MARK_SLOT));
                check_drops.push(rename_marked_index_back(&table, &u.name, &u.legacy, RENAMED_MARK_SLOT));
            }
            let field_rules = crate::rules::fields::model_field_rules(&schema.schema, model);
            let row_rules = crate::rules::compile::model_row_rules(&schema.schema, model);
            let mut taken: std::collections::HashSet<String> = std::collections::HashSet::new();
            // A field check is named `ck_<table>_<field>_<code>__<code>` (its rule name is
            // `<field>_<code>`); a row rule `ck_<table>_<field>__<code>`, after the field its
            // violation names, so a database refusal maps back to that field. Two row rules
            // naming the same field and code keep the rule's name, as before.
            let named: Vec<(&crate::rules::compile::CompiledRowRule, String, String)> = field_rules
                .iter()
                .map(|r| (r, r.name.clone(), r.name.clone()))
                .chain(row_rules.iter().map(|r| {
                    let segment = if r.path.is_empty() { r.name.clone() } else { r.path.clone() };
                    (r, segment, r.name.clone())
                }))
                .collect();
            for (rule, segment, legacy_segment) in named.into_iter().filter(|(r, _, _)| r.refuse && r.layer == "row" && !r.reads_old) {
                let Some(sql) = rule.sql.as_ref() else { continue };
                let mut name = constraint_name("ck", &bare, &segment, &rule.code);
                if !taken.insert(name.clone()) {
                    name = constraint_name("ck", &bare, &legacy_segment, &rule.code);
                    taken.insert(name.clone());
                }
                let legacy = constraint_name("ck", &bare, &legacy_segment, &rule.code);
                if legacy != name {
                    checks.push(format!(
                        "DO $$\nBEGIN\n    IF to_regclass('{table}') IS NOT NULL\n       AND EXISTS (SELECT 1 FROM pg_constraint WHERE conrelid = to_regclass('{table}') AND conname = '{legacy}')\n       AND NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conrelid = to_regclass('{table}') AND conname = '{name}') THEN\n        ALTER TABLE {table} RENAME CONSTRAINT {legacy} TO {name};\n        COMMENT ON CONSTRAINT {name} ON {table} IS '{RENAMED_MARK_SLOT}';\n    END IF;\nEND $$;\n"
                    ));
                    check_drops.push(rename_marked_constraint_back(&table, &name, &legacy, RENAMED_MARK_SLOT));
                }
                checks.push(format!(
                    "DO $$\nBEGIN\n    IF to_regclass('{table}') IS NOT NULL\n       AND NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conrelid = to_regclass('{table}') AND conname = '{name}') THEN\n        IF EXISTS (SELECT 1 FROM {table} WHERE NOT ({sql})) THEN\n            RAISE NOTICE '{name} not added: stored rows of {table} break it';\n        ELSE\n            ALTER TABLE {table} ADD CONSTRAINT {name} CHECK ({sql});\n            COMMENT ON CONSTRAINT {name} ON {table} IS '{MARK_SLOT}';\n        END IF;\n    END IF;\nEXCEPTION WHEN undefined_column THEN\n    RAISE NOTICE '{name} not added: {table} lacks a column it reads';\nEND $$;\n"
                ));
                check_drops.push(drop_marked_constraint(&table, &name, MARK_SLOT));
            }
            for unique in crate::rules::compile::model_uniqueness_rules(&schema.schema, model) {
                // Named after its keys (`uq_<table>_[<tenant keys>_]<field>__<code>`), so a
                // duplicate maps back to the field it is reported on; an index created under the
                // rule's name before is renamed.
                let name = unique_index_name(&bare, &unique.keys, &unique.code);
                let legacy = constraint_name("uq", &bare, &unique.name, &unique.code);
                if legacy != name {
                    checks.push(rename_index_sql(&table, &legacy, &name, RENAMED_MARK_SLOT));
                    check_drops.push(rename_marked_index_back(&table, &name, &legacy, RENAMED_MARK_SLOT));
                }
                let keys: Vec<String> = unique.keys.iter().map(|k| format!("\"{k}\"")).collect();
                // An index predicate takes only immutable expressions: an enum compared to a
                // literal as itself, not through its `::text` cast.
                let filter = unique.filter_sql.as_ref().map(|f| format!(" WHERE {}", f.replace("::text", ""))).unwrap_or_default();
                // A table named without its schema lives in the connection's current schema, and
                // so does its index.
                let (schema_sql, index_ref) = match table.split_once('.') {
                    Some((schema, _)) => (format!("'{schema}'"), format!("{schema}.{name}")),
                    None => ("current_schema()".to_string(), name.clone()),
                };
                let table_name = table.rsplit('.').next().unwrap_or(&table);
                // A table the host scopes per org unit (ADR-0029) holds each unit's rows side by
                // side, so a declared uniqueness holds within one unit: its keys lead with the unit.
                let create = if unique.keys.iter().any(|k| k == "org_unit_id") {
                    format!("            CREATE UNIQUE INDEX {name} ON {table} ({}){filter};", keys.join(", "))
                } else {
                    format!(
                        "            IF EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = {schema_sql} AND table_name = '{table_name}' AND column_name = 'org_unit_id') THEN\n                CREATE UNIQUE INDEX {name} ON {table} (\"org_unit_id\", {keys}){filter};\n            ELSE\n                CREATE UNIQUE INDEX {name} ON {table} ({keys}){filter};\n            END IF;",
                        keys = keys.join(", ")
                    )
                };
                checks.push(format!(
                    "DO $$\nBEGIN\n    IF to_regclass('{table}') IS NOT NULL AND to_regclass('{index_ref}') IS NULL THEN\n        BEGIN\n{create}\n            COMMENT ON INDEX {index_ref} IS '{MARK_SLOT}';\n        EXCEPTION WHEN unique_violation THEN\n            RAISE NOTICE '{name} not added: stored rows of {table} repeat its keys';\n        WHEN undefined_column THEN\n            RAISE NOTICE '{name} not added: {table} lacks a column it reads';\n        END;\n    END IF;\nEND $$;\n"
                ));
                check_drops.push(drop_marked_index(&index_ref, MARK_SLOT));
            }
        }
        if !checks.is_empty() {
            let mut h: u64 = 0xcbf29ce484222325;
            for b in without_mark_lines(&checks.concat()).bytes() {
                h ^= b as u64;
                h = h.wrapping_mul(0x100000001b3);
            }
            let digest = format!("{h:016x}");
            let mark = migration_mark(&format!("add_declared_checks_{}", &digest[..8]));
            let ts = Self::timestamp_for(counter);
            counter += 1;
            let mut up = String::new();
            writeln!(up, "-- Declared rules for {} module, as database constraints where the database lacks them", module_name).unwrap();
            writeln!(up, "-- Generated by metaphor-schema").unwrap();
            writeln!(up).unwrap();
            for c in &checks {
                writeln!(up, "{}", c.replace(MARK_SLOT, &mark)).unwrap();
            }
            let mut down = String::new();
            writeln!(down, "-- Down: drop the declared rule constraints for {} module", module_name).unwrap();
            for d in check_drops.iter().rev() {
                writeln!(down, "{}", d.replace(MARK_SLOT, &mark)).unwrap();
            }
            output.add_file(PathBuf::from(format!("migrations/{}_add_declared_checks_{}.up.sql", ts, &digest[..8])), up);
            output.add_file(PathBuf::from(format!("migrations/{}_add_declared_checks_{}.down.sql", ts, &digest[..8])), down);
        }

        // 8. Company row-level-security fence (ADR-0008, ADR-0014).
        //
        // One additive migration per module covering every company-scoped model — emitted LAST so
        // every table (and its deferred FKs) already exists. Kept separate from the create-table
        // migrations on purpose: it applies cleanly to an already-migrated database (the retrofit
        // case), and `ENABLE`/`DROP POLICY IF EXISTS` make it idempotent on re-run. Models with no
        // `company_id` column, or one marked `@global`, contribute nothing — so a module with no
        // fenced tables emits no file. The module-level `company_fence:` declaration (ADR-0014)
        // selects the template; undeclared modules get `strict`, byte-identical to pre-ADR-0014.
        let module_fence = schema.schema.company_fence.as_ref();
        let rls: Vec<(String, String)> = schema
            .schema
            .models
            .iter()
            .filter_map(|m| Self::generate_rls_migration(m, module_fence))
            .collect();
        // A module may hand-author its own RLS fence (e.g. with a fail-loud stray check); setting
        // `config.generators.rls_migration: false` opts out of this generated duplicate.
        let emit_rls = schema
            .schema
            .generators_config
            .as_ref()
            .and_then(|c| c.rls_migration)
            .unwrap_or(true);
        if !rls.is_empty() && emit_rls {
            let ts = Self::timestamp_for(counter);
            let mut up = String::new();
            writeln!(
                up,
                "-- Company RLS fence for {} module (ADR-0008)",
                module_name
            )
            .unwrap();
            writeln!(
                up,
                "-- Generated by metaphor-schema. Requires the app to connect as a"
            )
            .unwrap();
            writeln!(
                up,
                "-- non-superuser role; migrations/seeders run as the owner and bypass."
            )
            .unwrap();
            writeln!(up).unwrap();
            let mut down = String::new();
            writeln!(
                down,
                "-- Down: remove the company RLS fence for {} module",
                module_name
            )
            .unwrap();
            writeln!(down).unwrap();
            // `shared_tree` policies read organization.company_subtree — ship the helper in the
            // same migration, before any policy that depends on it (exactly once).
            if module_fence == Some(&CompanyFence::SharedTree) {
                let (helper_up, helper_down) = company_subtree_helper_sql();
                writeln!(up, "{}", helper_up).unwrap();
                writeln!(up).unwrap();
                writeln!(down, "{}", helper_down).unwrap();
                writeln!(down).unwrap();
            }
            for (u, d) in &rls {
                writeln!(up, "{}", u).unwrap();
                writeln!(down, "{}", d).unwrap();
            }
            output.add_file(
                PathBuf::from(format!("migrations/{}_enable_company_rls.up.sql", ts)),
                up,
            );
            output.add_file(
                PathBuf::from(format!("migrations/{}_enable_company_rls.down.sql", ts)),
                down,
            );
        }

        // 7. Org fence (ADR-0028) — the re-key-sweep destination. One additive
        // migration per module covering every org-scoped model, emitted after the
        // company fence (a re-keyed module still emits both files during the sweep:
        // each declaration governs its own column set, and the company file shrinks
        // as models drop their `company_id` column). A module with no `org_unit_id`
        // column on any model — the pre-sweep state of every module — emits no file.
        // Honors the same `config.generators.rls_migration: false` opt-out.
        let module_org_fence = schema.schema.org_fence.as_ref();
        let org_rls: Vec<(String, String)> = schema
            .schema
            .models
            .iter()
            .filter_map(|m| Self::generate_org_rls_migration(m, module_org_fence))
            .collect();
        if !org_rls.is_empty() && emit_rls {
            let ts = Self::timestamp_for(counter);
            let mut up = String::new();
            writeln!(
                up,
                "-- Org fence for {} module (ADR-0028): entitlement-union policies",
                module_name
            )
            .unwrap();
            writeln!(
                up,
                "-- Generated by metaphor-schema. The session resolver sets"
            )
            .unwrap();
            writeln!(
                up,
                "-- `app.scope_unit_ids` (the union of the entitled subtrees);"
            )
            .unwrap();
            writeln!(
                up,
                "-- unset or empty sees zero rows. Kind guards reject writes"
            )
            .unwrap();
            writeln!(up, "-- naming a node of any other kind.").unwrap();
            writeln!(up).unwrap();
            let mut down = String::new();
            writeln!(
                down,
                "-- Down: remove the org fence for {} module",
                module_name
            )
            .unwrap();
            writeln!(down).unwrap();
            for (u, d) in &org_rls {
                writeln!(up, "{}", u).unwrap();
                writeln!(down, "{}", d).unwrap();
            }
            output.add_file(
                PathBuf::from(format!("migrations/{}_enable_org_fence.up.sql", ts)),
                up,
            );
            output.add_file(
                PathBuf::from(format!("migrations/{}_enable_org_fence.down.sql", ts)),
                down,
            );

            // The kind guards' functions again, on their own: `enable_org_fence` is immutable
            // once applied, so a module migrated before the guards raised coded refusals gets
            // them from this file. Named by a digest of its content, so a later change to the
            // functions lands as a new file too; on a fresh database it replaces each function
            // with itself.
            let functions: Vec<String> = schema
                .schema
                .models
                .iter()
                .filter(|m| Self::org_fence_column(m).is_some() && module_org_fence.is_some_and(|f| !matches!(f, OrgFence::None)))
                .map(|m| org_kind_guard_function_sql(&m.qualified_table_name(), Self::org_fence_column(m).is_some_and(|f| f.has_attribute("org_root_shared"))))
                .collect();
            if !functions.is_empty() {
                let digest = format!("{:08x}", fnv1a(&functions.concat()));
                // After `enable_org_fence`, which takes `counter` itself.
                let ts = Self::timestamp_for(counter + 1);
                let mut up = String::new();
                writeln!(up, "-- Org kind guards for {} module: refusals the service maps to coded violations", module_name).unwrap();
                writeln!(up, "-- Generated by metaphor-schema").unwrap();
                writeln!(up).unwrap();
                for f in &functions {
                    writeln!(up, "{f}").unwrap();
                }
                let mut down = String::new();
                writeln!(down, "-- Down: the kind guards keep their coded refusals; reversing enable_org_fence drops them").unwrap();
                writeln!(down, "DO $$ BEGIN END $$;").unwrap();
                output.add_file(PathBuf::from(format!("migrations/{}_refresh_org_kind_guards_{}.up.sql", ts, digest)), up);
                output.add_file(PathBuf::from(format!("migrations/{}_refresh_org_kind_guards_{}.down.sql", ts, digest)), down);
            }
        }

        // 8. The permission vocabulary and system roles, written into the identity module's tables.
        // Named by a digest of its content, so a change to the vocabulary lands as a new migration
        // (an applied one is never edited); every statement inserts what is missing and nothing is
        // ever deleted, so re-applying it, or applying it after a tenant edited the roles, is safe.
        let rbac = crate::rbac::Rbac::new(&schema.schema);
        let seed = rbac.seed();
        if !seed.permissions.is_empty() {
            let (up, down) = crate::rbac::seed_sql(&module_name, &seed);
            let digest = &crate::rbac::digest(&up)[..8];
            // After everything above, whichever of it was emitted.
            let ts = Self::timestamp_for(counter + 2);
            output.add_file(PathBuf::from(format!("migrations/{}_seed_{}_permissions_{}.up.sql", ts, module_name, digest)), up);
            output.add_file(PathBuf::from(format!("migrations/{}_seed_{}_permissions_{}.down.sql", ts, module_name, digest)), down);
        }

        // 9. The workflow engine's tables, only for a module with a workflow that runs on it. A
        // new migration with a name of its own: the pipeline stamps it after the latest one on disk.
        if super::workflows::mod_file(&schema.schema).is_some() {
            let workflow_schema = super::workflows::workflow_schema(&schema.schema);
            let ts = Self::timestamp_for(counter + 3);
            output.add_file(
                PathBuf::from(format!("migrations/{}_create_workflow_tables.up.sql", ts)),
                super::workflows::migration_up(&workflow_schema, super::workflows::org_fenced(&schema.schema)),
            );
            output.add_file(
                PathBuf::from(format!("migrations/{}_create_workflow_tables.down.sql", ts)),
                super::workflows::migration_down(&workflow_schema),
            );
        }

        Ok(())
    }

    /// Deterministic timestamp for migration filenames.
    ///
    /// Delegates to `super::migration_timestamp_for` so every generator
    /// (sql, audit_triggers, …) shares the same epoch and step.
    fn timestamp_for(index: usize) -> String {
        super::migration_timestamp_for(index)
    }

    /// Topologically sort models so each model is created after its FK
    /// targets. Returns the dependency-respecting order plus the FK
    /// back-edges (cycle breakers) that must be deferred to a trailing
    /// migration.
    ///
    /// Self-references aren't part of the dependency graph (the table has
    /// already been created when the ALTER TABLE runs in the same file).
    fn topo_sort_models(
        models: &[Model],
        schema: &ResolvedSchema,
    ) -> (Vec<usize>, Vec<(usize, usize)>) {
        let n = models.len();
        let name_to_idx: std::collections::HashMap<&str, usize> = models
            .iter()
            .enumerate()
            .map(|(i, m)| (m.name.as_str(), i))
            .collect();

        // edges[i] = (target_model_idx, relation_idx) for in-module FKs.
        // Self-loops are excluded (handled inline in the model's own file).
        let edges: Vec<Vec<(usize, usize)>> = models
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let mut out = Vec::new();
                for (rel_idx, rel) in m.relations.iter().enumerate() {
                    if rel.relation_type == RelationType::ManyToMany {
                        continue;
                    }
                    if rel.relation_type == RelationType::Many {
                        continue;
                    }
                    if !rel.has_database_fk() {
                        continue;
                    }
                    let target_name = match &rel.target {
                        TypeRef::Custom(name) => Some(name.as_str()),
                        TypeRef::Optional(inner) => match inner.as_ref() {
                            TypeRef::Custom(name) => Some(name.as_str()),
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some(name) = target_name {
                        if let Some(&j) = name_to_idx.get(name) {
                            if j != i {
                                out.push((j, rel_idx));
                            }
                        }
                    }
                }
                out
            })
            .collect();

        let _ = schema; // reserved for future cross-module checks

        // Iterative DFS with white/gray/black colouring; gray-targeted edges
        // are back-edges (cycle closers) and get deferred.
        let mut color = vec![0u8; n]; // 0 white, 1 gray, 2 black
        let mut order = Vec::new();
        let mut deferred = Vec::new();
        let mut stack: Vec<(usize, usize)> = Vec::new(); // (node, next_child_index_to_visit)

        for start in 0..n {
            if color[start] != 0 {
                continue;
            }
            color[start] = 1;
            stack.push((start, 0));
            while let Some(&(node, child_idx)) = stack.last() {
                if child_idx >= edges[node].len() {
                    color[node] = 2;
                    order.push(node);
                    stack.pop();
                    continue;
                }
                stack.last_mut().unwrap().1 += 1;
                let (target, rel_idx) = edges[node][child_idx];
                match color[target] {
                    0 => {
                        color[target] = 1;
                        stack.push((target, 0));
                    }
                    1 => {
                        // Back-edge: target is on the current DFS stack, so
                        // emitting this FK before the cycle closes would fail.
                        deferred.push((node, rel_idx));
                    }
                    2 => {} // forward / cross edge already finalised
                    _ => unreachable!(),
                }
            }
        }
        // Post-order DFS finishes a node only after all of its FK targets
        // are finished, so the order produced is already a valid creation
        // sequence — leaves first, dependents last.
        (order, deferred)
    }

    /// Generate FK ALTER TABLE statements for a single model, optionally
    /// skipping a set of relation indices (those deferred to a later
    /// migration).
    fn generate_foreign_keys_filtered(
        &self,
        model: &Model,
        schema: &ResolvedSchema,
        skip: Option<&std::collections::HashSet<usize>>,
    ) -> Result<String, GenerateError> {
        let mut output = String::new();
        for (rel_idx, _) in model.relations.iter().enumerate() {
            if let Some(set) = skip {
                if set.contains(&rel_idx) {
                    continue;
                }
            }
            if let Some((_, alter_sql)) = self.foreign_key_alter_sql(model, rel_idx, schema)? {
                writeln!(output, "{}", alter_sql).unwrap();
            }
        }
        Ok(output)
    }

    /// Build the ALTER TABLE … ADD CONSTRAINT statement for a single
    /// relation. Returns `None` if the relation isn't a database FK
    /// (many-to-many, hasMany inverse, missing column, etc.). Returns the
    /// constraint name alongside the SQL so callers can emit a matching
    /// `DROP CONSTRAINT` in the down migration.
    fn foreign_key_alter_sql(
        &self,
        model: &Model,
        rel_idx: usize,
        schema: &ResolvedSchema,
    ) -> Result<Option<(String, String)>, GenerateError> {
        let relation = &model.relations[rel_idx];
        let qualified_table = model.qualified_table_name();
        let Some(ForeignKeyRef { column: fk_column, constraint: constraint_name, target_table: target_name, target_column: references }) =
            relation_foreign_key(model, rel_idx, &schema.schema)
        else {
            return Ok(None);
        };

        let on_delete = match relation.on_delete() {
            ForeignKeyAction::Cascade => "ON DELETE CASCADE",
            ForeignKeyAction::SetNull => "ON DELETE SET NULL",
            ForeignKeyAction::SetDefault => "ON DELETE SET DEFAULT",
            ForeignKeyAction::Restrict => "ON DELETE RESTRICT",
            ForeignKeyAction::NoAction => "",
        };
        let on_update = match relation.on_update() {
            ForeignKeyAction::Cascade => "ON UPDATE CASCADE",
            ForeignKeyAction::SetNull => "ON UPDATE SET NULL",
            ForeignKeyAction::SetDefault => "ON UPDATE SET DEFAULT",
            ForeignKeyAction::Restrict => "ON UPDATE RESTRICT",
            ForeignKeyAction::NoAction => "",
        };
        let actions = [on_delete, on_update]
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .join(" ");
        let actions_sql = if actions.is_empty() {
            String::new()
        } else {
            format!(" {}", actions)
        };

        let sql = format!(
            "ALTER TABLE {} ADD CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {} ({}){};",
            qualified_table, constraint_name, fk_column, target_name, references, actions_sql
        );
        Ok(Some((constraint_name, sql)))
    }

    /// Generate single migration file (legacy mode)
    fn generate_single(
        &self,
        output: &mut GeneratedOutput,
        schema: &ResolvedSchema,
    ) -> Result<(), GenerateError> {
        let version = self.version.clone().unwrap_or_else(|| {
            // Use fixed version to avoid duplicate files
            "001".to_string()
        });

        let mut migration = String::new();

        // Generate enums first
        for enum_def in &schema.schema.enums {
            let enum_sql = self.generate_enum(enum_def)?;
            writeln!(migration, "{}", enum_sql).unwrap();
            writeln!(migration).unwrap();
        }

        // Generate tables
        for model in &schema.schema.models {
            let table_sql = self.generate_table(model)?;
            writeln!(migration, "{}", table_sql).unwrap();
            writeln!(migration).unwrap();
        }

        // Generate foreign key constraints (after all tables exist)
        for model in &schema.schema.models {
            let fk_sql = self.generate_foreign_keys(model, schema)?;
            if !fk_sql.is_empty() {
                writeln!(migration, "{}", fk_sql).unwrap();
            }
        }

        // Generate join tables for many-to-many relationships
        let join_tables_sql = self.generate_join_tables(schema)?;
        if !join_tables_sql.is_empty() {
            writeln!(migration, "{}", join_tables_sql).unwrap();
        }

        let path = PathBuf::from(format!("migrations/{}_create_tables.up.sql", version));

        output.add_file(path, migration);

        Ok(())
    }
}

/// Strip the leading `-- Migration: ... / -- Generated by metaphor-schema /
/// blank` header that `generate_table` emits. Used when we've already
/// emitted that header at the very top of the file (before the enum
/// prelude) so the marker stays inside the sweep's scan window.
fn strip_generated_header(sql: &str) -> &str {
    let mut iter = sql.char_indices();
    // Skip up to 3 leading header lines.
    let mut consumed_end = 0;
    for _ in 0..3 {
        let Some((idx, _)) = iter.find(|(_, c)| *c == '\n') else {
            break;
        };
        let line_start = consumed_end;
        let line = &sql[line_start..idx];
        let trimmed = line.trim_start();
        if trimmed.starts_with("-- Migration:")
            || trimmed.starts_with("-- Generated by metaphor-schema")
            || trimmed.is_empty()
        {
            consumed_end = idx + 1;
            continue;
        }
        // First non-header line — stop stripping.
        break;
    }
    &sql[consumed_end..]
}

/// Extract the leaf custom type name from a `TypeRef`, descending through
/// `Optional` and `Array` wrappers. Returns `None` for primitives, maps, and
/// cross-module refs (those can't reference a locally-defined enum).
fn extract_custom_type_name(type_ref: &TypeRef) -> Option<&str> {
    match type_ref {
        TypeRef::Custom(name) => Some(name.as_str()),
        TypeRef::Optional(inner) | TypeRef::Array(inner) => extract_custom_type_name(inner),
        _ => None,
    }
}

/// Resolve a relation's target table for use as an FK `REFERENCES` target,
/// schema-qualifying same-module (`Custom`) targets with the target model's own
/// schema (so a FK into a schema-scoped table emits `schema.table`).
///
/// Cross-module (`ModuleRef`) targets are intentionally left bare and resolve via

/// One foreign key, added only when its column carries none: `NOT VALID` so stored rows cannot
/// block it, then validated; when stored rows still reference missing parents the validation is

/// An index's name as Postgres keeps it. A name that fits its 63 bytes is unchanged, so an
/// existing index keeps its name; a longer one keeps its head and ends in a digest of the whole,
/// so two long names sharing their first 63 bytes stay two indexes instead of `IF NOT EXISTS`
/// silently skipping the second.
pub(crate) fn index_name(full: &str) -> String {
    if full.len() <= 63 {
        return full.to_string();
    }
    let tail = format!("_{:08x}", fnv1a(full));
    let mut head = String::new();
    for c in full.chars() {
        if head.len() + c.len_utf8() + tail.len() > 63 {
            break;
        }
        head.push(c);
    }
    format!("{head}{tail}")
}

/// A 32-bit FNV-1a digest: stable across runs and platforms, so a shortened name is too.
fn fnv1a(s: &str) -> u32 {
    let mut h: u32 = 0x811c9dc5;
    for b in s.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x01000193);
    }
    h
}

/// A generated constraint's name: `<prefix>_<table>_<segment>__<code>`, the code after `__` being
/// what a database refusal maps back to (`backbone_core::violation::code_from_constraint`).
/// Postgres keeps 63 bytes of a name, so a longer one shortens its middle to a digest, keeping
/// the code whole: its head then ends in `_<8 hex digits>`, which names no field.
///
/// The segment names the field a refusal is reported on, so the service can read it back when
/// Postgres reports no column (a CHECK never does, nor a unique violation on a table with
/// row-level security):
///
/// - a field check: `ck_<table>_<field>_<code>__<code>` (its rule name is `<field>_<code>`);
/// - a row rule: `ck_<table>_<field>__<code>`, the field its violation names (the first one the
///   rule reads); two row rules naming the same field and code fall back to the rule's name;
/// - a unique index: `uq_<table>_[<tenant keys>_]<field>__<code>` ([`unique_index_name`]).
///
/// Reading the field back: take the part between the prefix and the first `__`, strip
/// `<table>_`, give up on a trailing `_<8 hex digits>`, strip a trailing `_<code>`, then strip
/// leading tenant keys (`company_id_`, `tenant_id_`, `org_unit_id_`, `organization_id_`) while
/// something remains.
fn constraint_name(prefix: &str, table: &str, rule: &str, code: &str) -> String {
    // An identifier holds letters, digits and `_`: a rule named `G-MAIL-3` reads `g_mail_3`.
    let ident = |s: &str| s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c.to_ascii_lowercase() } else { '_' }).collect::<String>();
    let (rule, code) = (ident(rule), ident(code));
    let (rule, code) = (rule.as_str(), code.as_str());
    let full = format!("{prefix}_{table}_{rule}__{code}");
    if full.len() <= 63 {
        return full;
    }
    let tail = format!("_{:08x}__{code}", fnv1a(&full));
    let keep = 63usize.saturating_sub(tail.len()).max(prefix.len() + 1);
    let head: String = format!("{prefix}_{table}_{rule}").chars().take(keep).collect();
    format!("{head}{tail}")
}

/// Key columns that scope a unique key to a tenant: they lead a generated unique index's name,
/// after the table, so a key re-scoped from `company_id` to `org_unit_id` gets a name of its own.
const TENANCY_KEYS: &[&str] = &["company_id", "tenant_id", "org_unit_id", "organization_id"];

/// The column a key names: the innermost identifier of an expression (`lower(code::text)` reads
/// `code`), the key itself otherwise.
fn key_column(key: &str) -> String {
    let inner = key.rsplit('(').next().unwrap_or(key).trim().trim_matches('"');
    let ident: String = inner.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    if ident.is_empty() { sanitize_ident_segment(key) } else { ident.to_ascii_lowercase() }
}

/// The field a refusal of a unique key over `keys` names: the last key that is not a tenant
/// scope or the soft-delete marker, else the last key — the column the service reads out of the
/// key's `DETAIL` when Postgres gives one.
pub(crate) fn unique_key_path(keys: &[String]) -> String {
    let scoped = |k: &String| TENANCY_KEYS.contains(&key_column(k).as_str()) || k.contains("deleted_at");
    keys.iter().rev().find(|k| !scoped(k)).or(keys.last()).map(|k| key_column(k)).unwrap_or_default()
}

/// A generated unique index's name: `uq_<table>_[<tenant keys>_]<path>__<code>`.
///
/// `<path>` is the field a duplicate is reported on ([`unique_key_path`]); the tenant keys among
/// `keys` (`company_id`, `tenant_id`, `org_unit_id`, `organization_id`) lead it, in key order;
/// `<code>` is the violation code (`unique` for `@unique` and `indexes: unique`, the rule's code
/// for a declared uniqueness rule). Postgres reports no column for a unique violation on a table
/// with row-level security, so the service reads the path out of this name. A name longer than
/// 63 bytes ends its head in an 8-hex digest (`…_1a2b3c4d__<code>`), which names no path.
pub(crate) fn unique_index_name(table: &str, keys: &[String], code: &str) -> String {
    let path = unique_key_path(keys);
    let mut segments: Vec<String> = keys.iter().map(|k| key_column(k)).filter(|k| TENANCY_KEYS.contains(&k.as_str()) && *k != path).collect();
    segments.push(path);
    constraint_name("uq", table, &segments.join("_"), code)
}

/// One database foreign key of a model: the column, the constraint (`fk_<table>_<column>`) and
/// what it references. The one source for the generated `FOREIGN KEY` constraints and for the
/// entity's `PersistentEntity::references()`, which the service checks against what the writer
/// can see (Postgres's own key check reads rows row-level security hides).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ForeignKeyRef {
    pub column: String,
    pub constraint: String,
    /// `schema.table` for a target of this module that names its schema, the bare table
    /// otherwise.
    pub target_table: String,
    pub target_column: String,
}

/// The foreign key relation `rel_idx` of `model` gives its table, or `None` when it gives none:
/// a many-to-many or has-many relation, a relation without a database key, or one whose column
/// the model does not have. A `@foreign_key` field attribute is read as such a relation.
pub(crate) fn relation_foreign_key(model: &Model, rel_idx: usize, schema: &crate::ast::ModuleSchema) -> Option<ForeignKeyRef> {
    let relation = model.relations.get(rel_idx)?;
    if matches!(relation.relation_type, RelationType::ManyToMany | RelationType::Many) || !relation.has_database_fk() {
        return None;
    }
    let column = relation.foreign_key().unwrap_or_else(|| format!("{}_id", to_snake_case(&relation.name)));
    if !model.fields.iter().any(|f| f.name == column) {
        return None;
    }
    let target_table = get_relation_target_table_qualified(&relation.target, schema);
    // A declaration may name the far side's relation (`MailActivityType.activities`) rather
    // than a column; the key then points at the target's primary key.
    let target_column = {
        let named = relation.references();
        match &relation.target {
            TypeRef::Custom(t) => match schema.models.iter().find(|m| &m.name == t) {
                Some(target) if target.find_field(&named).is_none() => {
                    target.primary_key().map(|p| p.name.clone()).unwrap_or_else(|| "id".into())
                }
                _ => named,
            },
            _ => named,
        }
    };
    let constraint = format!("fk_{}_{}", model.collection_name(), column);
    Some(ForeignKeyRef { column, constraint, target_table, target_column })
}

/// Every database foreign key of `model`, in relation order ([`relation_foreign_key`]).
pub(crate) fn model_foreign_keys(model: &Model, schema: &crate::ast::ModuleSchema) -> Vec<ForeignKeyRef> {
    (0..model.relations.len()).filter_map(|i| relation_foreign_key(model, i, schema)).collect()
}

/// Stands in for a guarded migration's mark while its statements are collected. The mark names
/// the migration, and the migration's name carries a digest of its statements, so the digest is
/// taken over the statements without the lines that set the mark ([`without_mark_lines`]): the
/// text earlier versions hashed, which keeps the names of the migrations already on disk.
const MARK_SLOT: &str = "@@metaphor-schema-mark@@";

/// The mark an index or constraint gets when a guarded migration renamed it rather than created
/// it, so the down renames it back instead of dropping it.
const RENAMED_MARK_SLOT: &str = "@@metaphor-schema-mark@@ renamed";

/// The comment a guarded migration sets on each object it adds, naming the generator and the
/// migration. Its down removes an object only when it carries this comment, so an object an
/// older migration created (the up skipped it) survives the rollback.
fn migration_mark(base_name: &str) -> String {
    format!("metaphor-schema:{base_name}")
}

/// `sql` without the lines that set a mark: the statements as earlier versions wrote them.
fn without_mark_lines(sql: &str) -> String {
    sql.split_inclusive('\n').filter(|line| !line.contains(MARK_SLOT)).collect()
}

/// `name` in the schema of `table`: an index lives in its table's schema.
fn in_table_schema(table: &str, name: &str) -> String {
    match table.split_once('.') {
        Some((schema, _)) => format!("{schema}.{name}"),
        None => name.to_string(),
    }
}

/// Rename index `from` of `table` to `to` when `from` is there and `to` is not, and mark it as
/// renamed with `mark`: a no-op on a database that never had the old name, and on a re-run.
fn rename_index_sql(table: &str, from: &str, to: &str, mark: &str) -> String {
    format!(
        "DO $$\nBEGIN\n    IF to_regclass('{from_ref}') IS NOT NULL AND to_regclass('{to_ref}') IS NULL THEN\n        ALTER INDEX {from_ref} RENAME TO {to};\n        COMMENT ON INDEX {to_ref} IS '{mark}';\n    END IF;\nEND $$;\n",
        from_ref = in_table_schema(table, from),
        to_ref = in_table_schema(table, to),
    )
}

/// The reverse of [`rename_index_sql`]: rename index `from` back to `to` only when it carries
/// `mark`, so an index that already had its name before the up ran keeps it.
fn rename_marked_index_back(table: &str, from: &str, to: &str, mark: &str) -> String {
    format!(
        "DO $$\nBEGIN\n    IF obj_description(to_regclass('{from_ref}'), 'pg_class') = '{mark}' AND to_regclass('{to_ref}') IS NULL THEN\n        ALTER INDEX {from_ref} RENAME TO {to};\n        COMMENT ON INDEX {to_ref} IS NULL;\n    END IF;\nEND $$;\n",
        from_ref = in_table_schema(table, from),
        to_ref = in_table_schema(table, to),
    )
}

/// Drop index `index_ref` only when it carries `mark`, the comment the up set when it created it.
fn drop_marked_index(index_ref: &str, mark: &str) -> String {
    format!(
        "DO $$\nBEGIN\n    IF obj_description(to_regclass('{index_ref}'), 'pg_class') = '{mark}' THEN\n        DROP INDEX {index_ref};\n    END IF;\nEND $$;\n"
    )
}

/// Drop constraint `name` of `table` only when it carries `mark`, the comment the up set when it
/// added it.
fn drop_marked_constraint(table: &str, name: &str, mark: &str) -> String {
    format!(
        "DO $$\nBEGIN\n    IF EXISTS (SELECT 1 FROM pg_constraint WHERE conrelid = to_regclass('{table}') AND conname = '{name}' AND obj_description(oid, 'pg_constraint') = '{mark}') THEN\n        ALTER TABLE {table} DROP CONSTRAINT {name};\n    END IF;\nEND $$;\n"
    )
}

/// Rename constraint `from` of `table` back to `to` only when it carries `mark`, the comment the
/// up set when it renamed it.
fn rename_marked_constraint_back(table: &str, from: &str, to: &str, mark: &str) -> String {
    format!(
        "DO $$\nBEGIN\n    IF EXISTS (SELECT 1 FROM pg_constraint WHERE conrelid = to_regclass('{table}') AND conname = '{from}' AND obj_description(oid, 'pg_constraint') = '{mark}') AND NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conrelid = to_regclass('{table}') AND conname = '{to}') THEN\n        ALTER TABLE {table} RENAME CONSTRAINT {from} TO {to};\n        COMMENT ON CONSTRAINT {to} ON {table} IS NULL;\n    END IF;\nEND $$;\n"
    )
}

/// One unique index a model's table carries: from `indexes: unique` or a `@unique` field.
pub(crate) struct UniqueIndexName {
    pub keys: Vec<String>,
    /// The name it is created under.
    pub name: String,
    /// The `idx_…` name generations before the `uq_` convention gave it; equal to `name` for an
    /// index the schema names itself.
    pub legacy: String,
}

/// The unique indexes of `model` (bare table `table`), in the order the table's migration
/// creates them: `indexes: unique` first, then `@unique` fields no single-field unique index
/// already covers. Two keys whose names would coincide (same tenant keys and path) keep the
/// second apart with a digest of its keys, which names no path.
pub(crate) fn model_unique_indexes(table: &str, model: &Model) -> Vec<UniqueIndexName> {
    let mut out: Vec<UniqueIndexName> = Vec::new();
    let mut push = |keys: Vec<String>, explicit: Option<&String>, legacy: String| {
        let name = match explicit {
            Some(n) => index_name(n),
            None => {
                let name = unique_index_name(table, &keys, "unique");
                if out.iter().any(|u: &UniqueIndexName| u.name == name) {
                    let tag = format!("{}_{:08x}", unique_key_path(&keys), fnv1a(&keys.join(",")));
                    constraint_name("uq", table, &tag, "unique")
                } else {
                    name
                }
            }
        };
        let legacy = explicit.map(|n| index_name(n)).unwrap_or(legacy);
        out.push(UniqueIndexName { keys, name, legacy });
    };
    for index in model.indexes.iter().filter(|i| matches!(i.index_type, IndexType::Unique)) {
        let slug = index.fields.iter().map(|f| sanitize_ident_segment(f)).collect::<Vec<_>>().join("_");
        push(index.fields.clone(), index.name.as_ref(), index_name(&format!("idx_{table}_{slug}")));
    }
    let explicit_single: std::collections::HashSet<&str> = model
        .indexes
        .iter()
        .filter(|i| matches!(i.index_type, IndexType::Unique) && i.fields.len() == 1)
        .map(|i| i.fields[0].as_str())
        .collect();
    for field in model.fields.iter().filter(|f| f.is_unique() && !f.is_primary_key() && !explicit_single.contains(f.name.as_str())) {
        push(vec![field.name.clone()], None, index_name(&format!("idx_{table}_{}", field.name)));
    }
    out
}

/// The name of one of `model`'s declared indexes (bare table `table`): a unique one by
/// [`model_unique_indexes`], any other `idx_<table>_<fields>` unless the schema names it.
pub(crate) fn declared_index_name(table: &str, model: &Model, index: &Index) -> String {
    if matches!(index.index_type, IndexType::Unique) && index.name.is_none() {
        if let Some(u) = model_unique_indexes(table, model).into_iter().find(|u| u.keys == index.fields) {
            return u.name;
        }
    }
    let name = index.name.clone().unwrap_or_else(|| {
        let slug = index.fields.iter().map(|f| sanitize_ident_segment(f)).collect::<Vec<_>>().join("_");
        format!("idx_{table}_{slug}")
    });
    index_name(&name)
}

/// Add a foreign key only when its column has none yet, `NOT VALID` first and then validated;
/// where stored rows reference missing parents the validation is
/// skipped with a notice, and the key refuses new orphans all the same. The key it adds gets
/// `mark` as its comment, so the down drops only a key this migration added.
fn guarded_foreign_key(table: &str, column: &str, constraint_name: &str, alter_sql: &str, mark: &str) -> String {
    let add = alter_sql.trim_end_matches(';');
    // The table the key points at, so a module whose tables are not all installed skips it.
    let parent = add
        .split(" REFERENCES ")
        .nth(1)
        .and_then(|r| r.split_whitespace().next())
        .unwrap_or(table);
    format!(
        "DO $$\nBEGIN\n    IF to_regclass('{table}') IS NOT NULL AND to_regclass('{parent}') IS NOT NULL AND NOT EXISTS (\n        SELECT 1 FROM pg_constraint c\n        JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = ANY (c.conkey)\n        WHERE c.conrelid = to_regclass('{table}') AND c.contype = 'f' AND a.attname = '{column}'\n    ) THEN\n        {add} NOT VALID;\n        COMMENT ON CONSTRAINT {constraint_name} ON {table} IS '{mark}';\n        BEGIN\n            ALTER TABLE {table} VALIDATE CONSTRAINT {constraint_name};\n        EXCEPTION WHEN foreign_key_violation THEN\n            RAISE NOTICE '{constraint_name} left NOT VALID: stored rows of {table} reference missing rows';\n        END;\n    END IF;\nEND $$;\n"
    )
}

/// the runtime/migration search path — see [`resolve_relation_target_table`] for why.
fn get_relation_target_table_qualified(
    type_ref: &TypeRef,
    schema: &crate::ast::ModuleSchema,
) -> String {
    resolve_relation_target_table(type_ref, schema, true)
}

/// Resolve a relation's target table using the **bare** collection name for
/// same-module targets (no schema qualification).
fn get_relation_target_table(type_ref: &TypeRef, schema: &crate::ast::ModuleSchema) -> String {
    resolve_relation_target_table(type_ref, schema, false)
}

/// Shared resolver for [`get_relation_target_table`] and its qualified variant.
/// When `qualify` is set, a same-module (`Custom`) target uses the target
/// model's `schema.table`; otherwise the bare collection name. Only the `Custom`
/// arm differs — every other arm resolves identically.
fn resolve_relation_target_table(
    type_ref: &TypeRef,
    schema: &crate::ast::ModuleSchema,
    qualify: bool,
) -> String {
    match type_ref {
        TypeRef::Custom(name) => {
            // Look for the model in the schema to get its actual table name.
            schema
                .models
                .iter()
                .find(|m| &m.name == name)
                .map(|m| {
                    if qualify {
                        m.qualified_table_name()
                    } else {
                        m.collection_name()
                    }
                })
                .unwrap_or_else(|| to_snake_case(name) + "s")
        }
        TypeRef::Array(inner) => resolve_relation_target_table(inner, schema, qualify),
        TypeRef::Optional(inner) => resolve_relation_target_table(inner, schema, qualify),
        TypeRef::ModuleRef { name, .. } => {
            // For cross-module references we can't look up the target model (it
            // lives in another module), so derive the table name by convention.
            //
            // Do NOT schema-qualify with the module name. Modules are composed
            // into a single Postgres schema (`public`); a `module.table`
            // reference points at a schema that doesn't exist, so the generated
            // `REFERENCES module.table` ALTER fails silently (the migration
            // runner does not stop on error) and the foreign key is never
            // created. Emit the bare, conventionally-derived table name so the
            // reference resolves via the search path.
            pluralize(&to_snake_case(name))
        }
        _ => "unknown".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{Attribute, AttributeValue, ModuleSchema, PrimitiveType};

    #[test]
    fn tenancy_seal_forces_deferred_constraints_to_check_inside_the_migration() {
        let target = TenancyTableTarget {
            schema: "party".to_string(),
            table: "parties".to_string(),
            allow_root: false,
            uniques: vec![TenancyUnique {
                fields: vec!["name".to_string()],
                where_clause: None,
            }],
        };
        let (up, _down) = tenancy_table_sql(&target);
        // The seal DO-block must be followed by an immediate-constraints switch:
        // deferred family checks would otherwise fire at COMMIT, outside the
        // migration's own error context.
        let seal_end = up.find("END $$;").expect("the seal DO-block terminator");
        let set_pos = up
            .find("SET CONSTRAINTS ALL IMMEDIATE;")
            .expect("the immediate-constraints statement");
        assert!(
            set_pos > seal_end,
            "SET CONSTRAINTS must follow the seal block:\n{up}"
        );
        // It is its own statement, terminated for the migration runner.
        let stmt = &up[set_pos..];
        assert!(
            stmt.starts_with("SET CONSTRAINTS ALL IMMEDIATE;"),
            "the statement carries its own terminator:\n{up}"
        );
    }

    fn create_test_model() -> Model {
        let mut model = Model::new("User");
        model.fields = vec![
            Field {
                name: "id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("id")],
                ..Default::default()
            },
            Field {
                name: "email".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Email),
                attributes: vec![Attribute::new("unique")],
                ..Default::default()
            },
            Field {
                name: "name".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::String),
                attributes: vec![],
                ..Default::default()
            },
        ];
        model
    }

    fn create_test_schema() -> ResolvedSchema {
        let mut schema = ModuleSchema::new("test");
        schema.models.push(create_test_model());
        ResolvedSchema { schema }
    }

    /// A company-scoped model in a named schema, mirroring a real fenced entity.
    fn company_scoped_model() -> Model {
        let mut model = Model::new("SalesInvoice");
        model.schema = Some("selling".to_string());
        model.fields = vec![
            Field {
                name: "id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("id")],
                ..Default::default()
            },
            Field {
                name: "company_id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("required")],
                ..Default::default()
            },
        ];
        model
    }

    #[test]
    fn rls_migration_emits_the_proven_forced_nullif_policy() {
        let (up, down) = SqlGenerator::generate_rls_migration(&company_scoped_model(), None)
            .expect("a model with company_id must get an RLS policy");
        // FORCE is load-bearing: without it the table owner bypasses the policy.
        assert!(
            up.contains("FORCE  ROW LEVEL SECURITY"),
            "must FORCE RLS:\n{up}"
        );
        assert!(
            up.contains("ENABLE ROW LEVEL SECURITY"),
            "must ENABLE RLS:\n{up}"
        );
        // NULLIF is load-bearing: an unset/empty var must yield zero rows, never a ''::uuid error.
        assert!(
            up.contains("NULLIF(current_setting('app.company_id', true), '')::uuid"),
            "fence must NULLIF-guard the session var (fail-closed):\n{up}"
        );
        // FOR ALL + WITH CHECK also blocks write-forgery.
        assert!(
            up.contains("FOR ALL"),
            "policy must cover all commands:\n{up}"
        );
        assert!(
            up.contains("WITH CHECK (company_id ="),
            "policy must guard writes too:\n{up}"
        );
        // Qualified table + a per-table policy name derived from the collection.
        assert!(
            up.contains("selling.sales_invoices"),
            "must target the qualified table:\n{up}"
        );
        assert!(
            up.contains("sales_invoices_company_isolation"),
            "policy name from collection:\n{up}"
        );
        // The down migration cleanly reverses it.
        assert!(
            down.contains("DROP POLICY IF EXISTS sales_invoices_company_isolation"),
            "down drops policy:\n{down}"
        );
        assert!(
            down.contains("DISABLE ROW LEVEL SECURITY"),
            "down disables RLS:\n{down}"
        );
    }

    #[test]
    fn generate_split_emits_the_rls_migration_as_the_last_file() {
        let mut schema = ModuleSchema::new("selling");
        schema.models.push(company_scoped_model());
        let output = SqlGenerator::new()
            .with_split(true)
            .generate(&ResolvedSchema { schema })
            .unwrap();

        // The RLS migration exists as its own additive file...
        let rls_up = output
            .files
            .keys()
            .find(|p| p.to_string_lossy().ends_with("_enable_company_rls.up.sql"))
            .expect("a company-scoped module must get an enable_company_rls migration");
        let sql = &output.files[rls_up];
        assert!(
            sql.contains("FORCE  ROW LEVEL SECURITY"),
            "must FORCE RLS:\n{sql}"
        );
        assert!(
            sql.contains("NULLIF(current_setting('app.company_id', true), '')::uuid"),
            "fail-closed fence expression must be present:\n{sql}"
        );

        // ...and its timestamp sorts AFTER the create-table migration, so the table exists first.
        let table_up = output
            .files
            .keys()
            .find(|p| {
                p.to_string_lossy()
                    .ends_with("_create_sales_invoice_table.up.sql")
            })
            .expect("create-table migration");
        assert!(
            rls_up.to_string_lossy() > table_up.to_string_lossy(),
            "RLS migration must run after the table is created"
        );
    }

    #[test]
    fn rls_migration_skips_global_and_unscoped_models() {
        // @global opts a company_id-bearing table OUT of fencing — no policy.
        let mut global = company_scoped_model();
        global
            .fields
            .iter_mut()
            .find(|f| f.name == "company_id")
            .unwrap()
            .attributes
            .push(Attribute::new("global"));
        assert!(
            SqlGenerator::generate_rls_migration(&global, None).is_none(),
            "@global must unfence — no RLS policy emitted"
        );

        // A model with no company_id column (child row / reference data) gets no policy.
        assert!(
            SqlGenerator::generate_rls_migration(&create_test_model(), None).is_none(),
            "a model without company_id is not fenced"
        );
    }

    // ── org fence (ADR-0028) ────────────────────────────────────────────────────

    /// An org-scoped model in a named schema, mirroring a re-keyed entity
    /// (the inventory warehouses pilot shape).
    fn org_scoped_model() -> Model {
        let mut model = Model::new("Warehouse");
        model.schema = Some("inventory".to_string());
        model.fields = vec![
            Field {
                name: "id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("id")],
                ..Default::default()
            },
            Field {
                name: "org_unit_id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("required")],
                ..Default::default()
            },
        ];
        model
    }

    /// The declared org fence emits both artifacts: the entitlement-union policy
    /// (identical arms on USING and WITH CHECK — one template, no postures) and the
    /// write-path kind guard defaulting to company/branch nodes.
    #[test]
    fn org_rls_emits_the_proven_entitlement_union_fence() {
        let (up, down) =
            SqlGenerator::generate_org_rls_migration(&org_scoped_model(), Some(&OrgFence::Strict))
                .expect("a declared org-scoped model must get the org fence");
        assert!(
            up.contains("FORCE  ROW LEVEL SECURITY"),
            "must FORCE RLS (owner bypass is the whole point of the fence):\n{up}"
        );
        assert!(
            up.contains("ENABLE ROW LEVEL SECURITY"),
            "must ENABLE RLS:\n{up}"
        );
        assert!(
            up.contains("warehouses_org_unit_isolation"),
            "policy name from the bare table:\n{up}"
        );
        let arms = up
            .matches("string_to_array(current_setting('app.scope_unit_ids'")
            .count();
        assert_eq!(
            arms, 2,
            "USING and WITH CHECK must carry the same entitlement-union predicate:\n{up}"
        );
        assert!(
            up.contains("org_unit_id = ANY(string_to_array(current_setting('app.scope_unit_ids', true), ',')::uuid[])"),
            "the proven predicate, verbatim:\n{up}"
        );
        assert!(
            up.contains("inventory.warehouses_org_unit_kind_guard()"),
            "kind guard function lives in the module's schema:\n{up}"
        );
        assert!(
            up.contains("NOT IN ('company', 'branch')"),
            "default guard admits company and branch nodes only:\n{up}"
        );
        assert!(
            !up.contains("'root'"),
            "the default guard must NOT admit root — that is @org_root_shared's call:\n{up}"
        );
        assert!(
            up.contains("BEFORE INSERT OR UPDATE OF org_unit_id"),
            "guard fires on writes to the scoping key:\n{up}"
        );
        // Down reverses both artifacts.
        assert!(
            down.contains("DROP POLICY IF EXISTS warehouses_org_unit_isolation"),
            "down drops the org policy:\n{down}"
        );
        assert!(
            down.contains("DROP FUNCTION IF EXISTS inventory.warehouses_org_unit_kind_guard()"),
            "down drops the kind guard:\n{down}"
        );
    }

    /// `@org_root_shared` widens only the kind guard — the read predicate is
    /// untouched because sharing rides the union (the root is always in it).
    #[test]
    fn org_root_shared_widens_only_the_kind_guard() {
        let mut model = org_scoped_model();
        model
            .fields
            .iter_mut()
            .find(|f| f.name == "org_unit_id")
            .unwrap()
            .attributes
            .push(Attribute::new("org_root_shared"));
        let (up, _down) =
            SqlGenerator::generate_org_rls_migration(&model, Some(&OrgFence::Strict)).unwrap();
        assert!(
            up.contains("NOT IN ('company', 'branch', 'root')"),
            "root-shared models admit root anchors:\n{up}"
        );
        let arms = up
            .matches("string_to_array(current_setting('app.scope_unit_ids'")
            .count();
        assert_eq!(
            arms, 2,
            "the policy itself stays the single template:\n{up}"
        );
    }

    /// The org fence never infers a posture — unlike the company twin, silence is
    /// silence: an undeclared module (or a `none` declaration) with an org column
    /// is a validation error, and emission must not paper over it.
    #[test]
    fn org_fence_never_infers_a_posture() {
        assert!(
            SqlGenerator::generate_org_rls_migration(&org_scoped_model(), None).is_none(),
            "undeclared + org column must emit nothing (the validator owns that error)"
        );
        assert!(
            SqlGenerator::generate_org_rls_migration(&org_scoped_model(), Some(&OrgFence::None))
                .is_none(),
            "org_fence: none + org column must emit nothing (the validator owns that error)"
        );
        assert!(
            SqlGenerator::generate_org_rls_migration(&create_test_model(), Some(&OrgFence::Strict))
                .is_none(),
            "no org column, no org fence"
        );
    }

    /// The module migration carries every org-scoped model's fence and sorts after
    /// the create-table migration — same contract as the company fence file.
    #[test]
    fn org_fence_module_migration_sorts_after_the_table() {
        let mut schema = ModuleSchema::new("inventory");
        schema.models.push(org_scoped_model());
        schema.org_fence = Some(OrgFence::Strict);
        let output = SqlGenerator::new()
            .with_split(true)
            .generate(&ResolvedSchema { schema })
            .unwrap();
        let org_up = output
            .files
            .keys()
            .find(|p| p.to_string_lossy().ends_with("_enable_org_fence.up.sql"))
            .expect("an org-scoped module must get an enable_org_fence migration");
        let sql = &output.files[org_up];
        assert!(
            sql.contains("warehouses_org_unit_isolation"),
            "module file carries the per-model policy:\n{sql}"
        );
        let table_up = output
            .files
            .keys()
            .find(|p| {
                p.to_string_lossy()
                    .ends_with("_create_warehouse_table.up.sql")
            })
            .expect("create-table migration");
        assert!(
            org_up.to_string_lossy() > table_up.to_string_lossy(),
            "org fence migration must run after the table exists"
        );
    }

    /// The kind guard refuses with what the service maps to a coded violation on `org_unit_id`
    /// (a SQLSTATE, the column, and a `tg_<table>__<code>` constraint), never a bare
    /// `RAISE EXCEPTION`; a module whose fence is already applied gets the functions again from
    /// a refresh migration sorted after the fence.
    #[test]
    fn the_org_kind_guard_raises_coded_refusals_and_refreshes_applied_fences() {
        let f = org_kind_guard_function_sql("inventory.warehouses", false);
        assert!(f.contains("USING ERRCODE = 'check_violation', TABLE = 'warehouses', COLUMN = 'org_unit_id', CONSTRAINT = 'tg_warehouses__org_kind_refused';"), "{f}");
        assert!(f.contains("USING ERRCODE = 'foreign_key_violation', TABLE = 'warehouses', COLUMN = 'org_unit_id', CONSTRAINT = 'tg_warehouses__reference_missing';"), "{f}");
        assert!(f.starts_with("CREATE OR REPLACE FUNCTION inventory.warehouses_org_unit_kind_guard() RETURNS trigger AS $$"), "{f}");
        let (up, _) = org_kind_guard_sql("inventory.warehouses", false);
        assert!(up.contains(&f), "the fence installs the same function: {up}");

        let mut schema = ModuleSchema::new("inventory");
        schema.models.push(org_scoped_model());
        schema.org_fence = Some(OrgFence::Strict);
        let output = SqlGenerator::new().with_split(true).generate(&ResolvedSchema { schema }).unwrap();
        let name = |suffix: &str| {
            output.files.keys().map(|p| p.to_string_lossy().to_string()).find(|p| p.contains(suffix)).unwrap_or_else(|| panic!("no {suffix}"))
        };
        let (fence, refresh) = (name("_enable_org_fence.up.sql"), name("_refresh_org_kind_guards_"));
        assert!(refresh > fence, "the refresh runs after the fence: {refresh} vs {fence}");
        assert_ne!(refresh.split('_').next(), fence.split('_').next(), "a version of its own");
        let body = output.files.iter().find(|(p, _)| p.to_string_lossy().contains("_refresh_org_kind_guards_") && p.to_string_lossy().ends_with(".up.sql")).unwrap().1;
        assert!(body.contains("tg_warehouses__org_kind_refused") && !body.contains("CREATE TRIGGER"), "{body}");
    }

    /// ADR-0014: an undeclared module fence must produce byte-identical output
    /// to an explicit `strict` declaration — the compat contract for the ~60
    /// legacy modules that predate the key.
    #[test]
    fn rls_undeclared_fence_matches_strict_byte_for_byte() {
        let model = company_scoped_model();
        let legacy = SqlGenerator::generate_rls_migration(&model, None).unwrap();
        let strict =
            SqlGenerator::generate_rls_migration(&model, Some(&CompanyFence::Strict)).unwrap();
        assert_eq!(legacy.0, strict.0, "undeclared must equal strict (up)");
        assert_eq!(legacy.1, strict.1, "undeclared must equal strict (down)");
    }

    /// ADR-0014 `shared_blank`: both arms gain the shared-NULL escape.
    #[test]
    fn rls_shared_blank_adds_the_null_escape_to_both_arms() {
        let model = company_scoped_model();
        let (up, _down) =
            SqlGenerator::generate_rls_migration(&model, Some(&CompanyFence::SharedBlank)).unwrap();
        assert!(
            up.contains("USING      (company_id = NULLIF(current_setting('app.company_id', true), '')::uuid OR company_id IS NULL)"),
            "USING must gain the shared-NULL arm:\n{up}"
        );
        assert!(
            up.contains("WITH CHECK (company_id = NULLIF(current_setting('app.company_id', true), '')::uuid OR company_id IS NULL)"),
            "WITH CHECK must gain the shared-NULL arm:\n{up}"
        );
    }

    /// ADR-0014 `shared_tree`: the policy reads the subtree helper, and the
    /// module migration ships the helper exactly once, before the policies.
    #[test]
    fn rls_shared_tree_uses_the_subtree_helper_emitted_once() {
        let mut schema = ModuleSchema::new("tree");
        schema.models.push(company_scoped_model());
        schema.company_fence = Some(CompanyFence::SharedTree);
        let output = SqlGenerator::new()
            .with_split(true)
            .generate(&ResolvedSchema { schema })
            .unwrap();

        let rls_up = output
            .files
            .keys()
            .find(|p| p.to_string_lossy().ends_with("_enable_company_rls.up.sql"))
            .expect("shared_tree module must still get its RLS migration");
        let sql = &output.files[rls_up];
        assert!(
            sql.matches("CREATE OR REPLACE FUNCTION organization.company_subtree")
                .count()
                == 1,
            "helper must appear exactly once:\n{sql}"
        );
        assert!(
            sql.contains("USING      (company_id IN (SELECT company_id FROM organization.company_subtree(NULLIF(current_setting('app.company_id', true), '')::uuid)))"),
            "USING must read the subtree helper:\n{sql}"
        );
        // Helper precedes the policy that depends on it.
        let helper_at = sql.find("CREATE OR REPLACE FUNCTION").expect("helper");
        let policy_at = sql.find("CREATE POLICY").expect("policy");
        assert!(
            helper_at < policy_at,
            "helper must be created before the policy"
        );

        let rls_down = output
            .files
            .keys()
            .find(|p| {
                p.to_string_lossy()
                    .ends_with("_enable_company_rls.down.sql")
            })
            .expect("down migration");
        assert!(
            output.files[rls_down]
                .contains("DROP FUNCTION IF EXISTS organization.company_subtree(uuid);"),
            "down must drop the helper"
        );
    }

    /// ADR-0014 `none`: the declaration emits nothing — and a stray non-@global
    /// `company_id` under `none` is the validator's fatal case, not the
    /// generator's (defense in depth: the generator stays silent too).
    #[test]
    fn rls_none_fence_emits_nothing_even_with_a_stray_column() {
        let model = company_scoped_model();
        assert!(
            SqlGenerator::generate_rls_migration(&model, Some(&CompanyFence::None)).is_none(),
            "company_fence: none must emit no policy at all"
        );
    }

    /// Per-model `@global` still unfences under a declared module fence.
    #[test]
    fn rls_global_model_is_unfenced_under_shared_blank() {
        let mut global = company_scoped_model();
        global
            .fields
            .iter_mut()
            .find(|f| f.name == "company_id")
            .unwrap()
            .attributes
            .push(Attribute::new("global"));
        assert!(
            SqlGenerator::generate_rls_migration(&global, Some(&CompanyFence::SharedBlank))
                .is_none(),
            "@global must unfence even under a declared fence"
        );
    }

    #[test]
    fn test_sql_generator_split_creates_files() {
        let schema = create_test_schema();
        let generator = SqlGenerator::new().with_split(true);
        let output = generator.generate(&schema).unwrap();

        // Each migration is a paired .up.sql / .down.sql at the same timestamp.
        assert!(output.files.contains_key(&PathBuf::from(
            "migrations/20260426220000_create_user_table.up.sql"
        )));
        assert!(output.files.contains_key(&PathBuf::from(
            "migrations/20260426220000_create_user_table.down.sql"
        )));
    }

    #[test]
    fn test_sql_generator_single_creates_file() {
        let schema = create_test_schema();
        let generator = SqlGenerator::new().with_split(false);
        let output = generator.generate(&schema).unwrap();

        // Should create single migration file directly in migrations/
        assert!(output
            .files
            .contains_key(&PathBuf::from("migrations/001_create_tables.up.sql")));
    }

    #[test]
    fn test_sql_generator_creates_table() {
        let schema = create_test_schema();
        let generator = SqlGenerator::new().with_split(true);
        let output = generator.generate(&schema).unwrap();

        let content = output
            .files
            .get(&PathBuf::from(
                "migrations/20260426220000_create_user_table.up.sql",
            ))
            .unwrap();

        assert!(content.contains("CREATE TABLE IF NOT EXISTS users"));
        assert!(content.contains("id UUID"));
        assert!(content.contains("email TEXT"));
        assert!(content.contains("PRIMARY KEY (id)"));
    }

    #[test]
    fn test_sql_generator_creates_unique_index() {
        let schema = create_test_schema();
        let generator = SqlGenerator::new().with_split(true);
        let output = generator.generate(&schema).unwrap();

        let content = output
            .files
            .get(&PathBuf::from(
                "migrations/20260426220000_create_user_table.up.sql",
            ))
            .unwrap();

        assert!(content.contains("CREATE UNIQUE INDEX IF NOT EXISTS uq_users_email__unique"));
    }

    /// Audit-metadata models should get text-typed expression indexes on
    /// `created_at`, `updated_at`, and `deleted_at` so range queries against
    /// the JSONB-stored timestamps don't fall back to full table scans.
    /// (ISO-8601 string ordering matches chronological order, so lex compares
    /// behave correctly without needing an IMMUTABLE timestamptz cast.)
    #[test]
    fn test_audit_metadata_emits_timestamp_expression_indexes() {
        let mut model = Model::new("Account");
        model.fields = vec![
            Field {
                name: "id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("id")],
                ..Default::default()
            },
            Field {
                name: "metadata".to_string(),
                type_ref: TypeRef::Custom("Metadata".to_string()),
                attributes: vec![Attribute::new("audit_metadata")],
                ..Default::default()
            },
        ];

        let mut schema = ModuleSchema::new("test");
        schema.models.push(model);
        let resolved = ResolvedSchema { schema };

        let generator = SqlGenerator::new().with_split(true);
        let output = generator.generate(&resolved).unwrap();
        let content = output
            .files
            .get(&PathBuf::from(
                "migrations/20260426220000_create_account_table.up.sql",
            ))
            .unwrap();

        assert!(
            content.contains(
                "idx_accounts_metadata_created_at ON accounts ((metadata->>'created_at'))"
            ),
            "expected created_at expression index, got:\n{}",
            content
        );
        assert!(
            content.contains(
                "idx_accounts_metadata_updated_at ON accounts ((metadata->>'updated_at'))"
            ),
            "expected updated_at expression index, got:\n{}",
            content
        );
        assert!(
            content.contains(
                "idx_accounts_metadata_deleted_at ON accounts ((metadata->>'deleted_at'))"
            ),
            "expected deleted_at expression index (regression check), got:\n{}",
            content
        );
    }

    /// Models with `@audit_metadata` store `deleted_at` inside a JSONB column,
    /// so partial indexes authored as `WHERE deleted_at IS NULL` must be
    /// rewritten to `WHERE (metadata->>'deleted_at') IS NULL` — otherwise the
    /// migration fails with `column "deleted_at" does not exist`.
    #[test]
    fn test_partial_index_where_rewrites_audit_metadata_keys() {
        let mut model = Model::new("Account");
        model.fields = vec![
            Field {
                name: "id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("id")],
                ..Default::default()
            },
            Field {
                name: "account_number".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::String),
                attributes: vec![Attribute::new("required")],
                ..Default::default()
            },
            Field {
                name: "metadata".to_string(),
                type_ref: TypeRef::Custom("Metadata".to_string()),
                attributes: vec![Attribute::new("audit_metadata")],
                ..Default::default()
            },
        ];
        model.indexes.push(Index {
            fields: vec!["account_number".to_string()],
            index_type: IndexType::Unique,
            attributes: vec![Attribute::new("where")
                .with_arg(AttributeValue::String("deleted_at IS NULL".to_string()))],
            ..Default::default()
        });

        let mut schema = ModuleSchema::new("test");
        schema.models.push(model);
        let resolved = ResolvedSchema { schema };

        let generator = SqlGenerator::new().with_split(true);
        let output = generator.generate(&resolved).unwrap();
        let content = output
            .files
            .get(&PathBuf::from(
                "migrations/20260426220000_create_account_table.up.sql",
            ))
            .unwrap();

        assert!(
            content.contains("WHERE (metadata->>'deleted_at') IS NULL"),
            "expected JSONB-rewritten WHERE clause, got:\n{}",
            content
        );
        assert!(
            !content.contains("WHERE deleted_at IS NULL"),
            "raw `deleted_at` should not appear as a top-level column in WHERE, got:\n{}",
            content
        );
    }

    /// String literals inside the WHERE clause must be passed through
    /// unchanged — only bare identifiers are rewritten.
    #[test]
    fn test_partial_index_where_preserves_string_literals() {
        let mut model = Model::new("Job");
        model.fields = vec![
            Field {
                name: "id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("id")],
                ..Default::default()
            },
            Field {
                name: "label".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::String),
                attributes: vec![Attribute::new("required")],
                ..Default::default()
            },
            Field {
                name: "metadata".to_string(),
                type_ref: TypeRef::Custom("Metadata".to_string()),
                attributes: vec![Attribute::new("audit_metadata")],
                ..Default::default()
            },
        ];
        model.indexes.push(Index {
            fields: vec!["label".to_string()],
            index_type: IndexType::Index,
            attributes: vec![Attribute::new("where").with_arg(AttributeValue::String(
                "deleted_at IS NULL AND label != 'deleted_at'".to_string(),
            ))],
            ..Default::default()
        });

        let mut schema = ModuleSchema::new("test");
        schema.models.push(model);
        let resolved = ResolvedSchema { schema };

        let generator = SqlGenerator::new().with_split(true);
        let output = generator.generate(&resolved).unwrap();
        let content = output
            .files
            .get(&PathBuf::from(
                "migrations/20260426220000_create_job_table.up.sql",
            ))
            .unwrap();

        // Bare identifier rewritten:
        assert!(
            content.contains("(metadata->>'deleted_at') IS NULL"),
            "got:\n{}",
            content
        );
        // String literal preserved verbatim:
        assert!(
            content.contains("label != 'deleted_at'"),
            "got:\n{}",
            content
        );
    }

    /// If the model declares `deleted_at` as a real column, that column
    /// shadows the audit-metadata sub-key and the WHERE clause should be
    /// left alone.
    #[test]
    fn test_partial_index_where_skips_rewrite_when_real_column_shadows_audit_key() {
        let mut model = Model::new("Legacy");
        model.fields = vec![
            Field {
                name: "id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("id")],
                ..Default::default()
            },
            Field {
                name: "name".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::String),
                attributes: vec![Attribute::new("required")],
                ..Default::default()
            },
            Field {
                name: "deleted_at".to_string(),
                type_ref: TypeRef::Optional(Box::new(TypeRef::Primitive(PrimitiveType::DateTime))),
                attributes: vec![],
                ..Default::default()
            },
            Field {
                name: "metadata".to_string(),
                type_ref: TypeRef::Custom("Metadata".to_string()),
                attributes: vec![Attribute::new("audit_metadata")],
                ..Default::default()
            },
        ];
        model.indexes.push(Index {
            fields: vec!["name".to_string()],
            index_type: IndexType::Unique,
            attributes: vec![Attribute::new("where")
                .with_arg(AttributeValue::String("deleted_at IS NULL".to_string()))],
            ..Default::default()
        });

        let mut schema = ModuleSchema::new("test");
        schema.models.push(model);
        let resolved = ResolvedSchema { schema };

        let generator = SqlGenerator::new().with_split(true);
        let output = generator.generate(&resolved).unwrap();
        let content = output
            .files
            .get(&PathBuf::from(
                "migrations/20260426220000_create_legacy_table.up.sql",
            ))
            .unwrap();

        assert!(
            content.contains("WHERE deleted_at IS NULL"),
            "real column should not be rewritten, got:\n{}",
            content
        );
        assert!(
            !content.contains("(metadata->>'deleted_at') IS NULL"),
            "should not produce JSONB rewrite when real column shadows the audit key, got:\n{}",
            content
        );
    }

    #[test]
    fn test_sql_generator_creates_paired_down_migration() {
        let schema = create_test_schema();
        let generator = SqlGenerator::new().with_split(true);
        let output = generator.generate(&schema).unwrap();

        // Each up file has a paired down file at the same timestamp; the
        // down drops the table with CASCADE so dependent FKs come along.
        let content = output
            .files
            .get(&PathBuf::from(
                "migrations/20260426220000_create_user_table.down.sql",
            ))
            .unwrap();
        assert!(content.contains("DROP TABLE IF EXISTS users CASCADE"));
    }

    #[test]
    fn test_sql_generator_creates_foreign_key_with_cascade() {
        let mut post_model = Model::new("Post");
        post_model.fields = vec![
            Field {
                name: "id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("id")],
                ..Default::default()
            },
            Field {
                name: "title".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::String),
                attributes: vec![],
                ..Default::default()
            },
            // The FK column the `author` relation refers to must exist as a
            // real field — otherwise the generator's `column_exists` guard
            // skips emitting the constraint.
            Field {
                name: "author_id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![],
                ..Default::default()
            },
        ];

        // Add relation with cascade
        post_model.relations.push(crate::ast::Relation {
            name: "author".to_string(),
            target: TypeRef::Custom("User".to_string()),
            relation_type: RelationType::One,
            attributes: vec![
                Attribute::new("on_delete").with_arg(AttributeValue::Ident("cascade".to_string())),
                Attribute::new("on_update").with_arg(AttributeValue::Ident("cascade".to_string())),
            ],
            ..Default::default()
        });

        let mut schema = ModuleSchema::new("test");
        schema.models.push(post_model);
        schema.models.push(create_test_model());

        let resolved = ResolvedSchema { schema };

        let generator = SqlGenerator::new().with_split(true);
        let output = generator.generate(&resolved).unwrap();

        // FK is now inlined in the source table's file. After topo sort
        // (User has no FK; Post depends on User), User is created first
        // and Post second — so Post's file gets the FK inline, paired
        // with a down that drops the constraint via DROP TABLE CASCADE.
        let fk_content = output
            .files
            .get(&PathBuf::from(
                "migrations/20260426220001_create_post_table.up.sql",
            ))
            .unwrap_or_else(|| {
                panic!(
                    "expected post table at index 1, got files: {:?}",
                    output.files.keys().collect::<Vec<_>>()
                )
            });
        assert!(
            fk_content.contains("ALTER TABLE posts ADD CONSTRAINT fk_posts_author_id"),
            "got:\n{}",
            fk_content
        );
        assert!(
            fk_content.contains("FOREIGN KEY (author_id) REFERENCES users"),
            "got:\n{}",
            fk_content
        );
        assert!(
            fk_content.contains("ON DELETE CASCADE"),
            "got:\n{}",
            fk_content
        );
        assert!(
            fk_content.contains("ON UPDATE CASCADE"),
            "got:\n{}",
            fk_content
        );

        // No global add_foreign_keys file should exist.
        assert!(
            !output
                .files
                .keys()
                .any(|p| p.to_string_lossy().contains("add_foreign_keys")),
            "expected no global add_foreign_keys file when there are no FK cycles, got files: {:?}",
            output.files.keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_cross_module_foreign_key_is_not_schema_qualified() {
        // A cross-module relation target (e.g. `sapiens.User`) must emit an
        // UNqualified table name in the FK. Modules are composed into a single
        // Postgres schema (`public`); `REFERENCES sapiens.users` points at a
        // schema that doesn't exist, so the ALTER fails silently and the
        // constraint is never created. Regression guard for that bug.
        let mut post_model = Model::new("Post");
        post_model.fields = vec![
            Field {
                name: "id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("id")],
                ..Default::default()
            },
            Field {
                name: "author_id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![],
                ..Default::default()
            },
        ];
        // Cross-module relation: author lives in the `sapiens` module.
        post_model.relations.push(crate::ast::Relation {
            name: "author".to_string(),
            target: TypeRef::ModuleRef {
                module: "sapiens".to_string(),
                name: "User".to_string(),
            },
            relation_type: RelationType::One,
            attributes: vec![],
            ..Default::default()
        });

        let mut schema = ModuleSchema::new("test");
        schema.models.push(post_model);
        let resolved = ResolvedSchema { schema };

        let generator = SqlGenerator::new().with_split(true);
        let output = generator.generate(&resolved).unwrap();

        let all: String = output
            .files
            .values()
            .map(|c| c.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            all.contains("FOREIGN KEY (author_id) REFERENCES users"),
            "expected unqualified `REFERENCES users`, got:\n{}",
            all
        );
        assert!(
            !all.contains("REFERENCES sapiens.users"),
            "cross-module FK must not be schema-qualified, got:\n{}",
            all
        );
    }

    #[test]
    fn test_sql_generator_creates_join_table_for_many_to_many() {
        let mut user_model = create_test_model();
        let mut role_model = Model::new("Role");
        role_model.fields = vec![
            Field {
                name: "id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("id")],
                ..Default::default()
            },
            Field {
                name: "name".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::String),
                attributes: vec![Attribute::new("unique")],
                ..Default::default()
            },
        ];

        // Add many-to-many relation
        user_model.relations.push(crate::ast::Relation {
            name: "roles".to_string(),
            target: TypeRef::Array(Box::new(TypeRef::Custom("Role".to_string()))),
            relation_type: RelationType::ManyToMany,
            attributes: vec![Attribute::new("many_to_many")],
            ..Default::default()
        });

        let mut schema = ModuleSchema::new("test");
        schema.models.push(user_model);
        schema.models.push(role_model);

        let resolved = ResolvedSchema { schema };

        let generator = SqlGenerator::new().with_split(true);
        let output = generator.generate(&resolved).unwrap();

        // Verify a join tables file was created
        let join_key = output
            .files
            .keys()
            .find(|k| {
                let s = k.to_string_lossy();
                s.contains("create_join_tables") && s.ends_with(".up.sql")
            })
            .unwrap();
        let join_content = output.files.get(join_key).unwrap();

        // Check for key elements of join table
        assert!(join_content.contains("CREATE TABLE IF NOT EXISTS"));
        assert!(join_content.contains("role_id UUID NOT NULL"));
        assert!(join_content.contains("user_id UUID NOT NULL"));
        assert!(join_content.contains("PRIMARY KEY"));
        assert!(join_content.contains("FOREIGN KEY"));
        assert!(join_content.contains("REFERENCES users"));
        assert!(join_content.contains("REFERENCES roles"));
        assert!(join_content.contains("ON DELETE CASCADE"));
    }

    /// Cycles in the FK graph (e.g. Quotation ↔ Contract) cannot be
    /// inlined per-table without violating creation order. The generator
    /// should defer back-edges to a final `add_deferred_foreign_keys`
    /// migration so the rest of the FKs still inline cleanly.
    /// Every declared same-module foreign key lands in a forward migration of its own, guarded
    /// so an existing database gains only the keys it lacks: `NOT VALID`, then validated where
    /// the stored rows allow. A key naming the far side's relation points at its primary key;
    /// a key into another module is never a database constraint.
    #[test]
    fn declared_foreign_keys_land_in_a_guarded_forward_migration() {
        let yaml = "models:\n  - name: Queue\n    collection: queues\n    fields:\n      id:\n        type: uuid\n        attributes: [\"@id\"]\n  - name: Ticket\n    collection: tickets\n    fields:\n      id:\n        type: uuid\n        attributes: [\"@id\"]\n      queue_id:\n        type: uuid\n        attributes: [\"@foreign_key(Queue.id)\"]\n      escalation_queue_id:\n        type: uuid?\n        attributes: [\"@foreign_key(Queue.tickets)\"]\n      owner_id:\n        type: uuid\n        attributes: [\"@foreign_key(sapiens.User.id)\"]\n";
        let models = crate::parser::yaml_parser::parse_model_yaml_str(yaml).unwrap().into_models().unwrap();
        let mut schema = ModuleSchema::new("helpdesk");
        schema.models = models;
        let output = SqlGenerator::new().with_split(true).generate(&ResolvedSchema { schema }).unwrap();
        let (path, up) = output
            .files
            .iter()
            .find(|(k, _)| k.to_string_lossy().contains("add_declared_foreign_keys_") && k.to_string_lossy().ends_with(".up.sql"))
            .expect("a declared foreign keys migration");
        assert!(path.to_string_lossy().contains("add_declared_foreign_keys_"), "{path:?}");
        assert!(up.contains("ADD CONSTRAINT fk_tickets_queue_id FOREIGN KEY (queue_id)"), "{up}");
        assert!(up.contains("NOT VALID;") && up.contains("VALIDATE CONSTRAINT fk_tickets_queue_id"), "{up}");
        assert!(up.contains("EXCEPTION WHEN foreign_key_violation"), "{up}");
        assert!(up.contains("a.attname = 'queue_id'"), "added only when the column has no key: {up}");
        let escalation = up.lines().find(|l| l.contains("fk_tickets_escalation_queue_id FOREIGN KEY")).expect("the reverse-named key");
        assert!(escalation.contains("(id)") && !escalation.contains("(tickets)"), "a relation name resolves to the primary key: {escalation}");
        assert!(!up.contains("owner_id"), "no key into another module: {up}");
    }

    /// A declared uniqueness holds within one org unit on a table the host scopes per unit:
    /// the index leads with `org_unit_id` where the table has it, decided when it migrates.
    #[test]
    fn a_unique_index_leads_with_the_org_unit_where_the_host_scopes_the_table() {
        use crate::rules::compile::tests::{bucket, rule};
        let mut schema = ModuleSchema::new("bucket");
        schema.models = vec![bucket()];
        schema.rule_register.rules.push(rule(
            "count(Bucket, name == $this.name && id != $this.id && metadata.deleted_at == null) == 0",
            &["create", "update"],
        ));
        let output = SqlGenerator::new().with_split(true).generate(&ResolvedSchema { schema }).unwrap();
        let (_, up) = output
            .files
            .iter()
            .find(|(k, _)| k.to_string_lossy().contains("add_declared_checks_") && k.to_string_lossy().ends_with(".up.sql"))
            .expect("a declared checks migration");
        assert!(up.contains("table_schema = 'bucket' AND table_name = 'buckets' AND column_name = 'org_unit_id'"), "{up}");
        assert!(up.contains("ON bucket.buckets (\"org_unit_id\", \"name\") WHERE"), "scoped where the host scopes: {up}");
        assert!(up.contains("ON bucket.buckets (\"name\") WHERE"), "unscoped elsewhere: {up}");
    }

    /// The rules the guard refuses land as database constraints in a guarded forward
    /// migration: a CHECK per field check or row rule, named so a refusal maps back to the rule's
    /// code, added only when no stored row breaks it.
    #[test]
    fn declared_rules_land_as_guarded_database_constraints() {
        let yaml = "models:\n  - name: Ticket\n    collection: tickets\n    fields:\n      id:\n        type: uuid\n        attributes: [\"@id\"]\n      title:\n        type: string\n        attributes: [\"@required\", \"@max(80)\"]\n      note:\n        type: string?\n        attributes: [\"@max(10)\", \"@shadow(stored notes run long)\"]\n";
        let models = crate::parser::yaml_parser::parse_model_yaml_str(yaml).unwrap().into_models().unwrap();
        let mut schema = ModuleSchema::new("helpdesk");
        schema.models = models;
        let output = SqlGenerator::new().with_split(true).generate(&ResolvedSchema { schema }).unwrap();
        let (_, up) = output
            .files
            .iter()
            .find(|(k, _)| k.to_string_lossy().contains("add_declared_checks_") && k.to_string_lossy().ends_with(".up.sql"))
            .expect("a declared checks migration");
        assert!(up.contains("ADD CONSTRAINT ck_tickets_title_required__required CHECK"), "{up}");
        assert!(up.contains("ADD CONSTRAINT ck_tickets_title_max_length__max_length CHECK ((char_length(title) <= 80))"), "{up}");
        assert!(up.contains("IF EXISTS (SELECT 1 FROM") && up.contains("RAISE NOTICE"), "skipped while stored rows break it: {up}");
        assert!(up.contains("EXCEPTION WHEN undefined_column THEN"), "skipped where the table lacks a column it reads: {up}");
        assert!(!up.contains("note_max_length"), "a check kept in shadow is no constraint: {up}");
        assert_eq!(constraint_name("ck", "t", &"r".repeat(80), "code").len(), 63);
        assert_eq!(constraint_name("ck", "mail_activities", "G-MAIL-3", "res_id_required"), "ck_mail_activities_g_mail_3__res_id_required");
        assert!(constraint_name("ck", "t", &"r".repeat(80), "code").ends_with("__code"));
    }

    /// A model whose unique indexes and row-rule CHECKs carry older names, so the declared-checks
    /// migration renames some, adds a CHECK and creates a unique index.
    fn projects_with_renamed_rules() -> ModuleSchema {
        let yaml = "models:\n  - name: Project\n    collection: projects\n    fields:\n      id:\n        type: uuid\n        attributes: [\"@id\"]\n      company_id:\n        type: uuid\n      code:\n        type: string\n      kind:\n        type: string\n      website:\n        type: string?\n      contact_email:\n        type: string?\n        attributes: [\"@unique\"]\n      owner_id:\n        type: uuid\n      title:\n        type: string\n    indexes:\n      - type: unique\n        fields: [owner_id, title]\n      - type: unique\n        fields: [company_id, title]\n";
        let models = crate::parser::yaml_parser::parse_model_yaml_str(yaml).unwrap().into_models().unwrap();
        let mut schema = ModuleSchema::new("work");
        schema.models = models;
        schema.rule_register.read_file(
            "project.hook.yaml",
            "name: Project\nmodel: Project\nrules:\n  code_unique_per_company:\n    when: [create, update]\n    condition: \"count(Project, code == $this.code && company_id == $this.company_id && id != $this.id) == 0\"\n    code: code_taken\n    message: \"taken\"\n  client_needs_website:\n    when: [create, update]\n    condition: \"kind != 'client' || website != null\"\n    code: website_required\n    message: \"a client needs a website\"\n",
        );
        let models = schema.models.clone();
        schema.rule_register.bind(&models);
        schema.rule_register.check(&models);
        schema.rule_register.mark_compiled(&models, &Default::default());
        schema
    }

    /// Generated unique indexes and row-rule CHECKs are named after the field a refusal names,
    /// so the service can read the path back out of the constraint when Postgres reports no
    /// column (it reports none on a table with row-level security): `uq_<table>_[<tenant
    /// keys>_]<field>__<code>` and `ck_<table>_<field>__<code>`. Indexes and constraints a
    /// database already has under the old names are renamed by the declared-checks migration.
    #[test]
    fn unique_indexes_and_row_rule_checks_are_named_after_their_field() {
        let keys = |k: &[&str]| k.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(unique_index_name("projects", &keys(&["contact_email"]), "unique"), "uq_projects_contact_email__unique");
        assert_eq!(unique_index_name("tickets", &keys(&["project_id", "title"]), "unique"), "uq_tickets_title__unique");
        assert_eq!(unique_index_name("projects", &keys(&["code", "company_id"]), "code_taken"), "uq_projects_company_id_code__code_taken");
        assert_eq!(unique_index_name("warehouses", &keys(&["org_unit_id", "code"]), "unique"), "uq_warehouses_org_unit_id_code__unique");
        assert_eq!(unique_index_name("tags", &keys(&["lower(name::text)", "deleted_at"]), "unique"), "uq_tags_name__unique");
        assert_eq!(unique_index_name("units", &keys(&["company_id"]), "unique"), "uq_units_company_id__unique");

        let output = SqlGenerator::new().with_split(true).generate(&ResolvedSchema { schema: projects_with_renamed_rules() }).unwrap();
        let file = |part: &str| {
            output.files.iter().find(|(k, _)| k.to_string_lossy().contains(part) && k.to_string_lossy().ends_with(".up.sql")).map(|(_, v)| v.clone()).unwrap_or_else(|| panic!("no {part}"))
        };
        let table = file("create_project_table");
        assert!(table.contains("CREATE UNIQUE INDEX IF NOT EXISTS uq_projects_contact_email__unique ON projects (contact_email);"), "{table}");
        assert!(table.contains("CREATE UNIQUE INDEX IF NOT EXISTS uq_projects_title__unique ON projects (owner_id, title)"), "{table}");
        assert!(table.contains("CREATE UNIQUE INDEX IF NOT EXISTS uq_projects_company_id_title__unique ON projects (company_id, title)"), "{table}");
        let checks = file("add_declared_checks_");
        assert!(checks.contains("ALTER INDEX idx_projects_contact_email RENAME TO uq_projects_contact_email__unique;"), "{checks}");
        assert!(checks.contains("ALTER INDEX idx_projects_owner_id_title RENAME TO uq_projects_title__unique;"), "{checks}");
        assert!(checks.contains("CREATE UNIQUE INDEX uq_projects_company_id_code__code_taken ON projects (\"code\", \"company_id\")"), "{checks}");
        assert!(checks.contains("ALTER INDEX uq_projects_code_unique_per_company__code_taken RENAME TO uq_projects_company_id_code__code_taken;"), "{checks}");
        assert!(checks.contains("ADD CONSTRAINT ck_projects_kind__website_required CHECK"), "{checks}");
        assert!(checks.contains("RENAME CONSTRAINT ck_projects_client_needs_website__website_required TO ck_projects_kind__website_required;"), "{checks}");
        let rename = checks.find("RENAME CONSTRAINT ck_projects_client").unwrap();
        let add = checks.find("ADD CONSTRAINT ck_projects_kind__").unwrap();
        assert!(rename < add, "an existing constraint is renamed before the add looks for it");
    }

    /// The declared foreign keys, declared checks and deferred keys are guarded: their up adds
    /// only what the database lacks. So the up marks each object it adds (a comment naming the
    /// migration) and the down drops, or renames back, only an object carrying that mark: one an
    /// older migration created is left alone. The file names stay those of earlier versions, so a
    /// migration already on disk is still recognised as the same migration.
    #[test]
    fn guarded_downs_drop_only_what_their_up_marked() {
        // The file of `part` in `output`, as (base name, up, down).
        fn pair(output: &GeneratedOutput, part: &str) -> (String, String, String) {
            let find = |dir: &str| {
                output
                    .files
                    .iter()
                    .find(|(k, _)| k.to_string_lossy().contains(part) && k.to_string_lossy().ends_with(dir))
                    .unwrap_or_else(|| panic!("no {part}{dir}"))
            };
            let (path, up) = find(".up.sql");
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            // `<14-digit timestamp>_<base>.up.sql`
            let base = name[15..].trim_end_matches(".up.sql").to_string();
            (base, up.clone(), find(".down.sql").1.clone())
        }
        // Every statement of `down` that drops or renames runs right after a check of the mark.
        fn assert_marked_only(down: &str, mark: &str) {
            let lines: Vec<&str> = down.lines().collect();
            let mut acts = 0;
            for (i, line) in lines.iter().enumerate() {
                if line.contains("DROP ") || line.contains("RENAME ") {
                    acts += 1;
                    assert!(i > 0 && lines[i - 1].contains(&format!("= '{mark}'")), "unguarded: {line}\n{down}");
                }
            }
            assert!(acts > 0, "{down}");
            assert!(!down.contains("IF EXISTS;") && !down.contains("DROP CONSTRAINT IF EXISTS") && !down.contains("DROP INDEX IF EXISTS"), "{down}");
        }

        let yaml = "models:\n  - name: Queue\n    collection: queues\n    fields:\n      id:\n        type: uuid\n        attributes: [\"@id\"]\n  - name: Ticket\n    collection: tickets\n    fields:\n      id:\n        type: uuid\n        attributes: [\"@id\"]\n      queue_id:\n        type: uuid\n        attributes: [\"@foreign_key(Queue.id)\"]\n";
        let mut schema = ModuleSchema::new("helpdesk");
        schema.models = crate::parser::yaml_parser::parse_model_yaml_str(yaml).unwrap().into_models().unwrap();
        let output = SqlGenerator::new().with_split(true).generate(&ResolvedSchema { schema }).unwrap();
        let (base, up, down) = pair(&output, "add_declared_foreign_keys_");
        assert_eq!(base, "add_declared_foreign_keys_d9decdb3", "the file keeps its name");
        let mark = format!("metaphor-schema:{base}");
        assert!(up.contains(&format!("COMMENT ON CONSTRAINT fk_tickets_queue_id ON tickets IS '{mark}';")), "{up}");
        assert!(down.contains("obj_description(oid, 'pg_constraint')"), "{down}");
        assert_marked_only(&down, &mark);

        let output = SqlGenerator::new().with_split(true).generate(&ResolvedSchema { schema: projects_with_renamed_rules() }).unwrap();
        let (base, up, down) = pair(&output, "add_declared_checks_");
        assert_eq!(base, "add_declared_checks_1b178be5", "the file keeps its name");
        let mark = format!("metaphor-schema:{base}");
        assert!(up.contains(&format!("COMMENT ON CONSTRAINT ck_projects_kind__website_required ON projects IS '{mark}';")), "{up}");
        assert!(up.contains(&format!("COMMENT ON INDEX uq_projects_company_id_code__code_taken IS '{mark}';")), "{up}");
        assert!(up.contains(&format!("COMMENT ON INDEX uq_projects_contact_email__unique IS '{mark} renamed';")), "{up}");
        assert!(up.contains(&format!("COMMENT ON CONSTRAINT ck_projects_kind__website_required ON projects IS '{mark} renamed';")), "{up}");
        assert!(down.contains("obj_description(to_regclass('uq_projects_company_id_code__code_taken'), 'pg_class')"), "{down}");
        assert!(down.contains("ALTER INDEX uq_projects_contact_email__unique RENAME TO idx_projects_contact_email;"), "{down}");
        assert!(down.contains("ALTER TABLE projects RENAME CONSTRAINT ck_projects_kind__website_required TO ck_projects_client_needs_website__website_required;"), "{down}");
        let lines: Vec<&str> = down.lines().collect();
        for (i, line) in lines.iter().enumerate().filter(|(_, l)| l.contains("RENAME ")) {
            assert!(lines[i - 1].contains(&format!("= '{mark} renamed'")), "a rename is reversed only where the up renamed: {line}\n{down}");
        }
        for (i, line) in lines.iter().enumerate().filter(|(_, l)| l.contains("DROP ")) {
            assert!(lines[i - 1].contains(&format!("= '{mark}'")), "a drop only where the up created: {line}\n{down}");
        }
        assert_marked_only(&down.replace(&format!("{mark} renamed"), &mark), &mark);
    }

    /// Postgres keeps 63 bytes of an index name and `IF NOT EXISTS` then skips a second index
    /// whose first 63 bytes match the first, so a longer name shortens to a digest. A name that
    /// fits is unchanged, so existing indexes keep theirs.
    #[test]
    fn a_long_index_name_shortens_to_a_digest_and_a_short_one_is_kept() {
        let model = Model { name: "RequisitionSkillAssessment".into(), ..Default::default() };
        let idx = |fields: &[&str]| crate::ast::Index { fields: fields.iter().map(|f| f.to_string()).collect(), ..Default::default() };
        let gen = SqlGenerator::new();
        let table = "requisition_skill_assessments";
        let a = gen.generate_index(table, table, &idx(&["candidate_application_id", "requisition_skill_id", "assessor_id"]), &model).unwrap();
        let b = gen.generate_index(table, table, &idx(&["candidate_application_id", "requisition_skill_id", "reviewer_id"]), &model).unwrap();
        let name = |sql: &str| sql.split_whitespace().nth(5).unwrap().to_string();
        assert!(name(&a).len() <= 63 && name(&b).len() <= 63, "{a}\n{b}");
        assert_ne!(name(&a), name(&b), "two long names sharing a 63-byte prefix must not collide");
        assert_eq!(name(&a), name(&gen.generate_index(table, table, &idx(&["candidate_application_id", "requisition_skill_id", "assessor_id"]), &model).unwrap()));
        let short = gen.generate_index("users", "users", &idx(&["email"]), &model).unwrap();
        assert_eq!(name(&short), "idx_users_email");
        assert_eq!(index_name(&"x".repeat(63)), "x".repeat(63));
    }

    #[test]
    fn test_cycle_back_edges_are_deferred() {
        // Quotation has FK to Contract; Contract has FK to Quotation.
        let mk = |name: &str, fk_to: &str, fk_col: &str| {
            let mut m = Model::new(name);
            m.fields = vec![
                Field {
                    name: "id".to_string(),
                    type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                    attributes: vec![Attribute::new("id")],
                    ..Default::default()
                },
                Field {
                    name: fk_col.to_string(),
                    type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                    attributes: vec![],
                    ..Default::default()
                },
            ];
            m.relations.push(crate::ast::Relation {
                name: fk_to.to_lowercase(),
                target: TypeRef::Custom(fk_to.to_string()),
                relation_type: RelationType::One,
                attributes: vec![],
                ..Default::default()
            });
            m
        };
        let mut schema = ModuleSchema::new("test");
        schema
            .models
            .push(mk("Quotation", "Contract", "contract_id"));
        schema
            .models
            .push(mk("Contract", "Quotation", "quotation_id"));
        let resolved = ResolvedSchema { schema };

        let generator = SqlGenerator::new().with_split(true);
        let output = generator.generate(&resolved).unwrap();

        // Exactly one of the two FKs should land in the deferred file.
        let deferred_key = output
            .files
            .keys()
            .find(|k| {
                let s = k.to_string_lossy();
                s.contains("add_deferred_foreign_keys") && s.ends_with(".up.sql")
            })
            .expect("expected a deferred FK migration when models form a cycle");
        let deferred = output.files.get(deferred_key).unwrap();
        let inline_count = output
            .files
            .iter()
            .filter(|(k, _)| {
                k.to_string_lossy().contains("create_")
                    && k.to_string_lossy().ends_with(".up.sql")
                    && !k.to_string_lossy().contains("deferred")
            })
            .filter(|(_, v)| v.contains("ADD CONSTRAINT fk_"))
            .count();

        let deferred_count = deferred.matches("ADD CONSTRAINT fk_").count();
        assert_eq!(
            inline_count + deferred_count,
            2,
            "two FKs in total; got inline={} deferred={}",
            inline_count,
            deferred_count,
        );
        assert_eq!(
            deferred_count, 1,
            "one back-edge per 2-cycle should be deferred"
        );

        // The deferred file must have a paired .down.sql with matching DROP CONSTRAINTs.
        let deferred_down_key = output
            .files
            .keys()
            .find(|k| {
                let s = k.to_string_lossy();
                s.contains("add_deferred_foreign_keys") && s.ends_with(".down.sql")
            })
            .unwrap();
        let down = output.files.get(deferred_down_key).unwrap();
        assert_eq!(
            down.matches("DROP CONSTRAINT fk_").count(),
            1,
            "down should drop the same number of constraints"
        );
        assert!(
            down.contains("obj_description(oid, 'pg_constraint') = 'metaphor-schema:add_deferred_foreign_keys'"),
            "the down drops only a key its up added: {down}"
        );
    }

    #[test]
    fn test_sql_generator_custom_join_table_name() {
        let mut user_model = create_test_model();
        let mut role_model = Model::new("Role");
        role_model.fields = vec![
            Field {
                name: "id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("id")],
                ..Default::default()
            },
            Field {
                name: "name".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::String),
                attributes: vec![Attribute::new("unique")],
                ..Default::default()
            },
        ];

        // Add many-to-many relation with custom join table name
        user_model.relations.push(crate::ast::Relation {
            name: "roles".to_string(),
            target: TypeRef::Array(Box::new(TypeRef::Custom("Role".to_string()))),
            relation_type: RelationType::ManyToMany,
            attributes: vec![
                Attribute::new("many_to_many"),
                Attribute::new("join_table")
                    .with_arg(AttributeValue::String("user_roles".to_string())),
            ],
            ..Default::default()
        });

        let mut schema = ModuleSchema::new("test");
        schema.models.push(user_model);
        schema.models.push(role_model);

        let resolved = ResolvedSchema { schema };

        let generator = SqlGenerator::new().with_split(true);
        let output = generator.generate(&resolved).unwrap();

        // Find the join tables file
        let join_key = output
            .files
            .keys()
            .find(|k| {
                let s = k.to_string_lossy();
                s.contains("create_join_tables") && s.ends_with(".up.sql")
            })
            .unwrap();
        let join_content = output.files.get(join_key).unwrap();
        assert!(join_content.contains("CREATE TABLE IF NOT EXISTS user_roles"));
    }

    // ── Per-module schema scoping ────────────────────────────────────────────

    #[test]
    fn test_qualified_table_and_audit_fn_helpers() {
        let mut m = Model::new("NotificationPreference");
        m.collection = Some("sapiens_notification_preferences".to_string());
        // Unscoped: bare.
        assert_eq!(m.qualified_table_name(), "sapiens_notification_preferences");
        assert_eq!(
            m.audit_function_name(),
            "sapiens_notification_preferences_audit_timestamp"
        );
        // Scoped: qualified.
        m.schema = Some("sapiens".to_string());
        assert_eq!(
            m.qualified_table_name(),
            "sapiens.sapiens_notification_preferences"
        );
        assert_eq!(
            m.audit_function_name(),
            "sapiens.sapiens_notification_preferences_audit_timestamp"
        );
        // Empty schema string is treated as unset.
        m.schema = Some(String::new());
        assert_eq!(m.qualified_table_name(), "sapiens_notification_preferences");
    }

    #[test]
    fn test_schema_scoped_table_emits_create_schema_and_qualifies_refs() {
        let mut model = create_test_model();
        model.schema = Some("sapiens".to_string());
        let mut schema = ModuleSchema::new("test");
        schema.models.push(model);
        let output = SqlGenerator::new()
            .with_split(true)
            .generate(&ResolvedSchema { schema })
            .unwrap();

        let up = output
            .files
            .get(&PathBuf::from(
                "migrations/20260426220000_create_user_table.up.sql",
            ))
            .unwrap();
        assert!(
            up.contains("CREATE SCHEMA IF NOT EXISTS sapiens;"),
            "got:\n{}",
            up
        );
        assert!(
            up.contains("CREATE TABLE IF NOT EXISTS sapiens.users ("),
            "got:\n{}",
            up
        );
        // Implicit unique index: bare name, qualified ON target.
        assert!(
            up.contains("uq_users_email__unique ON sapiens.users"),
            "got:\n{}",
            up
        );
        assert!(
            !up.contains("ON users ("),
            "index ON target should be qualified, got:\n{}",
            up
        );

        let down = output
            .files
            .get(&PathBuf::from(
                "migrations/20260426220000_create_user_table.down.sql",
            ))
            .unwrap();
        assert!(
            down.contains("DROP TABLE IF EXISTS sapiens.users CASCADE"),
            "got:\n{}",
            down
        );
    }

    #[test]
    fn test_unscoped_table_unchanged_regression() {
        let schema = create_test_schema(); // User, no schema
        let output = SqlGenerator::new()
            .with_split(true)
            .generate(&schema)
            .unwrap();
        let up = output
            .files
            .get(&PathBuf::from(
                "migrations/20260426220000_create_user_table.up.sql",
            ))
            .unwrap();
        assert!(
            !up.contains("CREATE SCHEMA"),
            "unscoped model must not emit CREATE SCHEMA, got:\n{}",
            up
        );
        assert!(
            up.contains("CREATE TABLE IF NOT EXISTS users ("),
            "got:\n{}",
            up
        );
        assert!(up.contains("uq_users_email__unique ON users"), "got:\n{}", up);
    }

    #[test]
    fn test_audit_function_qualified_into_schema_trigger_name_bare() {
        let mut model = Model::new("Doc");
        model.schema = Some("sapiens".to_string());
        model.fields = vec![
            Field {
                name: "id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("id")],
                ..Default::default()
            },
            Field {
                name: "metadata".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::String),
                attributes: vec![Attribute::new("audit_metadata")],
                ..Default::default()
            },
        ];
        let mut schema = ModuleSchema::new("test");
        schema.models.push(model);
        let output = SqlGenerator::new()
            .with_split(true)
            .generate(&ResolvedSchema { schema })
            .unwrap();

        let up = output
            .files
            .get(&PathBuf::from(
                "migrations/20260426220000_create_doc_table.up.sql",
            ))
            .unwrap();
        // Function lives in the table's schema (no public collision).
        assert!(
            up.contains("CREATE OR REPLACE FUNCTION sapiens.docs_audit_timestamp()"),
            "got:\n{}",
            up
        );
        assert!(
            up.contains("EXECUTE FUNCTION sapiens.docs_audit_timestamp()"),
            "got:\n{}",
            up
        );
        // Trigger names stay bare; trigger ON target is qualified.
        assert!(
            up.contains("CREATE TRIGGER docs_insert_audit BEFORE INSERT ON sapiens.docs"),
            "got:\n{}",
            up
        );

        let down = output
            .files
            .get(&PathBuf::from(
                "migrations/20260426220000_create_doc_table.down.sql",
            ))
            .unwrap();
        assert!(
            down.contains("DROP FUNCTION IF EXISTS sapiens.docs_audit_timestamp() CASCADE"),
            "got:\n{}",
            down
        );
    }

    #[test]
    fn test_same_module_fk_target_is_schema_qualified() {
        // Post (unscoped) FK -> User (schema `identity`): REFERENCES must be
        // qualified to identity.users, while the owning ALTER TABLE stays bare.
        let mut post = Model::new("Post");
        post.fields = vec![
            Field {
                name: "id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("id")],
                ..Default::default()
            },
            Field {
                name: "author_id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![],
                ..Default::default()
            },
        ];
        post.relations.push(crate::ast::Relation {
            name: "author".to_string(),
            target: TypeRef::Custom("User".to_string()),
            relation_type: RelationType::One,
            ..Default::default()
        });

        let mut user = create_test_model();
        user.schema = Some("identity".to_string());

        let mut schema = ModuleSchema::new("test");
        schema.models.push(post);
        schema.models.push(user);
        let output = SqlGenerator::new()
            .with_split(true)
            .generate(&ResolvedSchema { schema })
            .unwrap();

        let fk = output
            .files
            .get(&PathBuf::from(
                "migrations/20260426220001_create_post_table.up.sql",
            ))
            .unwrap();
        assert!(
            fk.contains("ALTER TABLE posts ADD CONSTRAINT fk_posts_author_id"),
            "got:\n{}",
            fk
        );
        assert!(
            fk.contains("REFERENCES identity.users"),
            "FK target must be schema-qualified, got:\n{}",
            fk
        );
    }

    #[test]
    fn enum_with_a_schema_is_created_and_referenced_in_that_schema() {
        let mut module_schema = ModuleSchema::new("project");
        let mut scoped = crate::ast::EnumDef::new("TaskStatus");
        scoped.schema = Some("project".to_string());
        module_schema.enums.push(scoped);
        let mut model = crate::ast::Model::new("Task");
        model.schema = Some("project".to_string());
        model.fields = vec![
            crate::ast::Field {
                name: "id".to_string(),
                type_ref: TypeRef::Primitive(PrimitiveType::Uuid),
                attributes: vec![Attribute::new("id")],
                ..Default::default()
            },
            crate::ast::Field {
                name: "status".to_string(),
                type_ref: TypeRef::Custom("TaskStatus".to_string()),
                attributes: vec![],
                ..Default::default()
            },
        ];
        module_schema.models.push(model);
        let schema = ResolvedSchema { schema: module_schema };

        let output = SqlGenerator::new().generate(&schema).unwrap();
        let all: String = output.files.values().cloned().collect::<Vec<_>>().join("\n");

        assert!(all.contains("CREATE TYPE project.task_status AS ENUM"), "{}", all);
        assert!(
            all.contains("AND n.nspname = 'project'"),
            "the existence check must look in the enum's own schema:\n{}",
            all
        );
        assert!(all.contains("DROP TYPE IF EXISTS project.task_status CASCADE;"), "{}", all);
        assert!(all.contains("status project.task_status"), "the column must name the qualified type:\n{}", all);
    }
}

